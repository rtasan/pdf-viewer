//! PDFの目次。階層のまま並べ、選ばれた見出しを返す。

use std::collections::HashMap;

use eframe::egui::{self, FontId, Pos2, Rect, ScrollArea, Sense, UiBuilder, Vec2, text::LayoutJob};

use crate::{
    sidebar::{
        ARROW, Chosen, FONT, PADDING, ROW_HEIGHT, show_arrow, show_empty, show_note, show_row,
    },
    text::fold,
};

/// 階層が1つ下がるごとに、右へ寄せる幅。
const INDENT: f32 = 12.0;
/// これより多く並ぶなら、下の階層をたたんで始める。1画面に収まる目安。
const FEW: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    pub title: String,
    /// 一番上の階層が0。
    pub level: usize,
    /// ページと、その上端からのおおよその高さ（ポイント）。飛び先がなければ`None`。
    pub place: Option<(usize, f32)>,
}

/// 1つのPDFの目次と、その出し方。
pub struct Outline {
    headings: Vec<Heading>,
    /// 中の見出しをたたんでいるか。`headings`と同じ順。
    closed: Vec<bool>,
    filter: String,
    /// 今出している見出しの番号。
    rows: Vec<usize>,
    /// 前のフレームで印を付けた見出し。
    marked: Option<usize>,
    /// 一覧の、前のフレームでの位置。
    offset: f32,
}

impl Outline {
    pub fn new(headings: Vec<Heading>) -> Self {
        let deepest = headings.iter().map(|own| own.level).max().unwrap_or(0);
        let shown = |level| headings.iter().filter(|own| own.level <= level).count();
        let open = (1..=deepest).take_while(|level| shown(*level) <= FEW);
        let open = open.last().unwrap_or(0);
        let closed = headings.iter().map(|own| own.level >= open).collect();
        let mut outline = Self {
            headings,
            closed,
            filter: String::new(),
            rows: Vec::new(),
            marked: None,
            offset: 0.0,
        };
        outline.arrange();
        outline
    }

    /// PDFを読み直した。同じ見出しの、たたみ方を引き継ぐ。
    pub fn replace(&mut self, headings: Vec<Heading>) {
        if headings == self.headings {
            return;
        }
        let old = std::mem::replace(self, Self::new(headings));
        let closed: HashMap<_, _> = paths(&old.headings).into_iter().zip(old.closed).collect();
        for (index, path) in paths(&self.headings).iter().enumerate() {
            if let Some(closed) = closed.get(path) {
                self.closed[index] = *closed;
            }
        }
        (self.filter, self.offset) = (old.filter, old.offset);
        self.arrange();
    }

    #[cfg(test)]
    pub fn titles(&self) -> impl Iterator<Item = &str> {
        let rows = self.rows.iter();
        rows.map(|row| self.headings[*row].title.as_str())
    }

    fn has_children(&self, index: usize) -> bool {
        let next = self.headings.get(index + 1);
        next.is_some_and(|next| next.level > self.headings[index].level)
    }

    /// 出す見出しを選ぶ。絞り込みの間は、たたんだ中からも探す。
    fn arrange(&mut self) {
        let plain = |text: &str| fold(text.chars().map(|c| (0, c))).text;
        let words: Vec<_> = self.filter.split_whitespace().map(plain).collect();
        self.rows.clear();
        // この階層より深い見出しは、たたんだ中にある。
        let mut hidden = usize::MAX;
        for (index, own) in self.headings.iter().enumerate() {
            if !words.is_empty() {
                let title = plain(&own.title);
                if words.iter().all(|word| title.contains(word)) {
                    self.rows.push(index);
                }
            } else if own.level <= hidden {
                self.rows.push(index);
                hidden = if self.closed[index] {
                    own.level
                } else {
                    usize::MAX
                };
            }
        }
    }

    /// `place`を含む節の、出ている行。たたんでいれば、それを含む上の階層の行。
    fn current(&self, place: (usize, f32)) -> Option<usize> {
        let before = self.headings.iter().enumerate().filter_map(|(index, own)| {
            let own = own.place?;
            (own <= place).then_some((own, index))
        });
        let last = before.max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let (_, index) = last?;
        if !self.filter.trim().is_empty() {
            return self.rows.iter().position(|row| *row == index);
        }
        self.rows.iter().rposition(|row| *row <= index)
    }

    pub fn filter(&mut self) -> &mut String {
        &mut self.filter
    }

    /// 絞り込みの文字が変わった。
    pub fn filtered(&mut self) {
        self.arrange();
    }

    /// 一番上の見出し。
    pub fn first(&self) -> Option<Chosen> {
        self.rows
            .first()
            .map(|index| Chosen::Heading(*index, false))
    }

    /// 一覧を出す。`place`は、今読んでいるページと、その中の高さ。
    pub fn show(&mut self, ui: &mut egui::Ui, rect: Rect, place: (usize, f32)) -> Option<Chosen> {
        if self.rows.is_empty() {
            let text = if self.headings.is_empty() {
                "このPDFには目次がありません"
            } else {
                "当てはまる見出しはありません"
            };
            show_empty(ui, rect, text);
            return None;
        }
        let mut ui = ui.new_child(UiBuilder::new().id_salt("outline").max_rect(rect));
        ui.shrink_clip_rect(rect);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let mut area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);

        // 読んでいる節が変わって一覧の外に出たら、見える所まで動かす。
        let current = self.current(place);
        let marked = current.map(|row| self.rows[row]);
        if marked != self.marked
            && let Some(row) = current
        {
            let top = row as f32 * ROW_HEIGHT;
            let shown = self.offset..=self.offset + rect.height() - ROW_HEIGHT;
            if !shown.contains(&top) {
                let limit = self.rows.len() as f32 * ROW_HEIGHT - rect.height();
                let middle = top - (rect.height() - ROW_HEIGHT) / 2.0;
                area = area.vertical_scroll_offset(middle.clamp(0.0, limit.max(0.0)));
            }
        }
        self.marked = marked;

        let (mut chosen, mut toggled) = (None, None);
        let output = area.show_rows(&mut ui, ROW_HEIGHT, self.rows.len(), |ui, shown| {
            for row in shown {
                let index = self.rows[row];
                let (response, on_arrow) = self.show_heading(ui, index, current == Some(row));
                if !response.clicked() {
                    continue;
                }
                let folds = self.has_children(index) && self.filter.trim().is_empty();
                if folds && (on_arrow || self.headings[index].place.is_none()) {
                    toggled = Some(index);
                } else if self.headings[index].place.is_some() {
                    let aside = ui.input(|input| input.modifiers.command);
                    chosen = Some(Chosen::Heading(index, aside));
                }
            }
        });
        self.offset = output.state.clamped_offset().y;
        if let Some(index) = toggled {
            self.closed[index] = !self.closed[index];
            self.arrange();
            ui.ctx().request_repaint();
        }
        chosen
    }

    /// 1行出す。ポインターが、たたむ印の上にあるかも返す。
    fn show_heading(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        current: bool,
    ) -> (egui::Response, bool) {
        let heading = &self.headings[index];
        let visuals = ui.visuals().clone();
        let color = if current {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let background = ui.painter().add(egui::Shape::Noop);
        let font = FontId::proportional(FONT);
        let job = LayoutJob::simple_singleline(heading.title.clone(), font, color);
        // 深い階層でも、文字の場所が残るようにする。
        let deepest = (ui.available_width() * 0.4 / INDENT) as usize;
        let left = PADDING + INDENT * heading.level.min(deepest) as f32;
        let (response, elided) = show_row(ui, left + ARROW, Sense::click(), job);
        let fill = if current {
            Some(visuals.widgets.inactive.bg_fill)
        } else if response.hovered() {
            Some(visuals.widgets.noninteractive.bg_stroke.color)
        } else {
            None
        };
        if let Some(fill) = fill {
            let shape = egui::Shape::rect_filled(response.rect, 0.0, fill);
            ui.painter().set(background, shape);
        }
        let split = response.rect.min.x + left + ARROW;
        if self.has_children(index) && self.filter.trim().is_empty() {
            let center = Pos2::new(response.rect.min.x + left + 3.0, response.rect.center().y);
            show_arrow(ui, center, self.closed[index]);
        }
        if elided {
            show_note(&response, &heading.title);
        }
        let on_arrow = response
            .interact_pointer_pos()
            .is_some_and(|pos| pos.x < split);
        (response, on_arrow)
    }
}

/// 上の階層からつないだ見出し。読み直す前と同じ見出しを見分けるため。
fn paths(headings: &[Heading]) -> Vec<String> {
    let mut parents: Vec<String> = Vec::new();
    let path = |own: &Heading| {
        parents.truncate(own.level);
        let above = parents.last().map_or("", String::as_str);
        let path = format!("{above}\n{}", own.title);
        parents.push(path.clone());
        path
    };
    headings.iter().map(path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 行の頭の空白の数を階層とし、10ページごとに置く。
    fn outline(text: &[&str]) -> Vec<Heading> {
        let heading = |(index, line): (usize, &&str)| {
            let title = line.trim_start();
            Heading {
                title: title.to_owned(),
                level: line.len() - title.len(),
                place: Some((index * 10, 100.0)),
            }
        };
        text.iter().enumerate().map(heading).collect()
    }

    fn titles(outline: &Outline) -> Vec<&str> {
        outline.titles().collect()
    }

    const PAPER: [&str; 6] = [
        "1 Intro",
        "2 Method",
        " 2.1 Data",
        "  Source",
        " 2.2 Model",
        "3 End",
    ];

    #[test]
    fn 少なければ全部を広げ多ければ下の階層をたたんで始める() {
        assert_eq!(titles(&Outline::new(outline(&PAPER))).len(), 6);
        // 3階層目まで出すと40を超えるので、2階層目までにする。
        let mut long = vec!["a", " b"];
        long.extend(["  c"; 50]);
        long.push(" d");
        assert_eq!(titles(&Outline::new(outline(&long))), ["a", "b", "d"]);
        // 一番上の階層は、多くても全部出す。
        let mut wide = vec!["a"; 100];
        wide.push(" b");
        assert_eq!(titles(&Outline::new(outline(&wide))).len(), 100);
        assert!(titles(&Outline::new(Vec::new())).is_empty());
    }

    #[test]
    fn 読んでいる節に印を付けたたんでいれば上の階層に付ける() {
        let mut own = Outline::new(outline(&PAPER));
        let current = |own: &Outline, page, y| {
            let row = own.current((page, y));
            row.map(|row| own.headings[own.rows[row]].title.clone())
        };
        assert_eq!(current(&own, 0, 50.0), None);
        assert_eq!(current(&own, 0, 100.0).unwrap(), "1 Intro");
        assert_eq!(current(&own, 30, 99.0).unwrap(), "2.1 Data");
        assert_eq!(current(&own, 35, 0.0).unwrap(), "Source");
        own.closed[1] = true;
        own.arrange();
        assert_eq!(titles(&own), ["1 Intro", "2 Method", "3 End"]);
        assert_eq!(current(&own, 35, 0.0).unwrap(), "2 Method");
        assert_eq!(current(&own, 99, 0.0).unwrap(), "3 End");
    }

    #[test]
    fn 絞り込みはたたんだ中からも全角と半角を気にせず探す() {
        let mut own = Outline::new(outline(&[
            "１　はじめに",
            " １．１　目的",
            "2 Method",
            " Ｄａｔａ",
        ]));
        own.closed = vec![true; 4];
        let mut find = |filter: &str| {
            *own.filter() = filter.to_owned();
            own.filtered();
            titles(&own).join("/")
        };
        assert_eq!(find("data"), "Ｄａｔａ");
        assert_eq!(find("1 目"), "１．１　目的");
        assert_eq!(find("zzz"), "");
        assert_eq!(find(" "), "１　はじめに/2 Method");
    }

    #[test]
    fn 読み直しても同じ見出しのたたみ方を保つ() {
        let mut own = Outline::new(outline(&PAPER));
        own.closed[1] = true;
        own.arrange();
        let mut next = PAPER.to_vec();
        next.insert(1, "New");
        next.insert(2, " 2.1 Data");
        own.replace(outline(&next));
        assert_eq!(
            titles(&own),
            ["1 Intro", "New", "2.1 Data", "2 Method", "3 End"]
        );
    }
}
