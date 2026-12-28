//! PDFの中の検索。見つかった数を数えて次と前の所を決め、右上の欄を出す。

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
    text::{CCursor, CCursorRange},
};

use crate::{
    target::Area,
    text::{PageText, fold},
};

/// 欄の大きさと、区画の端からの余白。右は、スクロールバーの分も空ける。
const WIDTH: f32 = 320.0;
pub const HEIGHT: f32 = 34.0;
pub const MARGIN: f32 = 8.0;
pub const SCROLL_BAR: f32 = 12.0;
const BUTTON: f32 = 24.0;
const COUNT_WIDTH: f32 = 64.0;
const FONT: f32 = 13.0;

/// 次に見る所の探し方。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seek {
    /// このページの、この高さより下の最初の所。
    From(usize, f32),
    /// このページの、この番号から後ろ。
    After(usize, usize),
    /// このページの、この番号より前。
    Before(usize, usize),
}

#[derive(Debug, PartialEq)]
enum Step {
    At(usize, usize),
    Nowhere,
    /// まだ読んでいないページに当たった。
    Waiting,
}

pub struct Search {
    /// 欄の文字と、それを比べる形に直したもの。
    typed: String,
    query: String,
    /// 各ページの文章と、その中で見つかった数。読み終えるまでは`None`。
    pages: Vec<Option<String>>,
    counts: Vec<Option<usize>>,
    /// 見えているページで見つかった所。行をまたげば、1か所に2つ以上の範囲がある。
    found: HashMap<usize, Vec<Vec<Area>>>,
    /// 探し始める場所。ページと、その中の高さ。
    start: (usize, f32),
    seek: Option<Seek>,
    /// 今の所。ページと、その中の何番目か。
    current: Option<(usize, usize)>,
    /// 今の所を、まだ見える位置に出していないか。
    unseen: bool,
    /// 次に決まる所は、見える位置に出さない。読み直したときに、画面を動かさないため。
    quiet: bool,
    /// 次のフレームで、欄に入力できるようにするか。
    focus: bool,
    /// 欄に入力できる状態か。
    typing: bool,
    /// 動く前の場所を、もう覚えたか。
    pub left: bool,
}

/// 欄での操作。
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub typed: bool,
    pub closed: bool,
}

impl Search {
    pub fn new(pages: usize, start: (usize, f32), typed: String) -> Self {
        let mut search = Self {
            typed,
            query: String::new(),
            pages: vec![None; pages],
            counts: Vec::new(),
            found: HashMap::new(),
            start,
            seek: None,
            current: None,
            unseen: false,
            quiet: false,
            focus: true,
            typing: false,
            left: false,
        };
        search.restart(start);
        search
    }

    pub fn typed(&self) -> &str {
        &self.typed
    }

    pub fn start(&self) -> (usize, f32) {
        self.start
    }

    pub fn is_typing(&self) -> bool {
        self.typing
    }

    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// 欄の文字を、比べる形に直したもの。
    fn query(&self) -> String {
        fold(self.typed.chars().map(|c| (0, c))).text
    }

    /// 欄に入り直す。`typed`があれば、その言葉に替える。
    pub fn focus(&mut self, typed: Option<(String, (usize, f32))>) {
        self.focus = true;
        if let Some((typed, start)) = typed {
            self.typed = typed;
            self.restart(start);
        }
    }

    /// 言葉が変わったので、`start`から探し直す。
    pub fn restart(&mut self, start: (usize, f32)) {
        self.query = self.query();
        self.counts = vec![None; self.pages.len()];
        self.found.clear();
        self.start = start;
        self.current = None;
        self.unseen = false;
        self.quiet = false;
        self.seek = (!self.query.is_empty()).then_some(Seek::From(start.0, start.1));
    }

    /// PDFを読み直した。言葉はそのままにし、`start`に一番近い所を今の所にする。
    pub fn reload(&mut self, pages: usize, start: (usize, f32)) {
        self.pages = vec![None; pages];
        self.restart((start.0.min(pages.saturating_sub(1)), start.1));
        self.quiet = true;
    }

    /// 文章を読んでほしいページ。探し始める場所に近い順。
    pub fn order(&self) -> Vec<usize> {
        let pages = self.pages.len();
        (0..pages)
            .map(|step| (self.start.0 + step) % pages)
            .collect()
    }

    pub fn read(&mut self, page: usize, text: String) {
        if let Some(own) = self.pages.get_mut(page) {
            *own = Some(text);
            self.counts[page] = None;
        }
    }

    /// 読み終えたページで見つかった数を、`limit`の間だけ数える。まだ残っていれば`true`。
    pub fn count(&mut self, limit: Duration) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let begun = Instant::now();
        for page in self.order() {
            if let (Some(text), None) = (&self.pages[page], self.counts[page]) {
                self.counts[page] = Some(text.matches(&self.query).count());
                if begun.elapsed() > limit {
                    return true;
                }
            }
        }
        false
    }

    /// 次か前の所へ移る。
    pub fn go(&mut self, forward: bool) {
        if self.query.is_empty() {
            return;
        }
        self.quiet = false;
        self.seek = Some(match self.current {
            Some((page, index)) if forward => Seek::After(page, index + 1),
            Some((page, index)) => Seek::Before(page, index),
            None => Seek::From(self.start.0, self.start.1),
        });
    }

    /// 次に見る所を決め、そこを見える位置に出すために、ページの番号と範囲を返す。
    ///
    /// 位置を知るために文字が要るページは、`want`に渡す。
    pub fn settle<'a>(
        &mut self,
        text: impl Fn(usize) -> Option<&'a PageText>,
        mut want: impl FnMut(usize),
    ) -> Option<(usize, Area)> {
        if let Some(seek) = self.seek {
            let step = match seek {
                Seek::From(page, y) => match self.counts.get(page) {
                    Some(Some(0)) => self.after(page, 0),
                    Some(Some(_)) => {
                        want(page);
                        text(page).map_or(Step::Waiting, |text| {
                            let below = |areas: &Vec<Area>| areas.iter().any(|a| a.bottom > y);
                            let found = self.areas(page, text);
                            let index = found.iter().position(below).unwrap_or(found.len());
                            self.after(page, index)
                        })
                    }
                    _ => Step::Waiting,
                },
                Seek::After(page, index) => self.after(page, index),
                Seek::Before(page, index) => self.before(page, index),
            };
            match step {
                Step::Waiting => {}
                Step::Nowhere => self.seek = None,
                Step::At(page, index) => {
                    self.seek = None;
                    self.current = Some((page, index));
                    self.unseen = !std::mem::take(&mut self.quiet);
                }
            }
        }
        let (page, index) = self.current.filter(|_| self.unseen)?;
        want(page);
        let found = self.areas(page, text(page)?).get(index).cloned();
        self.unseen = false;
        Some((page, found?.into_iter().reduce(Area::union)?))
    }

    /// `page`の`index`番目から後ろで、最初の所。末尾まで行ったら先頭に戻る。
    fn after(&self, page: usize, index: usize) -> Step {
        let pages = self.counts.len();
        for step in 0..=pages {
            let at = (page + step) % pages;
            let first = if step == 0 { index } else { 0 };
            match self.counts[at] {
                None => return Step::Waiting,
                Some(count) if first < count => return Step::At(at, first),
                Some(_) => {}
            }
        }
        Step::Nowhere
    }

    /// `page`の`index`番目より前で、最後の所。先頭まで行ったら末尾に戻る。
    fn before(&self, page: usize, index: usize) -> Step {
        let pages = self.counts.len();
        for step in 0..=pages {
            let at = (page + pages - step % pages) % pages;
            let Some(count) = self.counts[at] else {
                return Step::Waiting;
            };
            let end = if step == 0 { index.min(count) } else { count };
            if end > 0 {
                return Step::At(at, end - 1);
            }
        }
        Step::Nowhere
    }

    /// `page`で見つかった所の範囲。
    pub fn areas(&mut self, page: usize, text: &PageText) -> &[Vec<Area>] {
        self.found.entry(page).or_insert_with(|| {
            let found = text.find(&self.query).into_iter();
            found.map(|range| text.areas(range).collect()).collect()
        })
    }

    /// `page`に、見つかった所があるか。読み終えていなければ`false`。
    pub fn has(&self, page: usize) -> bool {
        self.counts[page].is_some_and(|count| count > 0)
    }

    /// `keep`でないページで見つかった所を忘れる。また要るときに探し直す。
    pub fn forget(&mut self, keep: impl Fn(usize) -> bool) {
        self.found.retain(|page, _| keep(*page));
    }

    /// `page`にある今の所の番号。
    pub fn current_in(&self, page: usize) -> Option<usize> {
        self.current.filter(|own| own.0 == page).map(|own| own.1)
    }

    pub fn current_page(&self) -> Option<usize> {
        self.current.map(|own| own.0)
    }

    /// 何番目かと、件数。読んでいる途中なら`…`を付ける。
    fn label(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        let more = if self.counts.contains(&None) {
            "…"
        } else {
            ""
        };
        let sum = |counts: &[Option<usize>]| counts.iter().flatten().sum::<usize>();
        match (self.current, sum(&self.counts)) {
            (_, 0) if more.is_empty() => "なし".to_owned(),
            (_, 0) => more.to_owned(),
            (None, total) => format!("{total}件{more}"),
            (Some((page, index)), total) => {
                format!("{}/{total}{more}", sum(&self.counts[..page]) + index + 1)
            }
        }
    }

    /// 区画の右上に欄を出す。`focused`は、この区画を使っているか。
    pub fn show(&mut self, ui: &mut egui::Ui, id: Id, focused: bool) -> Answer {
        let pane = ui.max_rect();
        let width = WIDTH.min(pane.width() - MARGIN * 2.0 - SCROLL_BAR).max(0.0);
        let corner = Pos2::new(pane.max.x - MARGIN - SCROLL_BAR, pane.min.y + MARGIN);
        let rect = Rect::from_x_y_ranges(corner.x - width..=corner.x, corner.y..=corner.y + HEIGHT);
        // 欄の上でのクリックを、下のページに渡さない。
        ui.interact(rect, id.with("box"), Sense::click_and_drag());
        let visuals = ui.visuals().clone();
        let border = visuals.widgets.noninteractive.bg_stroke;
        let painter = ui.painter();
        painter.rect(rect, 4.0, visuals.panel_fill, border, StrokeKind::Outside);

        let mut answer = Answer::default();
        let inside = rect.shrink(5.0);
        let button = |place: usize| {
            let right = inside.max.x - BUTTON * place as f32;
            Rect::from_x_y_ranges(right - BUTTON..=right, inside.y_range())
        };
        answer.closed = show_button(
            ui,
            button(0),
            id.with("close"),
            Mark::Cross,
            "閉じる（Esc）",
        );
        let next = show_button(ui, button(1), id.with("next"), Mark::Down, "次（Enter）");
        let previous = "前（Shift+Enter）";
        let previous = show_button(ui, button(2), id.with("previous"), Mark::Up, previous);

        let label = self.label();
        let color = if label == "なし" {
            visuals.error_fg_color
        } else {
            visuals.text_color()
        };
        let font = FontId::proportional(FONT);
        let count = Pos2::new(button(2).min.x - 6.0, inside.center().y);
        let painter = ui.painter();
        let count = painter.text(count, Align2::RIGHT_CENTER, label, font.clone(), color);

        let field = id.with("field");
        let edit = egui::TextEdit::singleline(&mut self.typed)
            .id(field)
            .hint_text("検索")
            .font(font)
            .align(Align2::LEFT_CENTER)
            .return_key(None);
        // 件数の桁が変わっても、ふだんは欄の幅が変わらないようにする。
        let right = (count.max.x - COUNT_WIDTH).min(count.min.x - 6.0);
        let space = inside.with_max_x(right.max(inside.min.x + 40.0));
        let response = ui.put(space, edit);
        if std::mem::take(&mut self.focus) {
            response.request_focus();
            select_all(ui.ctx(), field, &self.typed);
        }
        self.typing = response.has_focus();
        let typing = self.typing;
        let (enter, escape, step) = ui.input_mut(|input| {
            let mut pressed = |modifiers, key| focused && input.consume_key(modifiers, key);
            let back = pressed(Modifiers::SHIFT, Key::F3);
            let step = i32::from(pressed(Modifiers::NONE, Key::F3)) - i32::from(back);
            let enter = i32::from(typing && input.key_pressed(Key::Enter));
            let enter = if input.modifiers.shift { -enter } else { enter };
            (enter, input.key_pressed(Key::Escape), step)
        });
        answer.closed |= escape && response.lost_focus();
        // 変換中のかなでは探さず、確定するのを待つ。
        answer.typed = response.changed() && !is_composing(ui) && self.query() != self.query;
        match enter + step + i32::from(next) - i32::from(previous) {
            0 => {}
            step => self.go(step > 0),
        }
        answer
    }
}

/// 日本語の変換の途中か。
fn is_composing(ui: &egui::Ui) -> bool {
    ui.input(|input| {
        let mut events = input.events.iter().rev();
        let last = events.find(|event| matches!(event, egui::Event::Ime(_)));
        matches!(last, Some(egui::Event::Ime(egui::ImeEvent::Preedit { text, .. })) if !text.is_empty())
    })
}

/// 入力し直しやすいように、欄の文字をすべて選ぶ。
pub fn select_all(ctx: &egui::Context, field: Id, typed: &str) {
    let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
    let end = CCursor::new(typed.chars().count());
    let all = CCursorRange::two(CCursor::new(0), end);
    state.cursor.set_char_range(Some(all));
    state.store(ctx, field);
}

pub enum Mark {
    Up,
    Down,
    Cross,
}

pub fn show_button(ui: &egui::Ui, rect: Rect, id: Id, mark: Mark, note: &str) -> bool {
    let response = ui.interact(rect, id, Sense::click());
    let visuals = ui.visuals();
    if response.hovered() {
        let fill = visuals.widgets.hovered.bg_fill;
        ui.painter().rect_filled(rect.shrink(1.0), 3.0, fill);
    }
    let stroke = Stroke::new(1.0, visuals.text_color());
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x, y);
    let lines: &[&[(f32, f32)]] = match mark {
        Mark::Up => &[&[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]],
        Mark::Down => &[&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]],
        Mark::Cross => &[&[(-3.5, -3.5), (3.5, 3.5)], &[(3.5, -3.5), (-3.5, 3.5)]],
    };
    for line in lines {
        let points = line.iter().map(|(x, y)| at(*x, *y)).collect();
        ui.painter().line(points, stroke);
    }
    response.on_hover_text(note).clicked()
}

/// 見つかった所と、今の所に重ねる色。
pub const FOUND_COLOR: Color32 = Color32::from_rgb(0xFF, 0xD6, 0x00);
pub const CURRENT_COLOR: Color32 = Color32::from_rgb(0xFF, 0x6A, 0x00);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Glyph;

    /// 1行だけのページ。`top`に置く。
    fn page(top: f32, text: &str) -> PageText {
        let glyph = |(index, char)| {
            let left = index as f32 * 10.0;
            let area = Area {
                left,
                top,
                right: left + 10.0,
                bottom: top + 10.0,
            };
            Glyph {
                char,
                area,
                generated: false,
            }
        };
        PageText::new(text.chars().enumerate().map(glyph))
    }

    /// `texts`を1ページずつ読み終えた検索。
    fn search(texts: &[PageText], start: (usize, f32), typed: &str) -> Search {
        let mut search = Search::new(texts.len(), start, typed.to_owned());
        for (index, text) in texts.iter().enumerate() {
            search.read(index, text.plain().text);
        }
        search
    }

    fn settle(search: &mut Search, texts: &[PageText]) -> Option<(usize, f32)> {
        search.count(Duration::MAX);
        let found = search.settle(|page| texts.get(page), |_| {});
        found.map(|(page, area)| (page, area.left))
    }

    #[test]
    fn 始めた場所から順に進み端まで行くと反対の端に続く() {
        let texts = [
            page(0.0, "ab ab"),
            page(0.0, "none"),
            page(100.0, "xab"),
            page(0.0, "AB"),
        ];
        let mut search = search(&texts, (1, 0.0), "ab");
        assert_eq!(settle(&mut search, &texts), Some((2, 10.0)));
        assert_eq!(search.label(), "3/4");
        // 動かなければ、もう一度は出さない。
        assert_eq!(settle(&mut search, &texts), None);
        let mut go = |forward| {
            search.go(forward);
            settle(&mut search, &texts).unwrap()
        };
        assert_eq!(go(true), (3, 0.0));
        assert_eq!(go(true), (0, 0.0));
        assert_eq!(go(true), (0, 30.0));
        assert_eq!(go(true), (2, 10.0));
        assert_eq!(go(false), (0, 30.0));
        assert_eq!(go(false), (0, 0.0));
        assert_eq!(go(false), (3, 0.0));
    }

    #[test]
    fn 見ている高さより上の所は後に回す() {
        let texts = [page(100.0, "ab"), page(0.0, "ab")];
        let mut below = search(&texts, (0, 50.0), "ab");
        assert_eq!(settle(&mut below, &texts), Some((0, 0.0)));
        let mut above = search(&texts, (0, 200.0), "ab");
        assert_eq!(settle(&mut above, &texts), Some((1, 0.0)));
        assert_eq!(above.label(), "2/2");
    }

    #[test]
    fn 読み終えていないページに当たったら待つ() {
        let texts = [page(0.0, "ab"), page(0.0, "ab"), page(0.0, "ab")];
        let mut search = Search::new(3, (1, 0.0), "ab".to_owned());
        assert_eq!(search.order(), [1, 2, 0]);
        assert_eq!(settle(&mut search, &texts), None);
        assert_eq!(search.label(), "…");
        search.read(1, texts[1].plain().text);
        assert_eq!(settle(&mut search, &texts), Some((1, 0.0)));
        search.go(false);
        assert_eq!(settle(&mut search, &texts), None);
        search.read(0, texts[0].plain().text);
        assert_eq!(settle(&mut search, &texts), Some((0, 0.0)));
        assert_eq!(search.label(), "1/2…");
        search.read(2, texts[2].plain().text);
        search.count(Duration::MAX);
        assert_eq!(search.label(), "1/3");
    }

    #[test]
    fn 見つからない言葉と空の言葉では動かない() {
        let texts = [page(0.0, "ab"), page(0.0, "cd")];
        let mut none = search(&texts, (0, 0.0), "zz");
        assert_eq!(settle(&mut none, &texts), None);
        assert_eq!(none.label(), "なし");
        none.go(true);
        assert_eq!(settle(&mut none, &texts), None);
        let mut empty = search(&texts, (0, 0.0), " ");
        empty.go(true);
        assert_eq!(settle(&mut empty, &texts), None);
        assert_eq!(empty.label(), "");
        // ページのないPDFでも落ちない。
        let mut nothing = Search::new(0, (0, 0.0), "ab".to_owned());
        assert_eq!(settle(&mut nothing, &[]), None);
    }

    #[test]
    fn 読み直しても言葉は残り画面は動かさない() {
        let texts = [page(0.0, "ab"), page(0.0, "ab")];
        let mut search = search(&texts, (0, 0.0), "ab");
        settle(&mut search, &texts);
        search.reload(1, (5, 0.0));
        search.read(0, texts[0].plain().text);
        assert_eq!(settle(&mut search, &texts), None);
        assert_eq!(search.label(), "1/1");
        search.go(true);
        assert_eq!(settle(&mut search, &texts), Some((0, 0.0)));
    }
}
