//! 参照用区画の右上に出す、「図2の参照 1 / 9」の欄。前と次の参照に送る。

use eframe::egui::{self, Align2, FontId, Id, Pos2, Rect, Sense, StrokeKind};

use crate::{
    peek::Goal,
    search::{HEIGHT, MARGIN, Mark, SCROLL_BAR, show_button},
};

const BUTTON: f32 = 24.0;
const FONT: f32 = 13.0;

/// 1つの番号を参照している所と、今出している所。
pub struct Trail {
    name: String,
    goals: Vec<Goal>,
    at: usize,
}

impl Trail {
    /// 参照が1か所だけなら、送る先がないので作らない。
    pub fn new(name: String, goals: Vec<Goal>, at: usize) -> Option<Self> {
        (goals.len() > 1).then_some(Self { name, goals, at })
    }

    /// 今出している所。
    #[cfg(test)]
    pub fn goal(&self) -> Goal {
        self.goals[self.at]
    }

    /// `step`だけ先の参照に送る。端なら動かず、`None`を返す。
    pub fn go(&mut self, step: i32) -> Option<Goal> {
        let at = self.at.saturating_add_signed(step as isize);
        let at = at.min(self.goals.len() - 1);
        (std::mem::replace(&mut self.at, at) != at).then(|| self.goals[at])
    }

    /// 区画の右上に出し、押されたボタンの分だけ送る量を返す。`lower`は、上に空ける高さ。
    pub fn show(&self, ui: &egui::Ui, id: Id, lower: f32) -> i32 {
        let pane = ui.max_rect();
        let visuals = ui.visuals();
        let text = format!(
            "{}の参照　{} / {}",
            self.name,
            self.at + 1,
            self.goals.len()
        );
        let font = FontId::proportional(FONT);
        let text = ui
            .painter()
            .layout_no_wrap(text, font, visuals.text_color());
        let width = text.size().x + BUTTON * 2.0 + 24.0;
        let corner = Pos2::new(
            pane.max.x - MARGIN - SCROLL_BAR,
            pane.min.y + MARGIN + lower,
        );
        let rect = Rect::from_x_y_ranges(corner.x - width..=corner.x, corner.y..=corner.y + HEIGHT);
        // 欄の上でのクリックを、下のページに渡さない。
        ui.interact(rect, id.with("box"), Sense::click_and_drag());
        let border = visuals.widgets.noninteractive.bg_stroke;
        let painter = ui.painter();
        painter.rect(rect, 4.0, visuals.panel_fill, border, StrokeKind::Outside);
        let inside = rect.shrink(5.0);
        let left = Pos2::new(inside.min.x + 5.0, inside.center().y);
        let place = Align2::LEFT_CENTER.anchor_size(left, text.size());
        painter.galley(place.min, text, visuals.text_color());

        let button = |place: usize| {
            let right = inside.max.x - BUTTON * place as f32;
            Rect::from_x_y_ranges(right - BUTTON..=right, inside.y_range())
        };
        let next = show_button(ui, button(0), id.with("next"), Mark::Down, "次（Enter）");
        let previous = "前（Shift+Enter）";
        let previous = show_button(ui, button(1), id.with("previous"), Mark::Up, previous);
        i32::from(next) - i32::from(previous)
    }
}
