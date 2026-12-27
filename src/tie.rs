//! 本文のリンクと、参照用区画に出した参照先をつなぐ線。

use eframe::egui::{Color32, Painter, Pos2, Rect, Stroke, StrokeKind};

const COLOR: Color32 = Color32::from_rgb(0xE8, 0x71, 0x0A);
/// 線の濃さ。片方が画面の外にあるときは薄くする。
const STRENGTH: f32 = 0.8;
const FAINT: f32 = 0.35;
const WIDTH: f32 = 1.5;
/// 区画の境目から、曲がり始める所と曲がり終わる所までの長さ（ポイント）。
const BEND: f32 = 40.0;
/// 文字が区画の端まであるときの、曲がる長さ。
const LEAST_BEND: f32 = 4.0;
/// 段の境目で、隣の段の行の間に移るまでの長さ。
const GUTTER: f32 = 10.0;
/// 区画の端との間。
const EDGE: f32 = 2.0;
/// 行の間を通るために、枠から離れてよい高さ。
const APART: f32 = 12.0;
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

/// 線が文字に重ならないように、端の近くで通る所（画面の座標）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Way {
    /// 進む高さ。
    pub y: f32,
    /// 隣の段を通るなら、その段の端と、そこでの高さ。
    pub lane: Option<Pos2>,
    /// ページの文字の、もう一方の区画に近い方の端。曲がる所を、これより外側に収める。
    pub side: Option<f32>,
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
/// `out`と`into`は、リンクから出る所と、参照先に着く所の高さ。なければ、リンクの下端と参照先の
/// 真ん中にする。両方が画面の外にあるときや、区画が左右に並んでいないときは`None`。
fn route(link: End, out: Option<Way>, target: End, into: Option<Way>) -> Option<Vec<Pos2>> {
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
    let near = |mark: Rect, y: f32| y.clamp(mark.min.y - APART, mark.max.y + APART);
    let edge = link.mark.max.y;
    let start = Pos2::new(
        sides(link.mark).1.clamp(link_pane.0, link_pane.1),
        within(out.map_or(edge, |out| near(link.mark, out.y)), link.pane),
    );
    // 一部だけ見えている参照先には、見えている所につなぐ。
    let y = into.map_or(target.mark.center().y, |into| near(target.mark, into.y));
    let end = Pos2::new(
        sides(target.mark).0.clamp(target_pane.0, target_pane.1),
        within(y, target.pane),
    );

    // 行の間が枠から離れていれば、枠の端まで縦につなぐ。
    let mut points = vec![
        Pos2::new(start.x, within(start.y.min(edge), link.pane)),
        start,
    ];
    // 曲がる所は縦に長く通るので、文字のない余白に収める。
    let room = |space: Option<f32>| {
        let space = space.filter(|_| mirror > 0.0);
        space.map_or(BEND, |space| (space - EDGE).clamp(LEAST_BEND, BEND))
    };
    let before = room(out.and_then(|out| Some(link_pane.1 - out.side?)));
    let after = room(into.and_then(|into| Some(into.side? - target_pane.0)));
    let mut from = Pos2::new(start.x.max(link_pane.1 - before), start.y);
    // 右へ進むときは、段の境目で隣の段の行の間に移る。
    let lane = |way: Option<Way>, pane: Rect| {
        let lane = way.filter(|_| mirror > 0.0)?.lane?;
        (within(lane.y, pane) == lane.y).then_some(lane)
    };
    let left = lane(out, link.pane).filter(|lane| {
        let shown = within(edge, link.pane) == edge;
        shown && start.x < lane.x - GUTTER && lane.x < from.x
    });
    if let Some(lane) = left {
        points.extend(bend(Pos2::new(lane.x - GUTTER, start.y), lane));
        from.y = lane.y;
    }
    let right = lane(into, target.pane).filter(|lane| {
        target.is_visible() && target_pane.0 + GUTTER < lane.x && lane.x + GUTTER < end.x
    });
    if let Some(lane) = right {
        let to = Pos2::new(lane.x.min(target_pane.0 + after), lane.y);
        points.extend(bend(from, to));
        points.extend(bend(lane, Pos2::new(lane.x + GUTTER, end.y)));
    } else {
        let to = Pos2::new(end.x.min(target_pane.0 + after), end.y);
        points.extend(bend(from, to));
    }
    points.push(end);
    let mark = target.mark;
    points.push(Pos2::new(
        end.x,
        within(end.y.clamp(mark.min.y, mark.max.y), target.pane),
    ));
    points.dedup_by(|a, b| (*a - *b).length() < 0.01);
    points.iter_mut().for_each(|point| point.x *= mirror);
    Some(points)
}

/// 区画の中に収めた高さ。
fn within(y: f32, pane: Rect) -> f32 {
    let bottom = (pane.max.y - EDGE).max(pane.min.y);
    y.clamp((pane.min.y + EDGE).min(bottom), bottom)
}

/// 線と、両端を囲む枠を描く。両端の道は`route`と同じ。`framed`が偽なら、参照先は囲まない。
pub fn show(
    painter: &Painter,
    (link, out): (End, Option<Way>),
    (target, into): (End, Option<Way>),
    framed: bool,
) {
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
    if let Some(points) = route(link, out, target, into) {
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

    fn at(y: f32) -> Way {
        Way {
            y,
            lane: None,
            side: None,
        }
    }

    /// 参照先の真ん中に着ける。
    fn meet(link: End, target: End) -> Option<Vec<Pos2>> {
        route(link, None, target, None)
    }

    #[test]
    fn 段の境目で隣の段の行の間に移る() {
        let link = rect(100.0, 300.0, 10.0, 12.0);
        let (a, b) = ends(link, rect(800.0, 500.0, 300.0, 200.0));
        let into = Some(at(600.0));
        let out = Some(Way {
            y: 312.0,
            lane: Some(Pos2::new(400.0, 318.0)),
            side: None,
        });
        let points = route(a, out, b, into).unwrap();
        assert!(points.windows(2).all(|pair| pair[0].x < pair[1].x));
        for point in &points {
            assert!(point.x > 390.0 || point.y == 312.0, "{point}");
            let across = (400.0..660.0).contains(&point.x);
            assert!(!across || point.y == 318.0, "{point}");
        }
        // リンクが画面の外に出たら、区画の端をまっすぐ進む。
        let (a, b) = ends(link.translate(Vec2::new(0.0, -400.0)), b.mark);
        let points = route(a, out, b, into).unwrap();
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
        let end = |y| *route(a, None, b, Some(at(y))).unwrap().last().unwrap();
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

    #[test]
    fn 参照先の左にも段があれば段の境目で行の間に移る() {
        let (a, b) = ends(
            rect(100.0, 300.0, 10.0, 12.0),
            rect(1100.0, 500.0, 10.0, 12.0),
        );
        let into = Way {
            y: 515.0,
            lane: Some(Pos2::new(900.0, 508.0)),
            side: None,
        };
        let points = route(a, Some(at(314.0)), b, Some(into)).unwrap();
        // 枠から行の間まで縦に下りて、着く所でも縦に上がる。
        assert_eq!(
            points[..2],
            [Pos2::new(110.0, 312.0), Pos2::new(110.0, 314.0)]
        );
        let last = [Pos2::new(1100.0, 515.0), Pos2::new(1100.0, 512.0)];
        assert_eq!(points[points.len() - 2..], last);
        for point in &points[1..points.len() - 1] {
            assert!(point.x > 659.0 || point.y == 314.0, "{point}");
            assert!(
                !(743.0..=900.0).contains(&point.x) || point.y == 508.0,
                "{point}"
            );
            assert!(point.x < 910.0 || point.y == 515.0, "{point}");
        }
    }

    #[test]
    fn 曲がる所を文字のない余白に収める() {
        let (a, b) = ends(
            rect(100.0, 300.0, 10.0, 12.0),
            rect(800.0, 600.0, 300.0, 100.0),
        );
        // 左は余白が20、右は文字が区画の外まで続いている。
        for (left, right, from, to) in [(680.0, 650.0, 682.0, 706.0), (400.0, 760.0, 660.0, 742.0)]
        {
            let way = |y, side| {
                Some(Way {
                    side: Some(side),
                    ..at(y)
                })
            };
            let points = route(a, way(312.0, left), b, way(650.0, right)).unwrap();
            for point in &points {
                assert!(point.x > from - 0.1 || point.y == 312.0, "{point}");
                assert!(point.x < to + 0.1 || point.y == 650.0, "{point}");
            }
        }
    }
}
