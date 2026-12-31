//! 区画の右下のページ番号。動いている間と、ポインターを近づけたときに出す。押すか`Ctrl+G`で、
//! 番号の入力欄になる。

use std::{ops::Range, time::Duration};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Pos2, Rect, Sense, StrokeKind, Vec2,
};

use crate::{
    search::{HEIGHT, MARGIN, SCROLL_BAR, select_all},
    text::fold,
};

/// 止まってから消えるまでの秒数と、そのうち薄くなっていく分。
const SECONDS: f64 = 1.2;
const FADE: f64 = 0.3;
const FONT: f32 = 13.0;
const FIELD_WIDTH: f32 = 48.0;
/// 番号を出す、右下の角からの近さ。
const NEAR: Vec2 = Vec2::new(180.0, 100.0);

/// 番号を出すときの、区画の様子。
pub struct Scene<'a> {
    /// 見えているページ。
    pub pages: Range<usize>,
    pub count: usize,
    /// 印刷された番号が先頭から数えた番号と違うときの、各ページの番号。
    pub labels: &'a [String],
    /// ポインターが近くにあるときの、見えているリンクの範囲。番号と重なるリンクがあれば、
    /// リンクを押せるように、番号は押せなくする。
    pub links: Option<&'a [Rect]>,
    /// 時間がたっても消さずにおくか。
    pub hold: bool,
}

/// 近づけると出て、しばらくすると消える、押せる札。
pub struct Badge {
    /// 最後に動いた時刻（秒）。
    moved_at: f64,
    /// 時間がたっても消さずにいるか。
    held: bool,
    /// 札に触れているか。
    touched: bool,
}

impl Default for Badge {
    fn default() -> Self {
        Self {
            moved_at: f64::NEG_INFINITY,
            held: false,
            touched: false,
        }
    }
}

#[derive(Default)]
pub struct Pager {
    badge: Badge,
    /// 入力欄の文字。欄を出していない間は`None`。
    typed: Option<String>,
    /// 次のフレームで、入力欄を出すか。
    opening: bool,
    /// 入力した番号のページがなかったか。打ち直すまで続く。
    wrong: bool,
    /// 区画の右端から、左へ寄せている長さ。
    shift: f32,
    /// 番号か入力欄の左端。隣に倍率を並べる。
    left: f32,
    /// 隣に出ている倍率の幅。
    beside: f32,
}

/// 番号に触れている間は、広がったスクロールバーが戻っても、番号を動かさない。
fn shifted(shift: f32, wanted: f32, using: bool) -> f32 {
    if using { shift.max(wanted) } else { wanted }
}

impl Pager {
    /// 表示の位置が動いた。
    pub fn moved(&mut self, now: f64) {
        self.badge.moved(now);
    }

    pub fn is_touched(&self) -> bool {
        self.badge.touched
    }

    /// 番号か入力欄の左端。
    pub fn left(&self) -> f32 {
        self.left
    }

    /// 隣に出した倍率の幅を覚え、そこも右下に近いとみなす。
    pub fn set_beside(&mut self, width: f32) {
        self.beside = width;
    }

    #[cfg(test)]
    pub fn beside(&self) -> f32 {
        self.beside
    }

    pub fn open(&mut self) {
        self.opening = true;
    }

    /// 表に出ていない間は、何も出さない。
    pub fn hide(&mut self) {
        *self = Self::default();
    }

    /// ポインターが、区画`pane`の右下に近いか。何かをドラッグしている間は、近くないとみなす。
    /// `beside`は、隣の倍率を使っているか。
    pub fn is_near(&self, ui: &egui::Ui, pane: Rect, beside: bool) -> bool {
        let more = Vec2::new(self.shift + self.beside, 0.0);
        let area = Rect::from_min_max(pane.max - NEAR - more, pane.max);
        ui.rect_contains_pointer(area)
            && (beside || self.badge.touched || !ui.input(|own| own.pointer.any_down()))
    }

    /// 左へ寄せる長さを決める。`hidden`は、広がったスクロールバーに隠れる長さ。`beside`は、
    /// 隣の倍率を使っているか。
    pub fn shift(&mut self, hidden: f32, beside: bool) -> f32 {
        let using = beside || self.badge.touched || self.typed.is_some();
        self.shift = shifted(self.shift, hidden, using);
        self.shift
    }

    /// 見えているページの番号を出す。番号で移るなら、そのページを返す。
    pub fn show(&mut self, ui: &mut egui::Ui, id: Id, scene: Scene<'_>) -> Option<usize> {
        let Scene {
            pages,
            count,
            labels,
            links,
            hold,
        } = scene;
        let opening = std::mem::take(&mut self.opening);
        if opening {
            let label = labels.get(pages.start).filter(|label| !label.is_empty());
            let number = || (pages.start + 1).to_string();
            self.typed = Some(label.cloned().unwrap_or_else(number));
            self.wrong = false;
            self.badge.touched = false;
        }
        let corner = ui.max_rect().max - Vec2::splat(MARGIN + SCROLL_BAR);
        let font = FontId::proportional(FONT);
        let Some(typed) = &mut self.typed else {
            let text = caption(&pages, count, labels);
            self.left = badge_area(ui.painter(), corner, &text).min.x;
            let tip = "ページ番号で移る（Ctrl+G）";
            let (_, response) = self.badge.show(ui, id, corner, text, links, hold, tip);
            if response.is_some_and(|response| response.clicked()) {
                self.open();
                ui.ctx().request_repaint();
            }
            return None;
        };

        let visuals = ui.visuals().clone();
        let text = format!("/ {count}");
        let text = ui
            .painter()
            .layout_no_wrap(text, font.clone(), visuals.text_color());
        let size = Vec2::new(FIELD_WIDTH + text.size().x + 3.0 * MARGIN, HEIGHT);
        let rect = Align2::RIGHT_BOTTOM.anchor_size(corner, size);
        self.left = rect.min.x;
        // 欄の上でのクリックを、下のページに渡さない。
        ui.interact(rect, id.with("box"), Sense::click_and_drag());
        let border = if self.wrong {
            egui::Stroke::new(1.5, visuals.error_fg_color)
        } else {
            visuals.widgets.noninteractive.bg_stroke
        };
        let painter = ui.painter();
        painter.rect(rect, 4.0, visuals.panel_fill, border, StrokeKind::Outside);
        let right = rect.max.x - MARGIN - text.size().x;
        let middle = rect.center().y - text.size().y / 2.0;
        painter.galley(egui::pos2(right, middle), text, visuals.text_color());

        let field = id.with("field");
        let edit = egui::TextEdit::singleline(typed)
            .id(field)
            .font(font)
            .align(Align2::RIGHT_CENTER);
        let left = rect.min.x + MARGIN;
        let space = Rect::from_x_y_ranges(left..=left + FIELD_WIDTH, rect.shrink(5.0).y_range());
        let response = ui.put(space, edit);
        if opening {
            response.request_focus();
            select_all(ui.ctx(), field, typed);
            return None;
        }
        if response.changed() {
            self.wrong = false;
            ui.ctx().request_repaint();
        }
        // `Enter`と`Esc`を押すか、ほかの所をクリックすると、入力が終わる。
        if response.has_focus() {
            return None;
        }
        let entered = ui.input(|input| input.key_pressed(Key::Enter));
        let page = page(typed, count, labels).filter(|_| entered);
        if entered && page.is_none() && !typed.trim().is_empty() {
            // 打ち直せるように、欄を残す。
            self.wrong = true;
            response.request_focus();
            select_all(ui.ctx(), field, typed);
            ui.ctx().request_repaint();
            return None;
        }
        self.typed = None;
        ui.ctx().request_repaint();
        page
    }
}

impl Badge {
    /// 札の示すものが動いた。
    pub fn moved(&mut self, now: f64) {
        self.moved_at = now;
    }

    pub fn is_touched(&self) -> bool {
        self.touched
    }

    /// 右下の角が`corner`に来るように出す。出した範囲と、押せるときはその操作を返す。
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &egui::Ui,
        id: Id,
        corner: Pos2,
        text: String,
        links: Option<&[Rect]>,
        hold: bool,
        tip: &str,
    ) -> (Option<Rect>, Option<egui::Response>) {
        let now = ui.input(|input| input.time);
        let rect = badge_area(ui.painter(), corner, &text);
        let free = links.is_some_and(|links| !links.iter().any(|link| link.intersects(rect)));
        if free && ui.input(|input| input.pointer.delta() != Vec2::ZERO) {
            self.moved(now);
        }
        // 前のフレームで触れていた札は、ここでは必ず見えている。
        self.touched &= free && ui.rect_contains_pointer(rect);
        let held = hold || self.touched;
        if held || self.held {
            self.moved(now);
        }
        self.held = held;
        let alpha = if held { 1.0 } else { self.alpha(ui) };
        if alpha == 0.0 {
            self.touched = false;
            return (None, None);
        }
        let response = free.then(|| {
            // ドラッグも受け取らないと、押したときに下のページの文字の選択が始まる。
            let response = ui.interact(rect, id.with("badge"), Sense::click_and_drag());
            let touched = response.contains_pointer();
            if touched != self.touched {
                self.touched = touched;
                ui.ctx().request_repaint();
            }
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip)
        });
        let fill = if self.touched {
            Color32::from_gray(0x50)
        } else {
            Color32::from_black_alpha(180)
        };
        paint_badge(ui.painter(), corner, text, fill, alpha);
        (Some(rect), response)
    }

    /// 札の濃さ。消えるまでの間は、描き直しも頼む。
    fn alpha(&self, ui: &egui::Ui) -> f32 {
        let left = self.moved_at + SECONDS - ui.input(|input| input.time);
        if left > 0.0 {
            let wait = Duration::from_secs_f64((left - FADE).max(0.0));
            ui.ctx().request_repaint_after(wait);
        }
        (left / FADE).clamp(0.0, 1.0) as f32
    }
}

/// 右下の角が`corner`に来るように、番号を黒い札に書く。
pub fn badge(painter: &egui::Painter, corner: Pos2, text: String, alpha: f32) {
    paint_badge(painter, corner, text, Color32::from_black_alpha(180), alpha);
}

/// 札の範囲。
fn badge_area(painter: &egui::Painter, corner: Pos2, text: &str) -> Rect {
    let font = FontId::proportional(FONT);
    let text = painter.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let size = text.size() + 2.0 * Vec2::new(MARGIN, 4.0);
    Align2::RIGHT_BOTTOM.anchor_size(corner, size)
}

fn paint_badge(painter: &egui::Painter, corner: Pos2, text: String, fill: Color32, alpha: f32) {
    let rect = badge_area(painter, corner, &text);
    let white = Color32::WHITE.gamma_multiply(alpha);
    let text = painter.layout_no_wrap(text, FontId::proportional(FONT), white);
    painter.rect_filled(rect, 4.0, fill.gamma_multiply(alpha));
    painter.galley(rect.min + Vec2::new(MARGIN, 4.0), text, white);
}

/// 見えているページの番号。印刷された番号が違えば、先に書く。
fn caption(pages: &Range<usize>, count: usize, labels: &[String]) -> String {
    let (first, last) = (pages.start, pages.end.max(pages.start + 1) - 1);
    let span = |first: String, last: String| {
        if first == last {
            first
        } else {
            format!("{first}–{last}")
        }
    };
    let own = span((first + 1).to_string(), (last + 1).to_string());
    let label = |page| labels.get(page).cloned().unwrap_or_default();
    let printed = span(label(first), label(last));
    if printed.is_empty() || printed == own {
        format!("{own} / {count}")
    } else {
        format!("{printed}（{own} / {count}）")
    }
}

/// 入力した番号のページ。印刷された番号を優先し、なければ先頭から数える。最後のページより
/// 大きければ、最後のページにする。
fn page(typed: &str, count: usize, labels: &[String]) -> Option<usize> {
    // 全角と半角、大文字と小文字の違いを気にしない。
    let plain = |text: &str| fold(text.chars().map(|c| (0, c))).text;
    let typed = plain(typed);
    if typed.is_empty() || count == 0 {
        return None;
    }
    let printed = labels
        .iter()
        .take(count)
        .position(|label| plain(label) == typed);
    let counted = || Some(typed.parse::<usize>().ok()?.clamp(1, count) - 1);
    printed.or_else(counted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 番号をページに直す() {
        assert_eq!(page("12", 21, &[]), Some(11));
        assert_eq!(page(" １２ ", 21, &[]), Some(11));
        assert_eq!(page("0", 21, &[]), Some(0));
        assert_eq!(page("99", 21, &[]), Some(20));
        for typed in ["", "a", "-1", "1.5"] {
            assert_eq!(page(typed, 21, &[]), None, "{typed}");
        }
    }

    #[test]
    fn 番号を使っている間は右へ戻さない() {
        assert_eq!(shifted(0.0, 88.0, false), 88.0);
        assert_eq!(shifted(88.0, 20.0, false), 20.0);
        assert_eq!(shifted(88.0, 20.0, true), 88.0);
        assert_eq!(shifted(20.0, 88.0, true), 88.0);
    }

    #[test]
    fn 印刷された番号を優先してページに直す() {
        // 番号のない表紙の後に、i、ii、1、2、3と続く。
        let labels = ["", "i", "ii", "1", "2", "3"].map(str::to_owned);
        assert_eq!(page("ii", 6, &labels), Some(2));
        assert_eq!(page(" ＩＩ", 6, &labels), Some(2));
        assert_eq!(page("2", 6, &labels), Some(4));
        // 印刷された番号にないものは、先頭から数える。
        assert_eq!(page("5", 6, &labels), Some(4));
        assert_eq!(page("99", 6, &labels), Some(5));
        assert_eq!(page("", 6, &labels), None);
        assert_eq!(page("iv", 6, &labels), None);
    }

    #[test]
    fn ページが減った後の古いラベルでは範囲外を返さない() {
        let labels = ["i", "ii", "iii", "1", "2", "A-1"].map(str::to_owned);
        // 6ページから3ページに減り、まだ古いラベルが残っている。
        assert_eq!(page("A-1", 3, &labels), None);
        // なくなったページの数字ラベルは、先頭から数えた番号として扱う。
        assert_eq!(page("1", 3, &labels), Some(0));
        assert_eq!(page("2", 3, &labels), Some(1));
        // 残っているページのラベルと、先頭から数えた番号は今までどおり。
        assert_eq!(page("ii", 3, &labels), Some(1));
        assert_eq!(page("99", 3, &labels), Some(2));
        assert_eq!(page("i", 0, &labels), None);
        assert_eq!(page("1", 0, &labels), None);
    }

    #[test]
    fn 印刷された番号が違うときだけ両方を出す() {
        let labels = ["", "i", "ii", "1", "2", "3"].map(str::to_owned);
        assert_eq!(caption(&(4..5), 21, &[]), "5 / 21");
        assert_eq!(caption(&(4..6), 21, &[]), "5–6 / 21");
        assert_eq!(caption(&(0..1), 6, &labels), "1 / 6");
        assert_eq!(caption(&(2..3), 6, &labels), "ii（3 / 6）");
        assert_eq!(caption(&(2..4), 6, &labels), "ii–1（3–4 / 6）");
    }
}
