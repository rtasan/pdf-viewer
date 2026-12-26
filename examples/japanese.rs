//! 日本語の表示と入力を目で確かめる画面。
//!
//! `cargo run --release --example japanese`

#[path = "../src/fonts.rs"]
mod fonts;

use eframe::egui::{self, RichText, TextEdit, ViewportBuilder};

const NAMES: [&str; 6] = [
    "サンプル論文_日本語訳.pdf",
    "第1回〜第3回 テスト講義（配布資料）.pdf",
    "直線・骨格・画像・海・角・令和.pdf", // 日本語と中国語で字形が違う漢字
    "①～⑩ ㈱ ㎡ 𠮷野家 髙橋 﨑.pdf",
    "が（結合文字）カ\u{3099}・が分解形か\u{3099}.pdf",
    "Report v2 – final (3).pdf",
];

#[derive(Default)]
struct App {
    text: String,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label(format!(
                "拡大率 {:.0}%（Ctrlと+、-、0で変更）",
                ui.pixels_per_point() * 100.0
            ));
            for size in [12.0, 14.0, 18.0] {
                ui.separator();
                for name in NAMES {
                    ui.label(RichText::new(name).size(size));
                }
            }
            ui.separator();
            ui.label("検索欄。日本語入力で変換し、候補の位置を見る");
            ui.add(TextEdit::singleline(&mut self.text).hint_text("検索"));
        });
    }
}

fn main() -> eframe::Result {
    eframe::run_native(
        "日本語の確認",
        eframe::NativeOptions {
            viewport: ViewportBuilder::default().with_inner_size([800.0, 700.0]),
            ..Default::default()
        },
        Box::new(|cc| {
            fonts::install(&cc.egui_ctx);
            Ok(Box::<App>::default())
        }),
    )
}
