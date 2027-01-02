//! 中ボタンのクリックで、ポインターを離した向きに動き続けるスクロール。動きはChromiumに合わせる。

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, Vec2};

/// 目印からこれより近ければ、動かさない。
const REST: f32 = 15.0;
/// 目印の大きさ。
const RADIUS: f32 = 14.0;

/// 1フレームのポインターの様子。
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    /// ウィンドウの外にあれば`None`。
    pub at: Option<Pos2>,
    /// 中ボタンを押しているか。
    pub held: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Autoscroll {
    anchor: Pos2,
    /// 始めたときから、中ボタンを押したままか。
    held: bool,
    /// 押したまま、目印から離れたか。
    strayed: bool,
}

impl Autoscroll {
    pub fn new(anchor: Pos2) -> Self {
        Self {
            anchor,
            held: true,
            strayed: false,
        }
    }

    /// 押したまま動かした後、離して終えたか。クリックなら続ける。
    pub fn drag_ended(&mut self, pointer: Pointer) -> bool {
        if !self.held {
            return false;
        }
        self.strayed |= pointer.at.is_some_and(|at| at.distance(self.anchor) > REST);
        self.held = pointer.held;
        !self.held && self.strayed
    }

    /// 1秒あたりに動く量を返す。終わりなら`None`。
    pub fn step(&mut self, pointer: Pointer) -> Option<Vec2> {
        if self.drag_ended(pointer) {
            return None;
        }
        let away = pointer.at.map_or(Vec2::ZERO, |at| at - self.anchor);
        Some(Vec2::new(speed(away.x), speed(away.y)))
    }

    /// 目印を描く。`aside`なら、横にも動けることを示す。
    pub fn show(&self, painter: &egui::Painter, aside: bool) {
        let dark = Color32::from_gray(0x40);
        let back = Color32::from_white_alpha(0xE8);
        painter.circle(self.anchor, RADIUS, back, Stroke::new(1.0, dark));
        painter.circle_filled(self.anchor, 2.0, dark);
        let ways = [Vec2::UP, Vec2::DOWN, Vec2::LEFT, Vec2::RIGHT];
        for way in &ways[..if aside { 4 } else { 2 }] {
            let base = self.anchor + *way * 6.0;
            let side = way.rot90() * 3.5;
            let points = vec![base + side, base + *way * 4.5, base - side];
            painter.add(Shape::convex_polygon(points, dark, Stroke::NONE));
        }
    }
}

/// 目印から`away`だけ離れたときの、1秒あたりに動く量。
fn speed(away: f32) -> f32 {
    if away.abs() <= REST {
        return 0.0;
    }
    0.008 * away.abs().powf(2.2) * away.signum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32, held: bool) -> Pointer {
        let at = Some(Pos2::new(x, y));
        Pointer { at, held }
    }

    #[test]
    fn 離すほど速く動き近くでは止まる() {
        let mut own = Autoscroll::new(Pos2::new(100.0, 100.0));
        let mut go = |x, y| own.step(at(x, y, false)).unwrap();
        assert_eq!(go(110.0, 90.0), Vec2::ZERO);
        let (near, far) = (go(100.0, 200.0), go(100.0, 300.0));
        assert!(near.x == 0.0 && (150.0..250.0).contains(&near.y));
        assert!(far.y > near.y * 4.0);
        assert_eq!(go(100.0, 0.0), -near);
        assert!(go(0.0, 100.0).x < 0.0);
        let outside = Pointer {
            at: None,
            held: false,
        };
        assert_eq!(own.step(outside), Some(Vec2::ZERO));
    }

    #[test]
    fn 押したまま動かしたら離すと終わりクリックなら続く() {
        let start = Pos2::new(100.0, 100.0);
        let mut click = Autoscroll::new(start);
        assert!(click.step(at(103.0, 100.0, true)).is_some());
        assert!(click.step(at(103.0, 100.0, false)).is_some());
        assert!(click.step(at(100.0, 300.0, false)).is_some());
        let mut drag = Autoscroll::new(start);
        assert!(drag.step(at(100.0, 300.0, true)).is_some());
        assert!(drag.step(at(100.0, 100.0, false)).is_none());
    }
}
