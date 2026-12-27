//! ホイールとタッチパッドの動きを、ブラウザと同じ感触でスクロールに変える。
//!
//! winitはWindowsの信号をどれも「ホイールの目盛り」として渡し、eguiはそれを約0.1秒かけてならす。
//! タッチパッドでは指から遅れ、離した後もゆっくり動き続けてしまう。そこで、eguiに渡す前に分ける。
//!
//! - 1目盛りに満たない細かい動き（タッチパッド）は、そのまますぐ動かす。
//! - 1目盛りずつの動き（マウス）は、Chromiumと同じ曲線で動かす。
//!   <https://github.com/chromium/chromium/blob/main/cc/animation/scroll_offset_animation_curve.cc>

use eframe::egui::{
    self, Event, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase, Vec2,
};

use crate::slides::Rolled;

/// 細かい動きの後、この秒数は、ちょうど1目盛りの動きもタッチパッドのものとみなす。
const FINE_SECONDS: f64 = 0.5;
/// 動き始めのフレームから動くように、アニメーションを始まっていたことにする秒数。
const HEAD_START: f64 = 1.0 / 60.0;

/// 目標まで動くアニメーション。
struct Glide {
    start: f64,
    seconds: f64,
    total: Vec2,
    /// もう動いた分。
    moved: Vec2,
    /// 始まりの傾き。動いている途中で目標が延びたとき、速さを保つ。
    slope: f32,
}

impl Glide {
    /// 目標まで残り`total`を、最初の速さ`speed`（1秒あたり）で始める。
    fn new(start: f64, total: Vec2, speed: f32) -> Self {
        let length = longest(total);
        // 100なら0.2秒、480以上なら0.1秒。
        let mut seconds = (14.0 - f64::from(length.abs()) / 60.0).clamp(6.0, 12.0) / 60.0;
        // 速いまま短い距離を動くときは、行き過ぎないように早く終える。
        let bound = f64::from(length / speed * 2.5);
        if bound > 0.0 {
            seconds = seconds.min(bound);
        }
        Self {
            start,
            seconds,
            total,
            moved: Vec2::ZERO,
            slope: speed * seconds as f32 / length,
        }
    }

    /// 時刻`now`までに進む割合と、そのときの傾き。
    fn progress(&self, now: f64) -> (f32, f32) {
        let x = ((now - self.start) / self.seconds) as f32;
        if x >= 1.0 {
            return (1.0, 0.0);
        }
        let (x1, y1, x2) = (0.42, 0.42 * self.slope, 0.58);
        let bezier = |a: f32, b: f32, t: f32| {
            let u = 1.0 - t;
            3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
        };
        let steep = |a: f32, b: f32, t: f32| {
            let u = 1.0 - t;
            3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
        };
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..20 {
            let middle = (low + high) / 2.0;
            if bezier(x1, x2, middle) < x {
                low = middle;
            } else {
                high = middle;
            }
        }
        (
            bezier(y1, 1.0, low),
            steep(y1, 1.0, low) / steep(x1, x2, low),
        )
    }

    fn speed(&self, now: f64) -> f32 {
        self.progress(now).1 * longest(self.total) / self.seconds as f32
    }

    /// 前に呼んでから動く量。
    fn step(&mut self, now: f64) -> Vec2 {
        let target = self.total * self.progress(now).0;
        target - std::mem::replace(&mut self.moved, target)
    }
}

/// 縦と横のうち、大きい方。
fn longest(delta: Vec2) -> f32 {
    if delta.x.abs() > delta.y.abs() {
        delta.x
    } else {
        delta.y
    }
}

/// 目標まで滑らかに動く途中の、残りの動き。
#[derive(Default)]
pub struct Motion(Option<Glide>);

impl Motion {
    /// まだ動いていない量。
    pub fn left(&self) -> Vec2 {
        let left = |glide: &Glide| glide.total - glide.moved;
        self.0.as_ref().map_or(Vec2::ZERO, left)
    }

    pub fn is_moving(&self) -> bool {
        self.0.is_some()
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    /// 目標を`more`だけ延ばす。動いている途中なら、速さを保つ。
    pub fn add(&mut self, now: f64, more: Vec2) {
        let total = self.left() + more;
        let (start, speed) = match &self.0 {
            Some(glide) => (now, glide.speed(now)),
            None => (now - HEAD_START, 0.0),
        };
        let moves = longest(total).abs() >= 0.01;
        self.0 = moves.then(|| Glide::new(start, total, speed));
    }

    /// 前に呼んでから、時刻`now`までに動く量。
    pub fn step(&mut self, now: f64) -> Vec2 {
        let delta = self.0.as_mut().map_or(Vec2::ZERO, |glide| glide.step(now));
        self.0.take_if(|glide| now >= glide.start + glide.seconds);
        delta
    }
}

/// このフレームの、滑らかにする前の動きを残す。
pub fn leave(ctx: &egui::Context, rolled: Rolled) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::NULL, rolled));
}

/// 残した動きを受け取る。2回目からは0になる。
pub fn take(ctx: &egui::Context) -> Rolled {
    let rolled = ctx.data_mut(|data| data.remove_temp(egui::Id::NULL));
    rolled.unwrap_or_default()
}

#[derive(Default)]
pub struct Wheel {
    motion: Motion,
    modifiers: Modifiers,
    fine_until: f64,
}

impl Wheel {
    /// 入力のうちホイールの分を、このフレームで動く量に置き換える。`step`は1目盛りで動く量。
    ///
    /// 1枚ずつ送る表示のために、置き換える前の動きも`ctx`に残す。
    /// まだ動き続けるなら`true`を返す。
    pub fn apply(&mut self, ctx: &egui::Context, input: &mut RawInput, step: f32) -> bool {
        let now = input.time.unwrap_or_default();
        let mut fine = Vec2::ZERO;
        let mut notches = Vec2::ZERO;
        let mut modifiers = self.modifiers;
        input.events.retain(|event| {
            let Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta,
                modifiers: pressed,
                ..
            } = event
            else {
                return true;
            };
            if (*delta - delta.round()).length() > 1e-3 {
                self.fine_until = now + FINE_SECONDS;
            }
            if now < self.fine_until {
                fine += *delta * step;
            } else {
                notches += *delta * step;
            }
            modifiers = *pressed;
            false
        });
        // `Ctrl`などを押し替えたら、残りの動きを別の操作に持ち越さない。指で動かし始めたときも止める。
        if modifiers != self.modifiers || fine != Vec2::ZERO {
            self.motion.stop();
        }
        self.modifiers = modifiers;
        // 何か押しながら回したときは、拡大など別の操作になる。
        let plain = modifiers == Modifiers::NONE;
        let rolled = Rolled {
            notches: if plain { notches.y / step } else { 0.0 },
            fine: if plain { fine.y / step } else { 0.0 },
        };
        leave(ctx, rolled);

        let mut delta = fine + self.motion.step(now);
        if notches != Vec2::ZERO {
            self.motion.add(now, notches);
            delta += self.motion.step(now);
        }

        if delta != Vec2::ZERO {
            // `Start`の後の`Move`は、eguiがならさずそのまま使う。
            for phase in [TouchPhase::Start, TouchPhase::Move] {
                input.events.push(Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta,
                    phase,
                    source: MouseWheelSource::Unknown,
                    modifiers,
                });
            }
        }
        self.motion.is_moving()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn line(delta: f32, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, delta),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers,
        }
    }

    /// 60 Hzで動かし、フレームごとに動いた量を返す。`events`は、フレーム番号と目盛りの数。
    fn run(events: &[(usize, f32)], frames: usize) -> Vec<f32> {
        let mut wheel = Wheel::default();
        (0..frames)
            .map(|frame| {
                let now = events.iter().filter(|(at, _)| *at == frame);
                let events = now.map(|(_, delta)| line(*delta, Modifiers::NONE));
                moved(&mut wheel, frame as f64 * FRAME, events.collect()).0
            })
            .collect()
    }

    fn moved(wheel: &mut Wheel, time: f64, events: Vec<Event>) -> (f32, Modifiers) {
        let mut input = RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        wheel.apply(&egui::Context::default(), &mut input, 100.0);
        match input.events.last() {
            Some(Event::MouseWheel {
                delta, modifiers, ..
            }) => (delta.y, *modifiers),
            _ => (0.0, Modifiers::NONE),
        }
    }

    #[test]
    fn 細かい動きはその場で全部動く() {
        // 途中でちょうど1目盛りになっても、タッチパッドの続きとみなす。
        let moved = run(&[(0, -0.1), (1, -0.25), (2, -1.0), (3, -0.1)], 6);
        for (moved, expected) in moved.iter().zip([-10.0, -25.0, -100.0, -10.0, 0.0, 0.0]) {
            assert!((moved - expected).abs() < 1e-3, "{moved} {expected}");
        }
    }

    #[test]
    fn 一目盛りは最初のフレームから動き約200ミリ秒で終わる() {
        let moved = run(&[(0, -1.0)], 20);
        assert!(moved[0] < 0.0);
        assert!((moved.iter().sum::<f32>() + 100.0).abs() < 0.01);
        assert!(moved[10] < 0.0 && moved[12..].iter().all(|moved| *moved == 0.0));
        // ゆっくり始まり、真ん中が一番速く、ゆっくり終わる。
        assert!(moved[5] < moved[1] && moved[5] < moved[10]);
    }

    #[test]
    fn 続けて回しても速さが途切れず合計も合う() {
        let moved = run(&[(0, -1.0), (5, -1.0), (10, -1.0)], 40);
        assert!((moved.iter().sum::<f32>() + 300.0).abs() < 0.01);
        assert!(moved[5] < moved[4] * 0.7, "{moved:?}");
        assert!(moved.iter().all(|moved| *moved <= 0.0));
    }

    #[test]
    fn 逆に回したら引き返す() {
        let moved = run(&[(0, -1.0), (4, 2.0)], 40);
        assert!((moved.iter().sum::<f32>() - 100.0).abs() < 0.01);
    }

    #[test]
    fn 滑らかにする前の動きを1回だけ渡す() {
        let ctx = egui::Context::default();
        let mut wheel = Wheel::default();
        let mut roll = |time, delta, modifiers| {
            let mut input = RawInput {
                time: Some(time),
                events: vec![line(delta, modifiers)],
                ..Default::default()
            };
            wheel.apply(&ctx, &mut input, 100.0);
            let Rolled { notches, fine } = take(&ctx);
            assert_eq!(take(&ctx), Rolled::default());
            (notches, fine)
        };
        assert_eq!(roll(0.0, -2.0, Modifiers::NONE), (-2.0, 0.0));
        assert_eq!(roll(1.0, -1.0, Modifiers::COMMAND), (0.0, 0.0));
        assert_eq!(roll(2.0, -0.25, Modifiers::NONE), (0.0, -0.25));
    }

    #[test]
    fn キーを押し替えたら残りの動きを持ち越さない() {
        let mut wheel = Wheel::default();
        let zoom = vec![line(1.0, Modifiers::COMMAND)];
        assert_eq!(moved(&mut wheel, 0.0, zoom).1, Modifiers::COMMAND);
        // 回した後にキーを離しても、残りは拡大のまま。
        let (rest, modifiers) = moved(&mut wheel, FRAME, Vec::new());
        assert!(rest > 0.0 && modifiers == Modifiers::COMMAND);
        let scroll = vec![line(-1.0, Modifiers::NONE)];
        let (delta, modifiers) = moved(&mut wheel, FRAME * 2.0, scroll);
        assert!(delta < 0.0 && modifiers == Modifiers::NONE);
    }
}
