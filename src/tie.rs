//! 本文のリンクと、参照用区画に出した参照先をつなぐ線。

use eframe::egui::{Color32, Painter, Pos2, Rect, Stroke, StrokeKind};

const COLOR: Color32 = Color32::from_rgb(0xE8, 0x71, 0x0A);
/// 線の濃さ。片方が画面の外にあるときは薄くする。
const STRENGTH: f32 = 0.8;
const FAINT: f32 = 0.35;
const WIDTH: f32 = 1.5;
/// 区画の境目から、曲がり始める所と曲がり終わる所までの長さ（ポイント）。
const BEND: f32 = 40.0;
/// 段の境目で、隣の段の行の間に移るまでの長さ。
const GUTTER: f32 = 10.0;
/// 区画の端との間。
const EDGE: f32 = 2.0;
/// 枠と、囲む文字や図との間。
const AROUND_LINK: f32 = 1.0;
const AROUND_TARGET: f32 = 3.0;

/// 線の片方の端（画面の座標）。
#[derive(Clone, Copy)]
pub struct End {
    pub pane: Rect,
    /// つなぐリンクか、参照先。スクロールして、区画の外にあることもある。
    pub mark: Rect,
}

/// 両端で水平になる3次曲線。
fn bend(from: Pos2, to: Pos2) -> impl Iterator<Item = Pos2> {
    const STEPS: usize = 24;
    (0..=STEPS).map(move |step| {
        let t = step as f32 / STEPS as f32;
        let middle = (from.x + to.x) / 2.0;
        let mix = |a: f32, b: f32, c: f32, d: f32| {
            let u = 1.0 - t;
            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
        };
        Pos2::new(
            mix(from.x, middle, middle, to.x),
            mix(from.y, from.y, to.y, to.y),
        )
    })
}

impl End {
    fn is_visible(self) -> bool {
        self.pane.intersects(self.mark)
    }
}

/// リンクの下から行の間を進み、区画の境目で曲がって、参照先の横に着く道。
///
/// `lane`は、リンクの右に隣の段があるときの、その段の左端と行の間の高さ。`at`は参照先に着く高さ。
/// 両方が画面の外にあるときや、区画が左右に並んでいないときは`None`。
fn route(link: End, lane: Option<Pos2>, target: End, at: f32) -> Option<Vec<Pos2>> {
    if !link.is_visible() && !target.is_visible() {
        return None;
    }
    // 右へ進むときの向きに直して計算する。
    let mirror = if target.pane.min.x >= link.pane.max.x - 1.0 {
        1.0
    } else if target.pane.max.x <= link.pane.min.x + 1.0 {
        -1.0
    } else {
        return None;
    };
    // `forward`は進む向きの端、`backward`は反対の端。
    let sides = |rect: Rect| {
        let (a, b) = (rect.min.x * mirror, rect.max.x * mirror);
        (a.min(b), a.max(b))
    };
    let (link_pane, target_pane) = (sides(link.pane), sides(target.pane));
    let start = Pos2::new(
        sides(link.mark).1.clamp(link_pane.0, link_pane.1),
        within(link.mark.max.y, link.pane),
    );
    // 一部だけ見えている参照先には、見えている所につなぐ。
    let (top, bottom) = (target.mark.min.y, target.mark.max.y);
    let shown = (within(top, target.pane), within(bottom, target.pane));
    let end = Pos2::new(
        sides(target.mark).0.clamp(target_pane.0, target_pane.1),
        at.clamp(shown.0, shown.1),
    );

    let mut points = vec![start];
    let mut from = Pos2::new(start.x.max(link_pane.1 - BEND), start.y);
    // 右へ進むときは、段の境目で隣の段の行の間に移る。
    let lane = lane.filter(|lane| {
        let shown = start.y == link.mark.max.y && within(lane.y, link.pane) == lane.y;
        mirror > 0.0 && shown && start.x < lane.x - GUTTER && lane.x < from.x
    });
    if let Some(lane) = lane {
        points.extend(bend(Pos2::new(lane.x - GUTTER, start.y), lane));
        from.y = lane.y;
    }
    let to = Pos2::new(end.x.min(target_pane.0 + BEND), end.y);
    points.extend(bend(from, to));
    points.push(end);
    points.dedup_by(|a, b| (*a - *b).length() < 0.01);
    points.iter_mut().for_each(|point| point.x *= mirror);
    Some(points)
}

/// 区画の中に収めた高さ。
fn within(y: f32, pane: Rect) -> f32 {
    let bottom = (pane.max.y - EDGE).max(pane.min.y);
    y.clamp((pane.min.y + EDGE).min(bottom), bottom)
}

/// 線と、両端を囲む枠を描く。`lane`と`at`は`route`と同じ。`framed`が偽なら、参照先は囲まない。
pub fn show(painter: &Painter, link: End, lane: Option<Pos2>, target: End, at: f32, framed: bool) {
    let outside = |end: End, around: f32| End {
        mark: end.mark.expand(around),
        ..end
    };
    let link = outside(link, AROUND_LINK);
    let target = outside(target, if framed { AROUND_TARGET } else { 0.0 });
    let whole = link.is_visible() && target.is_visible();
    let color = COLOR.gamma_multiply(if whole { STRENGTH } else { FAINT });
    let stroke = Stroke::new(WIDTH, color);
    for (end, framed) in [(link, true), (target, framed)] {
        if framed {
            let painter = painter.with_clip_rect(end.pane);
            painter.rect_stroke(end.mark, 2.0, stroke, StrokeKind::Middle);
        }
    }
    if let Some(points) = route(link, lane, target, at) {
        painter.line(points, stroke);
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Vec2;

    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, height))
    }

    /// 左右に並んだ区画。
    fn panes() -> [Rect; 2] {
        [
            rect(0.0, 30.0, 700.0, 800.0),
            rect(702.0, 30.0, 700.0, 800.0),
        ]
    }

    fn ends(link: Rect, target: Rect) -> (End, End) {
        let [left, right] = panes();
        let link = End {
            pane: left,
            mark: link,
        };
        let target = End {
            pane: right,
            mark: target,
        };
        (link, target)
    }

    /// 参照先の真ん中に着ける。
    fn meet(link: End, target: End) -> Option<Vec<Pos2>> {
        route(link, None, target, target.mark.center().y)
    }

    #[test]
    fn 段の境目で隣の段の行の間に移る() {
        let link = rect(100.0, 300.0, 10.0, 12.0);
        let (a, b) = ends(link, rect(800.0, 500.0, 300.0, 200.0));
        let lane = Pos2::new(400.0, 318.0);
        let points = route(a, Some(lane), b, 600.0).unwrap();
        assert!(points.windows(2).all(|pair| pair[0].x < pair[1].x));
        for point in &points {
            assert!(point.x > 390.0 || point.y == 312.0, "{point}");
            let across = (400.0..660.0).contains(&point.x);
            assert!(!across || point.y == 318.0, "{point}");
        }
        // リンクが画面の外に出たら、区画の端をまっすぐ進む。
        let (a, b) = ends(link.translate(Vec2::new(0.0, -400.0)), b.mark);
        let points = route(a, Some(lane), b, 600.0).unwrap();
        assert!(
            points
                .iter()
                .all(|point| point.x > 659.0 || point.y == 32.0)
        );
    }

    #[test]
    fn 決めた高さで参照先に着く() {
        let link = rect(100.0, 300.0, 10.0, 12.0);
        let (a, b) = ends(link, rect(800.0, 500.0, 300.0, 200.0));
        let end = |at| *route(a, None, b, at).unwrap().last().unwrap();
        assert_eq!(end(520.0), Pos2::new(800.0, 520.0));
        // 参照先から外れる高さなら、端に着ける。
        assert_eq!(end(490.0), Pos2::new(800.0, 500.0));
    }

    #[test]
    fn 行の下を進み境目で曲がって参照先に着く() {
        let (link, target) = ends(
            rect(100.0, 300.0, 10.0, 12.0),
            rect(800.0, 500.0, 300.0, 200.0),
        );
        let points = meet(link, target).unwrap();
        assert_eq!(points[0], Pos2::new(110.0, 312.0));
        assert_eq!(points[points.len() - 1], Pos2::new(800.0, 600.0));
        // 戻らずに進み、曲がるのは境目の近くだけ。
        assert!(points.windows(2).all(|pair| pair[0].x < pair[1].x));
        for point in &points {
            assert!(point.x > 659.0 || point.y == 312.0, "{point}");
            assert!(point.x < 743.0 || point.y == 600.0, "{point}");
        }
    }

    #[test]
    fn 画面の外に出た方は区画の端で止まる() {
        let link = rect(100.0, 300.0, 10.0, 12.0);
        // 参照先が下に出た。
        let (a, b) = ends(link, rect(800.0, 900.0, 300.0, 200.0));
        let points = meet(a, b).unwrap();
        assert_eq!(points[points.len() - 1], Pos2::new(800.0, 828.0));
        // 一部が見えていれば、見えている所につなぐ。
        let (a, b) = ends(link, rect(800.0, 760.0, 300.0, 200.0));
        let points = meet(a, b).unwrap();
        assert_eq!(points[points.len() - 1], Pos2::new(800.0, 828.0));
        let (a, b) = ends(link, rect(800.0, 700.0, 300.0, 200.0));
        let points = meet(a, b).unwrap();
        assert_eq!(points[points.len() - 1], Pos2::new(800.0, 800.0));
        // リンクが上に出た。
        let (a, b) = ends(
            rect(100.0, -50.0, 10.0, 12.0),
            rect(800.0, 500.0, 300.0, 200.0),
        );
        assert_eq!(meet(a, b).unwrap()[0], Pos2::new(110.0, 32.0));
        // 両方が外なら出さない。
        let (a, b) = ends(
            rect(100.0, -50.0, 10.0, 12.0),
            rect(800.0, 900.0, 300.0, 200.0),
        );
        assert_eq!(meet(a, b), None);
    }

    #[test]
    fn 参照先が左の区画なら左へ進み上下なら線を出さない() {
        let [left, right] = panes();
        let link = End {
            pane: right,
            mark: rect(900.0, 300.0, 10.0, 12.0),
        };
        let target = End {
            pane: left,
            mark: rect(100.0, 500.0, 300.0, 200.0),
        };
        let points = meet(link, target).unwrap();
        assert_eq!(points[0], Pos2::new(900.0, 312.0));
        assert_eq!(points[points.len() - 1], Pos2::new(400.0, 600.0));
        assert!(points.windows(2).all(|pair| pair[0].x > pair[1].x));

        let below = End {
            pane: rect(702.0, 832.0, 700.0, 300.0),
            mark: rect(800.0, 900.0, 300.0, 100.0),
        };
        assert_eq!(meet(link, below), None);
    }
}
