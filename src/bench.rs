//! `--bench`: 自動でスクロールし、フレーム時間を測って終わる。測り方は`docs/benchmark.md`。

use std::time::{Duration, Instant};

use eframe::egui;

use crate::viewer::{Coverage, Viewer};

/// 端から端まで動く時間。
const SWEEP: Duration = Duration::from_secs(3);
/// 60 Hzで1フレームを落としたとみなす間隔（ミリ秒）。
const DROPPED: f64 = 25.0;

enum Step {
    FirstPage,
    Sweep { start: Instant, down: bool },
    Settle { start: Instant, down: bool },
    Done,
}

pub struct Bench {
    step: Step,
    last_frame: Option<Instant>,
    intervals: Vec<f64>,
    cpu: Vec<f64>,
    seen: Coverage,
    /// 前のフレームで画面合成を待った時間（ミリ秒）。
    pub waited: f64,
}

impl Bench {
    pub fn new() -> Self {
        Self {
            step: Step::FirstPage,
            last_frame: None,
            intervals: Vec::new(),
            cpu: Vec::new(),
            seen: Coverage::default(),
            waited: 0.0,
        }
    }

    /// 毎フレーム、表示の前に呼ぶ。`viewer.coverage`には前のフレームの内訳が入っている。
    pub fn drive(&mut self, ui: &egui::Ui, frame: &eframe::Frame, viewer: &mut Viewer) {
        let now = Instant::now();
        let shown = viewer.coverage;
        let sharp = shown.full > 0 && shown.preview + shown.blank == 0;
        match self.step {
            Step::FirstPage if sharp => {
                println!("起動から1ページ目の表示まで: {:.0} ms", process_age_ms());
                self.step = Step::Sweep {
                    start: now,
                    down: true,
                };
            }
            Step::FirstPage => {}
            Step::Sweep { start, down } => {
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
                let position = if down { progress } else { 1.0 - progress };
                viewer.scroll_to = Some(position * viewer.max_offset(ui));
                self.last_frame = Some(now);
                if progress == 1.0 {
                    self.report(if down { "下へ" } else { "上へ" });
                    self.last_frame = None;
                    self.step = Step::Settle { start: now, down };
                }
            }
            Step::Settle { start, down } if sharp => {
                println!(
                    "  止まってから鮮明になるまで: {:.0} ms",
                    (now - start).as_secs_f64() * 1e3
                );
                if down {
                    self.step = Step::Sweep {
                        start: now,
                        down: false,
                    };
                } else {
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
        println!(
            "{name}{}秒で端まで: {}フレーム",
            SWEEP.as_secs(),
            intervals.len()
        );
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
