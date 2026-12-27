//! パスワードが要るPDFの、区画の中に出す入力欄。

use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, StrokeKind, Vec2};

const SIZE: Vec2 = Vec2::new(340.0, 128.0);
const PADDING: f32 = 16.0;
const FIELD_HEIGHT: f32 = 28.0;
const BUTTON_WIDTH: f32 = 60.0;

/// 入力欄の状態。パスワードは、送ったらここには残さない。
#[derive(Default)]
pub struct Unlock {
    typed: String,
    /// 送って、返事を待っているか。
    sent: bool,
    wrong: bool,
    /// 入力できる状態にしたか。
    focused: bool,
}

impl Unlock {
    /// 開けなかった。送った後なら、パスワードが違っている。
    pub fn refused(&mut self) {
        *self = Self {
            wrong: self.sent,
            ..Self::default()
        };
    }

    /// 裏に回った。次に表に出たら、すぐ入力できるようにする。
    pub fn hide(&mut self) {
        self.focused = false;
    }

    /// 欄を出し、送られたパスワードを返す。
    pub fn show(&mut self, ui: &mut egui::Ui, focused: bool) -> Option<String> {
        let visuals = ui.visuals().clone();
        let rect = Rect::from_center_size(ui.max_rect().center(), SIZE);
        let border = visuals.widgets.noninteractive.bg_stroke;
        let painter = ui.painter();
        painter.rect(rect, 6.0, visuals.panel_fill, border, StrokeKind::Outside);
        let inside = rect.shrink(PADDING);
        let line = |pos: Pos2, align, text: &str, color: Color32| {
            painter.text(pos, align, text, FontId::proportional(14.0), color)
        };
        let title = "このPDFを開くには、パスワードが必要です";
        line(
            inside.min,
            Align2::LEFT_TOP,
            title,
            visuals.strong_text_color(),
        );
        let (note, color) = if self.sent {
            ("開いています…", visuals.text_color())
        } else if self.wrong {
            (
                "パスワードが違います。もう一度入力してください",
                visuals.error_fg_color,
            )
        } else {
            ("パスワードは保存しません", visuals.weak_text_color())
        };
        line(inside.left_bottom(), Align2::LEFT_BOTTOM, note, color);

        let row = Rect::from_center_size(rect.center(), Vec2::new(inside.width(), FIELD_HEIGHT));
        let button = row.with_min_x(row.max.x - BUTTON_WIDTH);
        let field = row.with_max_x(button.min.x - 8.0);
        let edit = egui::TextEdit::singleline(&mut self.typed)
            .password(true)
            .font(FontId::proportional(14.0))
            .align(Align2::LEFT_CENTER);
        let response = ui
            .add_enabled_ui(!self.sent, |ui| ui.put(field, edit))
            .inner;
        if focused && !self.sent && !std::mem::replace(&mut self.focused, true) {
            response.request_focus();
        }
        let entered = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let ready = !self.sent && !self.typed.is_empty();
        let clicked = ui.add_enabled_ui(ready, |ui| ui.put(button, egui::Button::new("開く")));
        if ready && (entered || clicked.inner.clicked()) {
            self.sent = true;
            return Some(std::mem::take(&mut self.typed));
        }
        // 空のまま`Enter`を押しても、続けて入力できるようにする。
        if entered {
            response.request_focus();
        }
        None
    }
}
