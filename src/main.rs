#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;
mod fonts;
mod layout;
mod pdfium;
mod renderer;
mod viewer;

use std::{env, path::PathBuf, time::Instant};

use bench::Bench;
use eframe::{
    egui::{self, Color32, Frame, ViewportBuilder},
    egui_glow::GlowConfiguration,
};
use renderer::{Renderer, Repaint};
use viewer::Viewer;

/// ホイール1目盛りで動く量（ポイント）。
const WHEEL_STEP: f32 = 100.0;
/// `Ctrl`を押しながらホイールを1目盛り動かしたときの倍率。
const WHEEL_ZOOM: f32 = 1.2;

struct App {
    viewer: Viewer,
    bench: Option<Bench>,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let background = Frame::NONE.fill(Color32::from_gray(0x50));
        egui::CentralPanel::default()
            .frame(background)
            .show(ui, |ui| {
                if let Some(bench) = &mut self.bench {
                    bench.drive(ui, frame, &mut self.viewer);
                }
                self.viewer.show(ui);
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
    let mut path = None;
    for arg in env::args_os().skip(1) {
        if arg == "--bench" {
            bench = Some(Bench::new(1.0));
        } else if arg == "--bench-zoomed" {
            bench = Some(Bench::new(4.0));
        } else {
            path = Some(PathBuf::from(arg));
        }
    }
    let Some(path) = path else {
        eprintln!("使い方: pdf-viewer [--bench | --bench-zoomed] PDF");
        std::process::exit(2);
    };

    let title = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title(title)
            .with_maximized(true),
        // 垂直同期は`wait_for_compositor`で行う。
        glow_options: GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let repaint = Repaint::default();
    let on_event = repaint.clone();
    // 画面を作るのと同時にPDFを読み始め、最初の表示を早くする。
    let renderer = Renderer::open(path, move || on_event.request());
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
                viewer: Viewer::new(renderer),
                bench,
            }))
        }),
    )
}
