//! リンクに触れたときに、参照先の周りを見せる小窓。

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    layout::{Region, Span, page_height},
    pdfium::PageSize,
    target::{Area, Destination},
};

/// 触れてから出すまでの時間（秒）。通り過ぎただけでは出さない。
const DELAY: f64 = 0.3;
/// 参照先の周りに見せる幅と、見せる範囲の最小の大きさ（ポイント）。
const PADDING: f32 = 12.0;
pub const LEAST: Vec2 = Vec2::new(180.0, 90.0);
/// 1ポイントを、画面の何ポイントで出すかの下限。区画が狭くても読めるようにする。
const LEAST_ZOOM: f32 = 1.3;
/// ウィンドウに対する最大の割合。縦を半分より小さくして、リンクの上か下に必ず入るようにする。
const MOST: Vec2 = Vec2::new(0.6, 0.42);
/// リンクやウィンドウの端との間。
const GAP: f32 = 8.0;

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
    /// 描いた画像の中で、参照先のある所。ほとんどを占めるなら`None`。
    pub target: Option<Rect>,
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
    let corner = Pos2::new(region.x.start as f32, region.y.start as f32);
    let target = Rect::from_min_max(
        Pos2::new(own.left, own.top) * unit - corner.to_vec2(),
        Pos2::new(own.right, own.bottom) * unit - corner.to_vec2(),
    );
    let target = (own.height() < down * 0.6).then_some(target);
    Shot {
        width,
        region,
        target,
    }
}

/// 触れているリンクと、その小窓。
pub struct Peek {
    pub page: usize,
    pub area: Area,
    pub to: Destination,
    since: f64,
    asked: bool,
    picture: Option<(TextureHandle, Option<Rect>)>,
}

impl Peek {
    pub fn new(page: usize, area: Area, to: Destination, now: f64) -> Self {
        Self {
            page,
            area,
            to,
            since: now,
            asked: false,
            picture: None,
        }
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

    pub fn drawn(&mut self, ctx: &egui::Context, image: ColorImage, target: Option<Rect>) {
        let texture = ctx.load_texture("peek", image, TextureOptions::LINEAR);
        self.picture = Some((texture, target));
    }

    #[cfg(test)]
    pub fn is_drawn(&self) -> bool {
        self.picture.is_some()
    }

    /// 描けていれば、`link`のそばに出す。
    pub fn show(&self, ui: &egui::Ui, link: Rect, light: Color32) {
        let Some((texture, target)) = &self.picture else {
            return;
        };
        let scale = ui.pixels_per_point();
        let size = texture.resolution_vec2() / scale;
        let rect = beside(link, size, ui.ctx().content_rect(), scale);
        let id = egui::Id::unique("peek");
        let layer = egui::LayerId::new(egui::Order::Tooltip, id);
        let painter = ui.ctx().layer_painter(layer);
        let visuals = ui.visuals();
        painter.add(visuals.popup_shadow.as_shape(rect, 2.0));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(texture.id(), rect, uv, Color32::WHITE);
        if let Some(target) = target {
            let target = (*target / scale).translate(rect.min.to_vec2());
            painter.rect_filled(target.expand(2.0).intersect(rect), 2.0, light);
        }
        let border = Stroke::new(1.0, Color32::from_gray(0x60));
        painter.rect_stroke(rect, 2.0, border, StrokeKind::Outside);
    }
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
        let target = Rect::from_min_max(Pos2::new(24.0, 24.0), Pos2::new(524.0, 96.0));
        assert_eq!(shot.target, Some(target));
    }

    #[test]
    fn 見出しは段の幅で続きも見せる() {
        let own = area(300.0, 100.0, 350.0, 112.0);
        let column = area(300.0, 100.0, 550.0, 112.0);
        let shot = shoot(own, column, A4, LIMIT);
        assert_eq!((shot.region.x.start, size(&shot)), (576, (548, 180)));
        let target = Rect::from_min_max(Pos2::new(24.0, 24.0), Pos2::new(124.0, 48.0));
        assert_eq!(shot.target, Some(target));
    }

    #[test]
    fn 大きい図は小窓に入るまで縮めて印を付けない() {
        let own = area(50.0, 100.0, 550.0, 500.0);
        let shot = shoot(own, own, A4, LIMIT);
        let (across, down) = size(&shot);
        assert!(across <= 1000 && (495..=501).contains(&down), "{shot:?}");
        assert_eq!(shot.target, None);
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
