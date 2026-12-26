//! `--bench`: 自動でスクロールし、フレーム時間を測って終わる。測り方は`docs/benchmark.md`。

use std::time::{Duration, Instant};

use eframe::egui;

use crate::{viewer::Coverage, workspace::Workspace};

/// 端から端まで動く時間。
const SWEEP: Duration = Duration::from_secs(3);
/// 倍率を変える測定で、幅に合わせた大きさの何倍まで拡大するか。
const ZOOM: f32 = 4.0;
/// 60 Hzで1フレームを落としたとみなす間隔（ミリ秒）。
const DROPPED: f64 = 25.0;

#[derive(Clone, Copy)]
enum Motion {
    Down,
    Up,
    ZoomIn,
    ZoomOut,
}

enum Step {
    FirstPage,
    Sweep {
        start: Instant,
        motion: Motion,
    },
    /// 止まってから鮮明になるのを待ち、`next`へ進む。
    Settle {
        start: Instant,
        next: Option<Motion>,
    },
    Done,
}

pub struct Bench {
    /// 測る前に拡大しておく倍率。
    zoom: f32,
    /// 測る前に、同じPDFを2×2に分割するか。
    split: bool,
    step: Step,
    last_frame: Option<Instant>,
    intervals: Vec<f64>,
    cpu: Vec<f64>,
    seen: Coverage,
    /// 前のフレームで画面合成を待った時間（ミリ秒）。
    pub waited: f64,
}

impl Bench {
    pub fn new(zoom: f32, split: bool) -> Self {
        Self {
            zoom,
            split,
            step: Step::FirstPage,
            last_frame: None,
            intervals: Vec::new(),
            cpu: Vec::new(),
            seen: Coverage::default(),
            waited: 0.0,
        }
    }

    /// 毎フレーム、表示の前に呼ぶ。分割していれば、全部の区画を同時に動かす。
    ///
    /// `Viewer::coverage`には前のフレームの内訳が入っている。
    pub fn drive(&mut self, ui: &egui::Ui, frame: &eframe::Frame, workspace: &mut Workspace) {
        let now = Instant::now();
        let mut shown = Coverage::default();
        for viewer in workspace.shown() {
            shown.full += viewer.coverage.full;
            shown.preview += viewer.coverage.preview;
            shown.blank += viewer.coverage.blank;
        }
        let sharp = shown.full > 0 && shown.preview + shown.blank == 0;
        match self.step {
            Step::FirstPage if sharp => {
                println!("起動から1ページ目の表示まで: {:.0} ms", process_age_ms());
                if self.split {
                    workspace.split_in_four();
                }
                if self.zoom != 1.0 {
                    workspace.shown().for_each(|v| v.set_zoom(self.zoom));
                }
                self.step = Step::Settle {
                    start: now,
                    next: Some(Motion::Down),
                };
            }
            Step::FirstPage => {}
            Step::Sweep { start, motion } => {
                if let Some(last) = self.last_frame {
                    self.intervals.push((now - last).as_secs_f64() * 1e3);
                    let total = f64::from(frame.info().cpu_usage.unwrap_or(0.0)) * 1e3;
                    self.cpu.push((total - self.waited).max(0.0));
                    self.seen.full += shown.full;
                    self.seen.preview += shown.preview;
                    self.seen.blank += shown.blank;
                }
                let progress = (now - start).as_secs_f32() / SWEEP.as_secs_f32();
                let progress = progress.min(1.0);
                let scale = ui.pixels_per_point();
                // 分割していたら、区画ごとに文書の4分の1ずつ位置をずらす。
                let shifted = |part: f32, index: usize| {
                    let part = (part + index as f32 * 0.25) % 2.0;
                    if part > 1.0 { 2.0 - part } else { part }
                };
                for (index, viewer) in workspace.shown().enumerate() {
                    match motion {
                        Motion::Down => viewer.scroll_to_part(shifted(progress, index), scale),
                        Motion::Up => viewer.scroll_to_part(shifted(1.0 - progress, index), scale),
                        Motion::ZoomIn => viewer.set_zoom(ZOOM.powf(progress)),
                        Motion::ZoomOut => viewer.set_zoom(ZOOM.powf(1.0 - progress)),
                    }
                }
                self.last_frame = Some(now);
                if progress == 1.0 {
                    let (name, next) = match motion {
                        Motion::Down => ("下へ", Some(Motion::Up)),
                        Motion::Up if self.zoom == 1.0 => ("上へ", Some(Motion::ZoomIn)),
                        Motion::Up => ("上へ", None),
                        Motion::ZoomIn => ("拡大", Some(Motion::ZoomOut)),
                        Motion::ZoomOut => ("縮小", None),
                    };
                    self.report(name);
                    self.last_frame = None;
                    self.step = Step::Settle { start: now, next };
                }
            }
            // 倍率を変えた直後の1フレームは、まだ前の倍率の結果が入っている。
            Step::Settle { start, next } if sharp && now > start => {
                println!(
                    "  止まってから鮮明になるまで: {:.0} ms",
                    (now - start).as_secs_f64() * 1e3
                );
                if let Some(motion) = next {
                    self.step = Step::Sweep { start: now, motion };
                } else {
                    println!("使ったメモリの最大: {} MB", peak_memory_mb());
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    self.step = Step::Done;
                }
            }
            Step::Settle { .. } | Step::Done => {}
        }
        ui.ctx().request_repaint();
    }

    fn report(&mut self, name: &str) {
        let intervals = std::mem::take(&mut self.intervals);
        let cpu = std::mem::take(&mut self.cpu);
        let seen = std::mem::take(&mut self.seen);
        let dropped = intervals.iter().filter(|ms| **ms > DROPPED).count();
        let area = (seen.full + seen.preview + seen.blank).max(1) as f64 / 100.0;
        println!("{name}{}秒: {}フレーム", SWEEP.as_secs(), intervals.len());
        println!(
            "  フレーム間隔: {}、{DROPPED} ms超え {dropped}回",
            summary(intervals)
        );
        println!("  うち待ち時間以外: {}", summary(cpu));
        println!(
            "  見えた面積: 鮮明 {:.0}%、低解像度 {:.0}%、白紙 {:.1}%",
            seen.full as f64 / area,
            seen.preview as f64 / area,
            seen.blank as f64 / area
        );
    }
}

fn summary(mut values: Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    match (values.get(values.len() / 2), values.last()) {
        (Some(median), Some(worst)) => format!("中央値 {median:.1} ms、最悪値 {worst:.1} ms"),
        _ => "記録なし".to_owned(),
    }
}

/// このプロセスだけが使ったメモリの最大値。
fn peak_memory_mb() -> usize {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, out: *mut [usize; 9], size: u32) -> i32;
    }
    // PROCESS_MEMORY_COUNTERS。先頭は32ビットの値が2つで、最後がPeakPagefileUsage。
    let mut counters = [0; 9];
    let size = size_of_val(&counters) as u32;
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    counters[8] / 1_000_000
}

/// プロセスが作られてからの時間。`main`に入る前の時間も含む。
fn process_age_ms() -> f64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        // FILETIMEは、下位と上位の32ビットを並べた64ビットの値として受け取れる。
        fn GetProcessTimes(
            process: isize,
            creation: *mut [u32; 2],
            exit: *mut [u32; 2],
            kernel: *mut [u32; 2],
            user: *mut [u32; 2],
        ) -> i32;
        fn GetSystemTimePreciseAsFileTime(now: *mut [u32; 2]);
    }
    let mut times = [[0; 2]; 5];
    let [creation, exit, kernel, user, now] = &mut times;
    unsafe {
        GetProcessTimes(GetCurrentProcess(), creation, exit, kernel, user);
        GetSystemTimePreciseAsFileTime(now);
    }
    let ticks = |time: [u32; 2]| (u64::from(time[1]) << 32) | u64::from(time[0]);
    (ticks(times[4]) - ticks(times[0])) as f64 / 1e4
}
