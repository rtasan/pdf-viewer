//! 倍率の表示。倍率を変えたときと、ポインターを右下に近づけたときに、ページ番号の左に出す。
//! 押すと、合わせ方と倍率を選べる。

use std::ops::RangeInclusive;

use eframe::egui::{self, Id, Popup, PopupCloseBehavior, Pos2, Rect, RectAlign};

use crate::{history::Fit, menu, pager::Badge};

/// 選べる倍率（パーセント）。
const PERCENTS: [u16; 8] = [50, 75, 100, 125, 150, 200, 300, 400];
/// 紙の1ポイント（1/72インチ）の、実寸での画面の長さ。Windowsは1インチを96とみなす。
const ACTUAL: f32 = 96.0 / 72.0;

/// 紙の幅が`paper`のページを、幅`shown`で出しているときの倍率（パーセント）。
pub fn percent(shown: f32, paper: f32) -> f32 {
    shown / (paper * ACTUAL) * 100.0
}

/// `percent`の逆。
pub fn width(percent: f32, paper: f32) -> f32 {
    paper * ACTUAL * percent / 100.0
}

/// 選ばれたもの。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Fit(Fit),
    Percent(f32),
    /// キーで拡大、縮小するのと同じ回数。縮小なら負。
    Step(i32),
}

/// 今の倍率。
pub struct State {
    pub percent: f32,
    /// 何かに合わせていれば、その合わせ方。
    pub fit: Option<Fit>,
    /// 出せる倍率の範囲。
    pub limit: RangeInclusive<f32>,
}

#[derive(Default)]
pub struct Gauge {
    badge: Badge,
    open: bool,
}

impl Gauge {
    /// 倍率を変えた。
    pub fn moved(&mut self, now: f64) {
        self.badge.moved(now);
    }

    /// 触れているか、メニューを出している。
    pub fn is_used(&self) -> bool {
        self.open || self.badge.is_touched()
    }

    /// 右下の角が`corner`に来るように出して、選ばれたものと、出した範囲を返す。
    /// `links`と`hold`は、ページ番号と同じ。
    pub fn show(
        &mut self,
        ui: &egui::Ui,
        id: Id,
        corner: Pos2,
        state: &State,
        links: Option<&[Rect]>,
        hold: bool,
    ) -> (Option<Choice>, Option<Rect>) {
        let menu = id.with("menu");
        self.open = Popup::is_id_open(ui.ctx(), menu);
        // メニューの上へ動かした後も、メニューの元になる札を残す。
        let links = if self.open { Some(&[][..]) } else { links };
        let hold = hold || self.open;
        let tip = "倍率を選ぶ";
        let (area, response) = self
            .badge
            .show(ui, id, corner, caption(state), links, hold, tip);
        let chosen = response.and_then(|response| {
            Popup::menu(&response)
                .id(menu)
                .align(RectAlign::TOP_END)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| show_menu(ui, state))?
                .inner
        });
        (chosen, area)
    }
}

fn caption(state: &State) -> String {
    let percent = state.percent.round();
    match state.fit {
        Some(Fit::Width) => format!("幅に合わせる（{percent}%）"),
        Some(Fit::Page) => format!("ページ全体（{percent}%）"),
        None => format!("{percent}%"),
    }
}

fn show_menu(ui: &mut egui::Ui, state: &State) -> Option<Choice> {
    let mut chosen = None;
    // 続けて押せるように、この2つではメニューを閉じない。
    for (text, keys, step) in [("拡大", "Ctrl++", 1), ("縮小", "Ctrl+-", -1)] {
        if menu::item(ui, text, keys) {
            chosen = Some(Choice::Step(step));
        }
    }
    ui.separator();
    if let Some(fit) = fit_items(ui, state.fit) {
        chosen = Some(Choice::Fit(fit));
        ui.close();
    }
    ui.separator();
    for percent in PERCENTS.map(f32::from) {
        let same = state.fit.is_none() && (state.percent - percent).abs() < 0.5;
        ui.add_enabled_ui(state.limit.contains(&percent), |ui| {
            if menu::choice(ui, &format!("{percent}%"), same) {
                chosen = Some(Choice::Percent(percent));
                ui.close();
            }
        });
    }
    chosen
}

/// 合わせ方の項目。`current`に印を付ける。
pub fn fit_items(ui: &mut egui::Ui, current: Option<Fit>) -> Option<Fit> {
    let items = [
        ("幅に合わせる", Fit::Width),
        ("ページ全体を表示", Fit::Page),
    ];
    let mut chosen = None;
    for (text, fit) in items {
        if menu::choice(ui, text, current == Some(fit)) {
            chosen = Some(fit);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 実寸を100パーセントとする() {
        // A4の幅は8.27インチ。
        assert!((width(100.0, 595.3) - 793.7).abs() < 0.1);
        assert!((percent(width(125.0, 595.3), 595.3) - 125.0).abs() < 0.01);
    }

    #[test]
    fn 合わせているときは合わせ方も出す() {
        let text = |fit| {
            caption(&State {
                percent: 124.6,
                fit,
                limit: 30.0..=1000.0,
            })
        };
        assert_eq!(text(None), "125%");
        assert_eq!(text(Some(Fit::Width)), "幅に合わせる（125%）");
        assert_eq!(text(Some(Fit::Page)), "ページ全体（125%）");
    }
}
