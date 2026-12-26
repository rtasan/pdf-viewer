#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;
mod fonts;
mod layout;
mod panes;
mod pdfium;
mod renderer;
mod single;
mod viewer;
mod watch;
mod workspace;

use std::{
    env,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::Instant,
};

use bench::Bench;
use eframe::{
    egui::{self, Frame, ViewportBuilder},
    egui_glow::GlowConfiguration,
};
use renderer::{Renderer, Repaint};
use workspace::Workspace;

/// ホイール1目盛りで動く量（ポイント）。
const WHEEL_STEP: f32 = 100.0;
/// `Ctrl`を押しながらホイールを1目盛り動かしたときの倍率。
const WHEEL_ZOOM: f32 = 1.2;

struct App {
    workspace: Workspace,
    /// 後から起動した方が渡してくるPDF。
    incoming: Receiver<Vec<PathBuf>>,
    bench: Option<Bench>,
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
                self.workspace.show(ui);
            });
        let start = Instant::now();
        wait_for_compositor();
        if let Some(bench) = &mut self.bench {
            bench.waited = start.elapsed().as_secs_f64() * 1e3;
        }
    }
}

/// Windowsの次の画面合成まで待つ。
///
/// OpenGLの垂直同期に任せると、Intel Arc 140Tでは1フレームに2〜3回分（約46 ms）待たされた。
fn wait_for_compositor() {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmFlush() -> i32;
    }
    unsafe { DwmFlush() };
}

fn main() -> eframe::Result {
    let mut bench = None;
    let mut paths = Vec::new();
    for arg in env::args_os().skip(1) {
        if arg == "--bench" {
            bench = Some(Bench::new(1.0, false));
        } else if arg == "--bench-zoomed" {
            bench = Some(Bench::new(4.0, false));
        } else if arg == "--bench-split" {
            bench = Some(Bench::new(1.0, true));
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if bench.is_some() && paths.is_empty() {
        eprintln!("使い方: pdf-viewer [--bench | --bench-zoomed | --bench-split] PDF...");
        std::process::exit(2);
    }

    let repaint = Repaint::default();
    let incoming = if bench.is_some() {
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

    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_maximized(true),
        // 垂直同期は`wait_for_compositor`で行う。
        glow_options: GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let on_event = repaint.clone();
    // 画面を作るのと同時にPDFを読み始め、最初の表示を早くする。
    let mut workspace = Workspace::new(Renderer::new(move || on_event.request()));
    for path in &paths {
        workspace.open(path);
    }
    eframe::run_native(
        "pdf-viewer",
        options,
        Box::new(move |cc| {
            fonts::install(&cc.egui_ctx);
            repaint.attach(cc.egui_ctx.clone());
            cc.egui_ctx.options_mut(|options| {
                options.input_options.line_scroll_speed = WHEEL_STEP;
                options.input_options.scroll_zoom_speed = WHEEL_ZOOM.ln() / WHEEL_STEP;
                // `Ctrl++`などは、画面の部品ではなくページの拡大に使う。
                options.zoom_with_keyboard = false;
            });
            // 上下の端に付く影は、資料の色を変えてしまうので消す。
            cc.egui_ctx
                .all_styles_mut(|style| style.spacing.scroll.fade.strength = 0.0);
            Ok(Box::new(App {
                workspace,
                incoming,
                bench,
            }))
        }),
    )
}
