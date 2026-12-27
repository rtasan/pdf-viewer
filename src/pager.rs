//! 区画の右下のページ番号。動いている間だけ出し、`Ctrl+G`で番号の入力欄になる。

use std::{ops::Range, time::Duration};

use eframe::egui::{self, Align2, Color32, FontId, Id, Key, Rect, Sense, StrokeKind, Vec2};

use crate::{
    search::{HEIGHT, MARGIN, SCROLL_BAR, select_all},
    text::fold,
};

/// 止まってから消えるまでの秒数と、そのうち薄くなっていく分。
const SECONDS: f64 = 1.2;
const FADE: f64 = 0.3;
const FONT: f32 = 13.0;
const FIELD_WIDTH: f32 = 48.0;

pub struct Pager {
    /// 最後に動いた時刻（秒）。
    moved_at: f64,
    /// 入力欄の文字。欄を出していない間は`None`。
    typed: Option<String>,
    /// 次のフレームで、入力欄を出すか。
    opening: bool,
}

impl Default for Pager {
    fn default() -> Self {
        Self {
            moved_at: f64::NEG_INFINITY,
            typed: None,
            opening: false,
        }
    }
}

impl Pager {
    /// 表示の位置が動いた。
    pub fn moved(&mut self, now: f64) {
        self.moved_at = now;
    }

    pub fn open(&mut self) {
        self.opening = true;
    }

    /// 表に出ていない間は、何も出さない。
    pub fn hide(&mut self) {
        *self = Self::default();
    }

    /// 見えているページ`pages`の番号を出す。番号で移るなら、そのページを返す。
    ///
    /// `labels`は、印刷された番号が先頭から数えた番号と違うときの、各ページの番号。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: Id,
        pages: Range<usize>,
        count: usize,
        labels: &[String],
    ) -> Option<usize> {
        let opening = std::mem::take(&mut self.opening);
        if opening {
            let label = labels.get(pages.start).filter(|label| !label.is_empty());
            let number = || (pages.start + 1).to_string();
            self.typed = Some(label.cloned().unwrap_or_else(number));
        }
        let corner = ui.max_rect().max - Vec2::splat(MARGIN + SCROLL_BAR);
        let font = FontId::proportional(FONT);
        let Some(typed) = &mut self.typed else {
            let alpha = self.alpha(ui);
            if alpha > 0.0 {
                badge(ui.painter(), corner, caption(&pages, count, labels), alpha);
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
        // 欄の上でのクリックを、下のページに渡さない。
        ui.interact(rect, id.with("box"), Sense::click_and_drag());
        let border = visuals.widgets.noninteractive.bg_stroke;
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
        // `Enter`と`Esc`を押すか、ほかの所をクリックすると、入力が終わる。
        if response.has_focus() {
            return None;
        }
        let page =
            page(typed, count, labels).filter(|_| ui.input(|input| input.key_pressed(Key::Enter)));
        self.typed = None;
        ui.ctx().request_repaint();
        page
    }

    /// 番号の濃さ。消えるまでの間は、描き直しも頼む。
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
pub fn badge(painter: &egui::Painter, corner: egui::Pos2, text: String, alpha: f32) {
    let white = Color32::WHITE.gamma_multiply(alpha);
    let text = painter.layout_no_wrap(text, FontId::proportional(FONT), white);
    let size = text.size() + 2.0 * Vec2::new(MARGIN, 4.0);
    let rect = Align2::RIGHT_BOTTOM.anchor_size(corner, size);
    let fill = Color32::from_black_alpha(180).gamma_multiply(alpha);
    painter.rect_filled(rect, 4.0, fill);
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
    if typed.is_empty() {
        return None;
    }
    let printed = labels.iter().position(|label| plain(label) == typed);
    let counted = || Some(typed.parse::<usize>().ok()?.clamp(1, count.max(1)) - 1);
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
    fn 印刷された番号が違うときだけ両方を出す() {
        let labels = ["", "i", "ii", "1", "2", "3"].map(str::to_owned);
        assert_eq!(caption(&(4..5), 21, &[]), "5 / 21");
        assert_eq!(caption(&(4..6), 21, &[]), "5–6 / 21");
        assert_eq!(caption(&(0..1), 6, &labels), "1 / 6");
        assert_eq!(caption(&(2..3), 6, &labels), "ii（3 / 6）");
        assert_eq!(caption(&(2..4), 6, &labels), "ii–1（3–4 / 6）");
    }
}
