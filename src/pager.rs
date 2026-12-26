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
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: Id,
        pages: Range<usize>,
        count: usize,
    ) -> Option<usize> {
        let opening = std::mem::take(&mut self.opening);
        if opening {
            self.typed = Some((pages.start + 1).to_string());
        }
        let corner = ui.max_rect().max - Vec2::splat(MARGIN + SCROLL_BAR);
        let font = FontId::proportional(FONT);
        let Some(typed) = &mut self.typed else {
            let alpha = self.alpha(ui);
            if alpha > 0.0 {
                let (first, last) = (pages.start + 1, pages.end);
                let own = if first < last {
                    format!("{first}–{last}")
                } else {
                    first.to_string()
                };
                let white = Color32::WHITE.gamma_multiply(alpha);
                let text = format!("{own} / {count}");
                let text = ui.painter().layout_no_wrap(text, font, white);
                let rect = Align2::RIGHT_BOTTOM
                    .anchor_size(corner, text.size() + 2.0 * Vec2::new(MARGIN, 4.0));
                let fill = Color32::from_black_alpha(180).gamma_multiply(alpha);
                ui.painter().rect_filled(rect, 4.0, fill);
                let place = rect.min + Vec2::new(MARGIN, 4.0);
                ui.painter().galley(place, text, white);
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
        let page = page(typed, count).filter(|_| ui.input(|input| input.key_pressed(Key::Enter)));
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

/// 入力した番号のページ。最後のページより大きければ、最後のページにする。
fn page(typed: &str, count: usize) -> Option<usize> {
    let number: usize = fold(typed.chars().map(|c| (0, c))).text.parse().ok()?;
    Some(number.clamp(1, count.max(1)) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 番号をページに直す() {
        assert_eq!(page("12", 21), Some(11));
        assert_eq!(page(" １２ ", 21), Some(11));
        assert_eq!(page("0", 21), Some(0));
        assert_eq!(page("99", 21), Some(20));
        for typed in ["", "a", "-1", "1.5"] {
            assert_eq!(page(typed, 21), None, "{typed}");
        }
    }
}
