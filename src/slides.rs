//! スライドのPDFを、1枚ずつ送るための決まり。

use crate::pdfium::PageSize;

/// タッチパッドの動きがこの秒数だけ途切れたら、次は新しく払ったとみなす。
const PAUSE: f64 = 0.15;
/// 1枚送るまでに、タッチパッドで払う量（ホイールの目盛りの数）。
const ENOUGH: f32 = 0.3;
/// 送ってからこの秒数は、払っている途中とみなして、勢いが増しても送らない。
const HOLD: f64 = 0.25;
/// 勢いをならす秒数。
const SMOOTH: f64 = 0.05;
/// 惰性で弱まった勢いが、この倍率と量を超えて強まったら、もう一度払ったとみなす。
const AGAIN: (f32, f32) = (1.8, 0.15);

/// すべてのページが横長なら、スライドとみなす。
pub fn is_deck(sizes: &[PageSize]) -> bool {
    !sizes.is_empty() && sizes.iter().all(|size| size.width > size.height)
}

/// 1フレームの間の、ホイールの縦の動き（目盛りの数）。上へ動かすなら正。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rolled {
    /// マウスのホイール。
    pub notches: f32,
    /// タッチパッド。
    pub fine: f32,
}

/// 送った後の様子。
struct Turned {
    at: f64,
    /// 一番弱まったときの勢い。払っている途中は`None`。
    low: Option<f32>,
}

/// ホイールとタッチパッドの動きを、送る枚数に変える。
#[derive(Default)]
pub struct Swipe {
    /// 最後にタッチパッドが動いた時刻。
    last: f64,
    /// 払い始めてから動いた量。
    sum: f32,
    /// 今の勢い。
    force: f32,
    turned: Option<Turned>,
}

impl Swipe {
    /// 進む枚数を返す。戻るなら負。
    pub fn step(&mut self, now: f64, rolled: Rolled) -> i32 {
        let turns = -rolled.notches.round() as i32;
        let fine = rolled.fine;
        if fine == 0.0 {
            return turns;
        }
        let since = now - std::mem::replace(&mut self.last, now);
        if since > PAUSE || self.sum * fine < 0.0 {
            *self = Self {
                last: now,
                ..Self::default()
            };
        }
        self.sum += fine;
        self.force = self.force * (-since / SMOOTH).exp() as f32 + fine.abs();

        let again = match &mut self.turned {
            None => self.sum.abs() >= ENOUGH,
            Some(turned) if now - turned.at < HOLD => false,
            Some(turned) => {
                let low = turned.low.get_or_insert(self.force);
                *low = low.min(self.force);
                self.force > *low * AGAIN.0 + AGAIN.1
            }
        };
        if !again {
            return turns;
        }
        self.turned = Some(Turned { at: now, low: None });
        turns - fine.signum() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    /// フレームごとのタッチパッドの動きを渡し、送った枚数を返す。
    fn swipe(moves: &[f32]) -> Vec<i32> {
        let mut swipe = Swipe::default();
        let step = |(frame, fine): (usize, &f32)| {
            let rolled = Rolled {
                notches: 0.0,
                fine: *fine,
            };
            swipe.step(1.0 + frame as f64 * FRAME, rolled)
        };
        moves.iter().enumerate().map(step).collect()
    }

    /// 1回払った動き。勢いを増してから、惰性でゆっくり止まる。
    fn flick(frames: usize) -> Vec<f32> {
        let force = |frame: usize| match frame {
            0..6 => 0.1 * (frame + 1) as f32,
            _ => 0.6 * 0.95_f32.powi(frame as i32 - 6),
        };
        // 同じフレームに2回届いたり、届かなかったりする。
        let uneven = |frame: usize| [1.0, 1.4, 0.0, 1.6][frame % 4];
        (0..frames).map(|at| -force(at) * uneven(at)).collect()
    }

    #[test]
    fn 横長のページだけならスライドとみなす() {
        let size = |width, height| PageSize { width, height };
        assert!(is_deck(&[size(16.0, 9.0), size(4.0, 3.0)]));
        assert!(!is_deck(&[size(16.0, 9.0), size(3.0, 4.0)]));
        assert!(!is_deck(&[size(1.0, 1.0)]));
        assert!(!is_deck(&[]));
    }

    #[test]
    fn 目盛りの数だけ送る() {
        let mut swipe = Swipe::default();
        let mut roll = |notches| swipe.step(1.0, Rolled { notches, fine: 0.0 });
        assert_eq!([roll(-1.0), roll(2.0), roll(0.0)], [1, -2, 0]);
    }

    #[test]
    fn 一回払うと惰性が続いても1枚だけ送る() {
        let turns = swipe(&flick(120));
        assert_eq!(turns.iter().sum::<i32>(), 1, "{turns:?}");
        // 払い始めてすぐに送る。
        assert!(turns[..5].contains(&1), "{turns:?}");
        // 少し触れただけでは送らない。
        assert_eq!(swipe(&[-0.05; 4]), [0; 4]);
    }

    #[test]
    fn 惰性の途中で払い直すともう1枚送る() {
        let turns = swipe(&[flick(35), flick(35), flick(120)].concat());
        assert_eq!(turns.iter().sum::<i32>(), 3, "{turns:?}");
    }

    #[test]
    fn 止めてから払うか逆に払っても送る() {
        let still = vec![0.0; 12];
        let turns = swipe(&[flick(20), still, flick(20)].concat());
        assert_eq!(turns.iter().sum::<i32>(), 2, "{turns:?}");
        let back = flick(20).iter().map(|own| -own).collect();
        let turns = swipe(&[flick(20), back].concat());
        assert!(turns.contains(&1) && turns.contains(&-1), "{turns:?}");
        assert_eq!(turns.iter().sum::<i32>(), 0, "{turns:?}");
    }
}
