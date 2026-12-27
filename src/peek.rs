//! リンクに触れたときに、参照先の周りを見せる小窓。

use eframe::egui::{self, Color32, Rect, Stroke, StrokeKind, UiBuilder, Vec2};

use crate::{
    layout::{Region, Span, page_height},
    pager,
    pdfium::PageSize,
    target::{Area, Destination},
    viewer::{Viewer, Wanted},
    workspace::BACKGROUND,
};

/// 触れてから出すまでの時間（秒）。通り過ぎただけでは出さない。
const DELAY: f64 = 0.3;
/// リンクと小窓のどちらからも離れてから、消すまでの時間（秒）。その間に、小窓の上へ移れる。
const LINGER: f64 = 0.3;
/// 参照先の周りに見せる幅と、見せる範囲の最小の大きさ（ポイント）。
const PADDING: f32 = 12.0;
pub const LEAST: Vec2 = Vec2::new(180.0, 90.0);
/// 1ポイントを、画面の何ポイントで出すかの下限。区画が狭くても読めるようにする。
const LEAST_ZOOM: f32 = 1.3;
/// ウィンドウに対する最大の割合。縦を半分より小さくして、リンクの上か下に必ず入るようにする。
const MOST: Vec2 = Vec2::new(0.6, 0.42);
/// リンクやウィンドウの端との間。
const GAP: f32 = 8.0;

/// 小窓に出すもの。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// リンクの参照先。
    To(Destination),
    /// 参照している所の、ページと範囲。
    From(usize, Area),
}

impl Goal {
    pub fn page(self) -> usize {
        match self {
            Self::To(to) => to.page,
            Self::From(page, _) => page,
        }
    }
}

/// 参照している所`own`の、前後の文章まで広げた範囲。
pub fn around(own: Area, size: PageSize) -> Area {
    const LINES: (f32, f32) = (32.0, 44.0);
    Area {
        top: (own.top - LINES.0).max(0.0),
        bottom: (own.bottom + LINES.1).min(size.height),
        ..own
    }
}

/// 小窓の大きさの決まり（物理ピクセル）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    /// 1ポイントの大きさ。
    unit: f32,
    most: Vec2,
}

/// 小窓に描く部分。
#[derive(Debug, PartialEq)]
pub struct Shot {
    /// ページ全体の幅と、その中で描く範囲。
    pub width: usize,
    pub region: Region,
    /// 印を付ける範囲。参照先がほとんどを占めるなら`None`。
    pub mark: Option<Area>,
}

/// 参照先の周りの、小窓に出す部分を決める。`own`は参照先で、`column`はその段の幅まで広げた範囲。
pub fn shoot(own: Area, column: Area, size: PageSize, limit: Limit) -> Shot {
    let across = (column.width() + PADDING * 2.0).max(LEAST.x);
    let across = across.min(size.width);
    // 見出しのように低いものは、下へ広げて続きも見せる。
    let down = (own.height() + PADDING * 2.0).max(LEAST.y).min(size.height);
    let left = (column.left + column.right - across) / 2.0;
    let left = left.clamp(0.0, size.width - across);
    let top = (own.top - PADDING).clamp(0.0, size.height - down);

    let fit = (limit.most.x / across).min(limit.most.y / down);
    let width = ((limit.unit.min(fit) * size.width).round() as usize).max(1);
    let unit = width as f32 / size.width;
    let span = |start: f32, length: f32, most: usize| {
        let start = ((start * unit) as usize).min(most - 1);
        let end = start + (length * unit).round() as usize;
        Span {
            start,
            end: end.clamp(start + 1, most),
        }
    };
    let region = Region {
        x: span(left, across, width),
        y: span(top, down, page_height(size, width)),
    };
    Shot {
        width,
        region,
        mark: (own.height() < down * 0.6).then_some(own),
    }
}

/// 触れているリンクと、その小窓。
pub struct Peek {
    pub page: usize,
    pub area: Area,
    /// 出せるもの。参照している所は、いくつもあることがある。
    goals: Vec<Goal>,
    at: usize,
    since: f64,
    asked: bool,
    /// リンクと小窓のどちらからも離れた時刻。
    left: Option<f64>,
    window: Option<Window>,
}

/// 出ている小窓。中身は、本文と同じように動かせる。
struct Window {
    viewer: Box<Viewer>,
    page: usize,
    size: Vec2,
    mark: Option<Area>,
    /// 最後に出した所と、そのときのリンクの場所。
    rect: Rect,
    link: Rect,
}

impl Peek {
    pub fn new(page: usize, area: Area, goals: Vec<Goal>, now: f64) -> Self {
        Self {
            page,
            area,
            goals,
            at: 0,
            since: now,
            asked: false,
            left: None,
            window: None,
        }
    }

    /// 今出しているか、頼んでいるもの。
    pub fn goal(&self) -> Goal {
        self.goals[self.at]
    }

    /// `page`の`area`に触れて出したものなら、今が何番目か。
    pub fn at(&self, page: usize, area: Area) -> Option<usize> {
        ((self.page, self.area) == (page, area)).then_some(self.at)
    }

    /// 出ていて、ほかの参照に送れるか。
    pub fn turns(&self) -> bool {
        self.window.is_some() && self.goals.len() > 1
    }

    /// `turns`だけ先の参照に送る。端まで来たら止まる。描けるまでは、前のものを出しておく。
    pub fn turn(&mut self, turns: i32) {
        let at = self.at.saturating_add_signed(turns as isize);
        let at = at.min(self.goals.len() - 1);
        if std::mem::replace(&mut self.at, at) != at {
            self.asked = false;
            self.since = f64::NEG_INFINITY;
        }
    }

    /// 次のフレームでも出しておくか。`touched`は、今このリンクに触れているか。
    /// `other`は、ほかのリンクに触れているか。
    pub fn stays(&mut self, ctx: &egui::Context, touched: bool, other: bool) -> bool {
        let Some(window) = &self.window else {
            return touched;
        };
        let (now, inside, pressed) = ctx.input(|input| {
            let pointer = &input.pointer;
            // つかんで動かしている間は、外に出ても離れたとみなさない。
            let held = pointer.primary_down().then(|| pointer.press_origin());
            let at = held.flatten().or(pointer.latest_pos());
            let near = |at| !other && between(window.link, window.rect).contains(at);
            let inside = at.is_some_and(|at| window.rect.contains(at) || near(at));
            (input.time, inside, pointer.any_pressed())
        });
        if touched || inside {
            self.left = None;
            return true;
        }
        let left = LINGER - (now - *self.left.get_or_insert(now));
        ctx.request_repaint_after_secs(left.max(0.0) as f32);
        left > 0.0 && !pressed
    }

    /// 触れてしばらくたったら、1回だけ小窓の大きさの決まりを返す。`zoom`は、本文の1ポイントの大きさ。
    pub fn wants(&mut self, ctx: &egui::Context, zoom: f32) -> Option<Limit> {
        if self.asked {
            return None;
        }
        let left = DELAY - (ctx.input(|input| input.time) - self.since);
        if left > 0.0 {
            ctx.request_repaint_after_secs(left as f32);
            return None;
        }
        self.asked = true;
        let scale = ctx.pixels_per_point();
        Some(Limit {
            unit: zoom.max(LEAST_ZOOM) * scale,
            most: ctx.content_rect().size() * MOST * scale,
        })
    }

    /// 描けたので、次のフレームから出す。`size`は小窓の大きさ（ポイント）。
    pub fn drawn(&mut self, viewer: Viewer, size: Vec2, mark: Option<Area>) {
        let page = self.goal().page();
        self.window = Some(Window {
            page,
            viewer: Box::new(viewer),
            size,
            mark,
            rect: Rect::NOTHING,
            link: Rect::NOTHING,
        });
    }

    /// 小窓の中身。
    pub fn viewer(&self) -> Option<&Viewer> {
        self.window.as_ref().map(|window| &*window.viewer)
    }

    pub fn viewer_mut(&mut self) -> Option<&mut Viewer> {
        self.window.as_mut().map(|window| &mut *window.viewer)
    }

    /// 描けていれば、`link`のそばに出す。描いてほしいページを返す。
    pub fn show(
        &mut self,
        ui: &egui::Ui,
        link: Rect,
        light: Color32,
        budget: &mut usize,
    ) -> Wanted {
        let Some(window) = &mut self.window else {
            return Wanted::new();
        };
        let scale = ui.pixels_per_point();
        let rect = beside(link, window.size, ui.ctx().content_rect(), scale);
        window.rect = rect;
        window.link = link;
        // 重ねた面にすると、小窓の上での操作が下の本文に届かない。
        let area = egui::Area::new(egui::Id::unique(("peek", window.viewer.tab)))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .fade_in(false);
        let shown = area.show(ui.ctx(), |ui| {
            ui.allocate_rect(rect, egui::Sense::hover());
            let shadow = ui.visuals().popup_shadow.as_shape(rect, 2.0);
            ui.painter().add(shadow);
            ui.painter().rect_filled(rect, 0.0, BACKGROUND);
            let mut inner = ui.new_child(UiBuilder::new().max_rect(rect));
            inner.shrink_clip_rect(rect);
            let viewer = &mut window.viewer;
            let wanted = viewer.show(&mut inner, false, budget);
            let mark = window.mark;
            if let Some(mark) = mark.and_then(|own| viewer.on_screen(window.page, own, scale)) {
                inner.painter().rect_filled(mark.expand(2.0), 2.0, light);
            }
            if self.goals.len() > 1 {
                let text = format!("{} / {}", self.at + 1, self.goals.len());
                pager::badge(ui.painter(), rect.max - Vec2::splat(GAP), text, 1.0);
            }
            let border = Stroke::new(1.0, Color32::from_gray(0x60));
            ui.painter()
                .rect_stroke(rect, 2.0, border, StrokeKind::Outside);
            wanted
        });
        shown.inner
    }
}

/// リンクから小窓へ移るときに通る所。ここにいる間は、ゆっくり動かしても消さない。
fn between(link: Rect, window: Rect) -> Rect {
    let across = link.x_range();
    let across = window.x_range().min.min(across.min)..=window.x_range().max.max(across.max);
    let down = if window.min.y >= link.max.y {
        link.center().y..=window.min.y
    } else {
        window.max.y..=link.center().y
    };
    Rect::from_x_y_ranges(across, down)
}

/// `link`を隠さずに、下か上に置く。
fn beside(link: Rect, size: Vec2, window: Rect, scale: f32) -> Rect {
    let inside = window.shrink(GAP);
    let below = link.max.y + GAP;
    let top = if below + size.y <= inside.max.y {
        below
    } else {
        (link.min.y - GAP - size.y).max(inside.min.y)
    };
    let right = (inside.max.x - size.x).max(inside.min.x);
    let left = (link.center().x - size.x / 2.0).clamp(inside.min.x, right);
    // ピクセルの境目に合わせないと、文字がにじむ。
    let corner = (Vec2::new(left, top) * scale).round() / scale;
    Rect::from_min_size(corner.to_pos2(), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Pos2;

    const A4: PageSize = PageSize {
        width: 600.0,
        height: 800.0,
    };
    const LIMIT: Limit = Limit {
        unit: 2.0,
        most: Vec2::new(1000.0, 500.0),
    };

    fn area(left: f32, top: f32, right: f32, bottom: f32) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    fn size(shot: &Shot) -> (usize, usize) {
        (shot.region.x.len(), shot.region.y.len())
    }

    #[test]
    fn 文献は同じ大きさで周りを少し見せる() {
        let own = area(300.0, 100.0, 550.0, 136.0);
        let shot = shoot(own, own, A4, LIMIT);
        assert_eq!((shot.width, size(&shot)), (1200, (548, 180)));
        assert_eq!((shot.region.x.start, shot.region.y.start), (576, 176));
        assert_eq!(shot.mark, Some(own));
    }

    #[test]
    fn 見出しは段の幅で続きも見せる() {
        let own = area(300.0, 100.0, 350.0, 112.0);
        let column = area(300.0, 100.0, 550.0, 112.0);
        let shot = shoot(own, column, A4, LIMIT);
        assert_eq!((shot.region.x.start, size(&shot)), (576, (548, 180)));
        assert_eq!(shot.mark, Some(own));
    }

    #[test]
    fn 大きい図は小窓に入るまで縮めて印を付けない() {
        let own = area(50.0, 100.0, 550.0, 500.0);
        let shot = shoot(own, own, A4, LIMIT);
        let (across, down) = size(&shot);
        assert!(across <= 1000 && (495..=501).contains(&down), "{shot:?}");
        assert_eq!(shot.mark, None);
    }

    #[test]
    fn 端にある参照先でもページの外に出ない() {
        for own in [
            area(0.0, 0.0, 20.0, 10.0),
            area(580.0, 790.0, 600.0, 800.0),
            area(0.0, 700.0, 600.0, 718.0),
        ] {
            let shot = shoot(own, own, A4, LIMIT);
            let height = page_height(A4, shot.width);
            assert!(shot.region.x.end <= shot.width && shot.region.y.end <= height);
            assert!(size(&shot).0 >= 340 && size(&shot).1 >= 140, "{shot:?}");
        }
        // 小窓より小さいページ。
        let tiny = PageSize {
            width: 50.0,
            height: 30.0,
        };
        let own = area(10.0, 10.0, 20.0, 20.0);
        let shot = shoot(own, own, tiny, LIMIT);
        assert_eq!(size(&shot), (100, 60));
    }

    #[test]
    fn 下に入らなければ上に出してリンクを隠さない() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let size = Vec2::new(400.0, 290.0);
        for y in [0.0, 200.0, 340.0, 380.0, 500.0, 690.0] {
            for x in [0.0, 500.0, 960.0] {
                let link = Rect::from_min_size(Pos2::new(x, y), Vec2::new(40.0, 10.0));
                let own = beside(link, size, window, 1.25);
                assert!(window.contains_rect(own), "{own}");
                assert!(!own.intersects(link), "{own} {link}");
            }
        }
    }
}
