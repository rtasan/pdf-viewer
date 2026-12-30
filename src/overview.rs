//! 乗せると広がるスクロールバー。ページの縮小版を縦に並べ、今見えている範囲を枠で示す。
//!
//! 枠の動きは、VS Codeのミニマップに合わせる。枠が列の上端から下端まで動くと、文書の先頭から
//! 末尾まで動く。長い文書では、枠の中身と本文が合うように、列が枠と逆向きにずれる。

use std::ops::{Range, RangeInclusive};

use eframe::egui::{Pos2, Rect, Vec2};

use crate::search::SCROLL_BAR;

/// 広がったときの、はじめの幅。
pub const WIDTH: f32 = 100.0;
/// 左端のドラッグで変えられる幅。これより広げると、縮小版の画像がぼやける。
const WIDTHS: RangeInclusive<f32> = 60.0..=200.0;
/// 左端を掴める幅の半分。
const EDGE: f32 = 4.0;
/// 区画の幅のうち、列に使ってよい割合。
const PART: f32 = 0.4;
/// これより狭い列は、見ても分からないので出さない。
const LEAST_WIDTH: f32 = 40.0;
/// 縮小版と列の端の間。
const PADDING: f32 = 6.0;
/// 縮小版の、本文に対する一番大きい割合。
const MOST_ZOOM: f32 = 0.35;
/// 掴める大きさを残すための、枠の一番低い高さ。
const LEAST_FRAME: f32 = 16.0;
/// 乗せてから広がるまでと、外れてから戻るまでの秒数。
const OPEN_AFTER: f64 = 0.15;
const CLOSE_AFTER: f64 = 0.3;
/// 掴んだまま横にこれだけ外れると、掴む前の位置に戻る。
const STRAY: f32 = 140.0;

/// 列の形と、本文の位置との対応。長さはすべてポイント。
#[derive(Clone, Copy, Debug)]
pub struct Track {
    /// 広がったときの列。
    pub rect: Rect,
    /// 縮小版の、本文に対する割合。
    pub zoom: f32,
    /// 一番下まで動かしたときの、本文の位置。
    limit: f32,
    /// 枠の高さと、枠が動ける長さ。
    frame: f32,
    travel: f32,
    /// この区画での、一番広い幅。
    most: f32,
}

impl Track {
    /// `pane`に、大きさ`content`の文書を、幅`width`で出すときの列。動かせないか、狭すぎれば`None`。
    pub fn new(pane: Rect, content: Vec2, width: f32) -> Option<Self> {
        let most = WIDTHS.end().min(pane.width() * PART);
        let width = width.max(*WIDTHS.start()).min(most);
        let limit = content.y - pane.height();
        if width < LEAST_WIDTH || limit < 1.0 {
            return None;
        }
        let zoom = ((width - PADDING * 2.0) / content.x).min(MOST_ZOOM);
        let shown = pane.height().min(content.y * zoom);
        let frame = (pane.height() * zoom).max(LEAST_FRAME).min(shown);
        Some(Self {
            rect: Rect::from_min_max(Pos2::new(pane.max.x - width, pane.min.y), pane.max),
            zoom,
            limit,
            frame,
            travel: shown - frame,
            most,
        })
    }

    /// 幅を変えるときに掴む、左端の範囲。
    pub fn edge(&self) -> Rect {
        let left = self.rect.min.x;
        Rect::from_x_y_ranges(left - EDGE..=left + EDGE, self.rect.y_range())
    }

    /// 広がり具合`open`（0から1）のときの、列の見える所。
    pub fn opened(&self, open: f32) -> Rect {
        let width = SCROLL_BAR + (self.rect.width() - SCROLL_BAR) * open;
        self.rect.with_min_x(self.rect.max.x - width)
    }

    /// 本文の位置が`offset`のときの枠。
    pub fn frame(&self, offset: f32) -> Rect {
        let top = self.rect.min.y + self.top(offset);
        Rect::from_x_y_ranges(self.rect.x_range(), top..=top + self.frame)
    }

    fn top(&self, offset: f32) -> f32 {
        offset / self.limit * self.travel
    }

    /// 本文の縦の位置`y`が、列のどこに出るか。
    pub fn place(&self, y: f32, offset: f32) -> f32 {
        self.rect.min.y + self.top(offset) + (y - offset) * self.zoom
    }

    /// 列の縦の位置`y`に出ている、本文の位置。`place`の逆。
    pub fn under(&self, y: f32, offset: f32) -> f32 {
        offset + (y - self.rect.min.y - self.top(offset)) / self.zoom
    }

    /// 列に出ている、本文の範囲。
    pub fn seen(&self, offset: f32) -> Range<f32> {
        let end = self.under(self.rect.max.y, offset);
        self.under(self.rect.min.y, offset).max(0.0)..end.max(0.0)
    }

    /// `offset`から、枠を`delta`だけ動かしたときの本文の位置。
    fn moved(&self, offset: f32, delta: f32) -> f32 {
        let delta = delta / self.travel.max(1.0) * self.limit;
        (offset + delta).clamp(0.0, self.limit)
    }

    /// 細いままのバーの、つまみの範囲。
    fn thumb(&self, offset: f32) -> Range<f32> {
        let height = self.rect.height();
        let part = height / (self.limit + height);
        let top = self.rect.min.y + offset * part;
        top..top + (height * part).max(LEAST_FRAME)
    }
}

/// 1フレームのポインターの様子。
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub at: Option<Pos2>,
    /// バーか列に触れているか。
    pub touching: bool,
    /// このフレームで、バーか列を左ボタンで押したか。
    pub pressed: bool,
    /// このフレームで、列の左端を左ボタンで押したか。
    pub edge: bool,
    /// 左ボタンを押しているか。
    pub held: bool,
}

/// 本文の動かし方。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    /// 枠に付いて動く。
    Follow(f32),
    /// 離れた所へ移る。
    Jump(f32),
    /// 縮小版の押された所を見せる。
    Show(f32),
    /// 本文は動かさず、列をこの幅にする。
    Widen(f32),
}

/// 掴んだときの、ポインターの高さと本文の位置。
#[derive(Clone, Copy, Debug)]
struct Grab {
    y: f32,
    offset: f32,
}

/// 左端を掴んだときの、ポインターの横の位置と列の幅。
#[derive(Clone, Copy, Debug)]
struct Pull {
    x: f32,
    width: f32,
}

#[derive(Default)]
pub struct Overview {
    wide: bool,
    /// 開くか閉じるかを、待ち始めた時刻（秒）。
    waiting: Option<f64>,
    grab: Option<Grab>,
    pull: Option<Pull>,
}

impl Overview {
    /// 広がっているか、広がる途中か。
    pub fn is_wide(&self) -> bool {
        self.wide
    }

    pub fn is_grabbed(&self) -> bool {
        self.grab.is_some()
    }

    /// 左端を掴んで、幅を変えているか。
    pub fn is_pulled(&self) -> bool {
        self.pull.is_some()
    }

    /// 開くか閉じるまでの、残りの秒数。
    pub fn wait(&self, now: f64) -> Option<f64> {
        let after = if self.wide { CLOSE_AFTER } else { OPEN_AFTER };
        self.waiting.map(|since| (since + after - now).max(0.0))
    }

    /// ポインターの動きを受け取り、本文を動かすなら、その動かし方を返す。
    pub fn step(&mut self, now: f64, track: &Track, offset: f32, pointer: Pointer) -> Option<Move> {
        if let Some(at) = pointer.at.filter(|_| pointer.edge) {
            self.waiting = None;
            self.pull = Some(Pull {
                x: at.x,
                width: track.rect.width(),
            });
            return None;
        }
        if let Some(pull) = self.pull {
            if pointer.held {
                let width = (pull.width + pull.x - pointer.at?.x).round();
                let width = width.max(*WIDTHS.start()).min(track.most);
                return (width != track.rect.width()).then_some(Move::Widen(width));
            }
            self.pull = None;
        }
        if let Some(at) = pointer.at.filter(|_| pointer.pressed) {
            return self.press(track, offset, at.y);
        }
        if let Some(grab) = self.grab {
            if pointer.held {
                let at = pointer.at?;
                let range = track.rect.x_range().expand(STRAY);
                let delta = if range.contains(at.x) {
                    at.y - grab.y
                } else {
                    0.0
                };
                return Some(Move::Follow(track.moved(grab.offset, delta)));
            }
            self.grab = None;
        }
        // 文字を選びながら通っただけのときは、広げない。
        let toggles = pointer.touching != self.wide && (self.wide || !pointer.held);
        if !toggles {
            self.waiting = None;
            return None;
        }
        self.waiting.get_or_insert(now);
        if self.wait(now) == Some(0.0) {
            self.wide = !self.wide;
            self.waiting = None;
        }
        None
    }

    fn press(&mut self, track: &Track, offset: f32, y: f32) -> Option<Move> {
        // 待たずに押したら、すぐに広げて、そのまま動かせるようにする。
        let wide = std::mem::replace(&mut self.wide, true);
        self.waiting = None;
        let frame = track.frame(offset);
        if frame.y_range().contains(y) || !wide && track.thumb(offset).contains(&y) {
            self.grab = Some(Grab { y, offset });
            return None;
        }
        if wide {
            return Some(Move::Show(track.under(y, offset)));
        }
        let offset = track.moved(offset, y - frame.center().y);
        self.grab = Some(Grab { y, offset });
        Some(Move::Jump(offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 800×600の区画に、幅が880で高さが`height`の文書を出したときの列。
    fn track(height: f32) -> Track {
        let pane = Rect::from_min_size(Pos2::new(50.0, 40.0), Vec2::new(800.0, 600.0));
        Track::new(pane, Vec2::new(880.0, height), WIDTH).unwrap()
    }

    fn at(x: f32, y: f32) -> Pointer {
        Pointer {
            at: Some(Pos2::new(x, y)),
            touching: true,
            ..Pointer::default()
        }
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.05, "{a} {b}");
    }

    #[test]
    fn 枠が列の端から端まで動くと文書の端から端まで動く() {
        let long = track(40_600.0);
        near(long.zoom, 0.1);
        assert_eq!(long.frame(0.0).y_range().min, 40.0);
        near(long.frame(40_000.0).max.y, 640.0);
        near(long.frame(0.0).height(), 60.0);
        near(long.moved(0.0, 540.0), 40_000.0);
        assert_eq!(long.moved(0.0, -10.0), 0.0);
        // 列に収まる長さなら、列は動かず、枠は縮小版の下端で止まる。
        let short = track(3000.0);
        near(short.frame(2400.0).max.y, 340.0);
        near(short.place(0.0, 2400.0), 40.0);
    }

    #[test]
    fn 枠の中身と本文の見えている範囲が合う() {
        for height in [3000.0, 40_600.0] {
            let track = track(height);
            for offset in [0.0, 1000.0, height - 600.0] {
                let frame = track.frame(offset);
                near(track.place(offset, offset), frame.min.y);
                near(track.place(offset + 600.0, offset), frame.max.y);
                near(track.under(track.place(700.0, offset), offset), 700.0);
            }
        }
        near(track(40_600.0).seen(40_000.0).end, 40_600.0);
    }

    #[test]
    fn 動かせない文書と狭い区画には出さない() {
        let pane = |width| Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0));
        assert!(Track::new(pane(800.0), Vec2::new(880.0, 600.0), WIDTH).is_none());
        assert!(Track::new(pane(90.0), Vec2::new(90.0, 5000.0), WIDTH).is_none());
        let width = |pane, width| {
            let track = Track::new(pane, Vec2::new(880.0, 5000.0), width);
            track.unwrap().rect.width()
        };
        assert_eq!(width(pane(150.0), WIDTH), 60.0);
        // 記録がおかしくても、決めた幅に収める。
        assert_eq!(width(pane(800.0), 9999.0), 200.0);
        assert_eq!(width(pane(800.0), -5.0), 60.0);
    }

    #[test]
    fn 少し乗せると広がり離れると戻る() {
        let track = track(40_600.0);
        let mut own = Overview::default();
        let away = Pointer::default();
        let mut step = |now, pointer| {
            own.step(now, &track, 0.0, pointer);
            own.is_wide()
        };
        // 通り過ぎただけと、文字を選びながら通ったときは広がらない。
        assert!(!step(0.0, at(845.0, 300.0)));
        assert!(!step(0.1, away));
        assert!(!step(0.2, at(845.0, 300.0)));
        assert!(!step(0.3, at(845.0, 300.0)));
        assert!(step(0.36, at(845.0, 300.0)));
        assert!(step(0.5, away));
        assert!(step(0.7, at(800.0, 300.0)));
        assert!(step(0.8, away));
        assert!(!step(1.11, away));
        let held = Pointer {
            held: true,
            ..at(845.0, 300.0)
        };
        assert!(!step(2.0, held));
        assert!(!step(3.0, held));
    }

    #[test]
    fn 掴んだ所から動かした分だけ動き横に外れると戻る() {
        let track = track(40_600.0);
        let mut own = Overview {
            wide: true,
            ..Overview::default()
        };
        let offset = 20_000.0;
        let grip = track.frame(offset).min.y + 5.0;
        let press = Pointer {
            pressed: true,
            held: true,
            ..at(800.0, grip)
        };
        let hold = |x, y| Pointer {
            held: true,
            touching: false,
            ..at(x, y)
        };
        assert_eq!(own.step(0.0, &track, offset, press), None);
        let mut go = |x, y| match own.step(1.0, &track, 0.0, hold(x, y)) {
            Some(Move::Follow(to)) => to,
            other => panic!("{other:?}"),
        };
        near(go(800.0, grip), offset);
        near(go(700.0, grip + 54.0), offset + 4000.0);
        near(go(600.0, grip + 54.0), offset);
        near(go(800.0, 5000.0), 40_000.0);
        // 掴んでいる間は、外れても閉じない。
        assert!(own.is_wide() && own.is_grabbed());
        own.step(2.0, &track, offset, Pointer::default());
        assert!(!own.is_grabbed());
    }

    #[test]
    fn 左端を掴むと動かした分だけ幅が変わる() {
        let track = track(40_600.0);
        let mut own = Overview {
            wide: true,
            ..Overview::default()
        };
        // 端から少しずれた所を掴んでも、幅は飛ばない。
        let press = Pointer {
            edge: true,
            held: true,
            ..at(752.0, 300.0)
        };
        let hold = |x| Pointer {
            held: true,
            touching: false,
            ..at(x, 500.0)
        };
        assert_eq!(own.step(0.0, &track, 0.0, press), None);
        assert_eq!(own.step(0.1, &track, 0.0, hold(752.0)), None);
        for (x, width) in [(702.0, 150.0), (100.0, 200.0), (845.0, 60.0)] {
            let to = own.step(1.0, &track, 0.0, hold(x));
            assert_eq!(to, Some(Move::Widen(width)));
        }
        // 掴んでいる間は、外れても閉じない。
        assert!(own.is_wide() && own.is_pulled());
        own.step(2.0, &track, 0.0, Pointer::default());
        assert!(!own.is_pulled());
    }

    #[test]
    fn 枠の外を押すとその場所へ移る() {
        let track = track(40_600.0);
        let press = |y| Pointer {
            pressed: true,
            held: true,
            ..at(845.0, y)
        };
        let mut wide = Overview {
            wide: true,
            ..Overview::default()
        };
        let Some(Move::Show(y)) = wide.step(0.0, &track, 0.0, press(240.0)) else {
            panic!()
        };
        near(y, 2000.0);
        assert!(!wide.is_grabbed());
        // 細いまま押したら、枠の真ん中がそこに来て、そのまま動かせる。
        let mut thin = Overview::default();
        let Some(Move::Jump(to)) = thin.step(0.0, &track, 0.0, press(340.0)) else {
            panic!()
        };
        near(track.frame(to).center().y, 340.0);
        assert!(thin.is_wide() && thin.is_grabbed());
    }
}
