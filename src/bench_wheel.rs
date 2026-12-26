//! `--bench-wheel`: Windowsのホイール信号を自分のウィンドウに送り、画面に出るまでの遅れを測る。
//! 測り方は`docs/benchmark.md`。

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{WHEEL_STEP, bench::summary, pacing, workspace::Workspace};

/// ホイール1目盛りを表す値。
const NOTCH: i32 = 120;
/// タッチパッドの代わりに送る、細かい動きの間隔と大きさと回数。
const FINE_INTERVAL: Duration = Duration::from_millis(8);
const FINE_STEP: i32 = 12;
const FINE_COUNT: u32 = 200;
/// 1目盛りを回す回数と間隔。
const NOTCHES: u32 = 10;
const NOTCH_INTERVAL: Duration = Duration::from_millis(450);
const PAUSE: Duration = Duration::from_millis(700);

/// 時刻と、そこまでに動いた量（ポイント）。
type Log = Vec<(Instant, f32)>;

#[derive(Default)]
struct Sent {
    fine: Log,
    notches: Log,
    /// Windowsが画面を合成した時刻。
    composed: Vec<Instant>,
}

#[derive(Default)]
pub struct WheelBench {
    running: bool,
    sent: Arc<Mutex<Sent>>,
    done: Arc<AtomicBool>,
    /// 画面を出し終えた時刻と、そのときの位置。
    shown: Log,
}

impl WheelBench {
    /// 毎フレーム、表示の前に呼ぶ。
    pub fn drive(&mut self, ui: &egui::Ui, frame: &eframe::Frame, workspace: &mut Workspace) {
        let ctx = ui.ctx();
        let Some(viewer) = workspace.shown().next() else {
            return;
        };
        let presented = *pacing::PRESENTED.lock().expect("画面側が異常終了した");
        if let Some(presented) = presented.filter(|_| self.running) {
            self.shown.push((presented, viewer.drawn));
        }
        let sharp = viewer.coverage.full > 0 && viewer.coverage.preview == 0;
        if !self.running && sharp {
            self.running = true;
            let window = frame.winit_window().expect("ウィンドウがない");
            // 番号は、画面のスレッドでしか取れない。
            let handle = window.window_handle().map(|handle| handle.as_raw());
            let Ok(RawWindowHandle::Win32(handle)) = handle else {
                panic!("ウィンドウの番号を取れない: {handle:?}");
            };
            let (handle, size) = (handle.hwnd.get(), window.inner_size());
            let middle = (size.height as isize / 2) << 16 | (size.width as isize / 2);
            let (sent, done) = (self.sent.clone(), self.done.clone());
            let composed = (self.sent.clone(), self.done.clone());
            thread::spawn(move || {
                while !composed.1.load(Ordering::Relaxed) {
                    pacing::wait_for_compositor();
                    composed.0.lock().unwrap().composed.push(Instant::now());
                }
            });
            thread::spawn(move || send(handle, middle, &sent, &done));
        }
        if self.running && self.done.load(Ordering::Relaxed) {
            self.done.store(false, Ordering::Relaxed);
            self.report();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn report(&self) {
        let sent = self.sent.lock().expect("測定が異常終了した");
        // 出し終えた画面は、その次の合成で見えるようになる。
        let visible: Log = (self.shown.iter())
            .filter_map(|(presented, top)| {
                let next = sent.composed.partition_point(|time| time < presented);
                Some((*sent.composed.get(next)?, *top))
            })
            .collect();
        let ms = |from: Instant, to: Instant| (to - from).as_secs_f64() * 1e3;

        let (first, last) = (sent.fine[0], sent.fine[sent.fine.len() - 1]);
        let mut lags = Vec::new();
        let mut steps = Vec::new();
        for pair in visible.windows(2) {
            let (time, top) = pair[1];
            // 動き始めと終わりを除いた、一定の速さの間だけを見る。
            if time > first.0 + Duration::from_millis(400) && time < last.0 {
                let arrived = sent.fine.partition_point(|(_, total)| *total < top - 0.5);
                lags.push(ms(sent.fine[arrived].0, time));
                steps.push(f64::from(top - pair[0].1));
            }
        }
        let settled = |goal: f32| visible.iter().find(|(_, top)| (top - goal).abs() < 0.5);
        println!("タッチパッドのような細かい動き");
        println!("  動かしてから見えるまで: {}", summary(lags));
        println!("  1フレームに動く量: {}", spread(steps));
        if let Some((time, _)) = settled(last.1) {
            println!("  止めてから画面も止まるまで: {:.0} ms", ms(last.0, *time));
        }

        let mut begins = Vec::new();
        let mut halves = Vec::new();
        let mut ends = Vec::new();
        for (time, goal) in &sent.notches {
            let from = goal - WHEEL_STEP;
            let reach = |part: f32| {
                let goal = from + WHEEL_STEP * part;
                let mut after = visible.iter().filter(|(shown, _)| shown > time);
                after
                    .find(|(_, top)| *top >= goal)
                    .map(|(shown, _)| ms(*time, *shown))
            };
            begins.extend(reach(0.005));
            halves.extend(reach(0.5));
            ends.extend(reach(0.99));
        }
        println!("マウスのホイール1目盛り");
        println!("  動き始めるまで: {}", summary(begins));
        println!("  半分動くまで: {}", summary(halves));
        println!("  動き終わるまで: {}", summary(ends));
    }
}

fn spread(mut values: Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    let at = |part: f64| values.get((values.len() as f64 * part) as usize);
    match (at(0.05), at(0.5), at(0.95)) {
        (Some(low), Some(middle), Some(high)) => {
            format!("中央値 {middle:.1}、9割が {low:.1}〜{high:.1}")
        }
        _ => "記録なし".to_owned(),
    }
}

/// `middle`は、ウィンドウの中央の座標。
fn send(window: isize, middle: isize, sent: &Mutex<Sent>, done: &AtomicBool) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    }
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    let mut total = 0;
    let mut roll = |amount: i32| {
        total += amount;
        unsafe {
            PostMessageW(window, WM_MOUSEMOVE, 0, middle);
            PostMessageW(window, WM_MOUSEWHEEL, (-amount << 16) as usize, middle);
        }
        (Instant::now(), total as f32 / NOTCH as f32 * WHEEL_STEP)
    };

    thread::sleep(PAUSE);
    let start = Instant::now();
    for index in 0..FINE_COUNT {
        let next = start + FINE_INTERVAL * index;
        thread::sleep(next.saturating_duration_since(Instant::now()));
        let log = roll(FINE_STEP);
        sent.lock().unwrap().fine.push(log);
    }
    thread::sleep(PAUSE);
    for index in 0..NOTCHES {
        let log = roll(NOTCH);
        sent.lock().unwrap().notches.push(log);
        // 画面の更新とずれるようにする。
        thread::sleep(NOTCH_INTERVAL + Duration::from_millis(u64::from(index * 5)));
    }
    done.store(true, Ordering::Relaxed);
}
