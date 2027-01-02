#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autoscroll;
mod bench;
mod bench_wheel;
mod clipboard;
mod folder;
mod folder_list;
mod fonts;
mod history;
mod layout;
mod menu;
mod origins;
mod outline;
mod overview;
mod pacing;
mod pager;
mod panes;
mod pdfium;
mod peek;
mod picker;
mod presence;
mod renderer;
mod search;
mod sidebar;
mod single;
mod slides;
#[cfg(test)]
mod stage;
mod target;
mod text;
mod tie;
mod trail;
mod unlock;
mod viewer;
mod watch;
mod web;
mod wheel;
mod workspace;
mod zoom;

use std::{
    env,
    ffi::OsString,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

use bench::Bench;
use bench_wheel::WheelBench;
use eframe::{
    egui::{self, Frame, IconData, ViewportBuilder},
    egui_glow::GlowConfiguration,
};
use history::History;
use pacing::Paced;
use renderer::{Renderer, Repaint};
use sidebar::Sidebar;
use wheel::Wheel;
use winit::event_loop::EventLoop;
use workspace::Workspace;

/// ホイール1目盛りで動く量（ポイント）。
const WHEEL_STEP: f32 = 100.0;
/// `Ctrl`を押しながらホイールを1目盛り動かしたときの倍率。
const WHEEL_ZOOM: f32 = 1.2;
/// `build.rs`で描いたアイコンの、1辺のピクセル数。
const ICON_SIZE: u32 = 64;

struct App {
    workspace: Workspace,
    /// 後から起動した方が渡してくるPDF。
    incoming: Receiver<Vec<PathBuf>>,
    wheel: Wheel,
    bench: Option<Bench>,
    wheel_bench: Option<WheelBench>,
}

impl eframe::App for App {
    /// 最小化している間も呼ばれる。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for paths in self.incoming.try_iter() {
            for path in &paths {
                self.workspace.open(path);
            }
            if ctx.input(|input| input.viewport().minimized == Some(true)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                if let Some(bench) = &mut self.bench {
                    bench.drive(ui, frame, &mut self.workspace);
                }
                if let Some(bench) = &mut self.wheel_bench {
                    bench.drive(ui, frame, &mut self.workspace);
                }
                self.workspace.show(ui);
            });
        clipboard::copy(ui.ctx());
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.workspace.finish();
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        clipboard::paste(&mut input.events);
        if self.wheel.apply(ctx, input, WHEEL_STEP) {
            ctx.request_repaint();
        }
        self.workspace.filter_autoscroll_click(ctx, input);
    }
}

/// 文字の種類と、入力の決まりを整える。
fn prepare(ctx: &egui::Context) {
    fonts::install(ctx);
    ctx.options_mut(|options| {
        options.input_options.line_scroll_speed = WHEEL_STEP;
        options.input_options.scroll_zoom_speed = WHEEL_ZOOM.ln() / WHEEL_STEP;
        // `Ctrl++`などは、画面の部品ではなくページの拡大に使う。
        options.zoom_with_keyboard = false;
    });
    // 上下の端に付く影は、資料の色を変えてしまうので消す。
    ctx.all_styles_mut(|style| style.spacing.scroll.fade.strength = 0.0);
}

/// 渡された場所。`"C:\"`と渡されると、`\"`が文字としての`"`と読まれて`C:"`になるので、元に戻す。
/// `"`は、ファイルやフォルダの名前には使えない。
fn given(arg: OsString) -> PathBuf {
    match arg.to_str().and_then(|text| text.strip_suffix('"')) {
        Some(drive) => format!("{drive}\\").into(),
        None => arg.into(),
    }
}

fn main() -> eframe::Result {
    let mut bench = None;
    let mut wheel_bench = None;
    let mut paths = Vec::new();
    for arg in env::args_os().skip(1) {
        if arg == "--bench" {
            bench = Some(Bench::new(1.0, false));
        } else if arg == "--bench-zoomed" {
            bench = Some(Bench::new(4.0, false));
        } else if arg == "--bench-wheel" {
            wheel_bench = Some(WheelBench::default());
        } else if arg == "--bench-split" {
            bench = Some(Bench::new(1.0, true));
        } else {
            paths.push(given(arg));
        }
    }
    let measuring = bench.is_some() || wheel_bench.is_some();
    if measuring && paths.is_empty() {
        eprintln!(
            "使い方: pdf-viewer [--bench | --bench-zoomed | --bench-split | --bench-wheel] PDF..."
        );
        std::process::exit(2);
    }

    let repaint = Repaint::default();
    let incoming = if measuring {
        // 測定は、開いているウィンドウに渡さず、いつも自分で行う。
        mpsc::channel().1
    } else {
        let on_receive = repaint.clone();
        let name = single::pipe_name();
        match single::claim(&name, &paths, move || on_receive.request()) {
            Some(incoming) => incoming,
            None => return Ok(()),
        }
    };

    let icon = IconData {
        rgba: include_bytes!(concat!(env!("OUT_DIR"), "/icon.rgba")).to_vec(),
        width: ICON_SIZE,
        height: ICON_SIZE,
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_maximized(true)
            .with_icon(icon),
        // 垂直同期は`Paced`で行う。
        glow_options: GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let on_event = repaint.clone();
    // 画面を作るのと同時にPDFを読み始め、最初の表示を早くする。
    let renderer = Renderer::new(move || on_event.request());
    // 測定の結果が、記録の量や前回の場所で変わらないようにする。
    let history = history::folder().filter(|_| !measuring);
    let history = history.map_or_else(History::default, |folder| History::load(&folder));
    let on_check = repaint.clone();
    let sidebar = Sidebar::new(move || on_check.request());
    let mut workspace = Workspace::new(renderer, history, sidebar);
    if measuring {
        // 前の測定と同じ広さで比べる。
        workspace.toggle_sidebar();
    }
    workspace.restore();
    for path in &paths {
        workspace.open(path);
    }
    workspace.load_shown();
    let event_loop = EventLoop::with_user_event().build()?;
    let app = eframe::create_native(
        "pdf-viewer",
        options,
        Box::new(move |cc| {
            prepare(&cc.egui_ctx);
            repaint.attach(cc.egui_ctx.clone());
            clipboard::prepare(&cc.egui_ctx);
            Ok(Box::new(App {
                workspace,
                incoming,
                wheel: Wheel::default(),
                bench,
                wheel_bench,
            }))
        }),
        &event_loop,
    );
    Ok(event_loop.run_app(&mut Paced(app))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 右クリックで渡されたドライブの直下を開ける() {
        assert_eq!(given("C:\"".into()).as_os_str(), r"C:\");
        assert_eq!(given(r"C:\資料".into()).as_os_str(), r"C:\資料");
    }
}
