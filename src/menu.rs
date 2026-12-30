//! 右クリックのメニューの項目。

use std::{os::windows::process::CommandExt, path::Path, process::Command};

use eframe::egui;

const FONT: f32 = 13.0;

/// 項目を1つ出す。選ばれたら`true`。`keys`は、同じ操作のキー。
pub fn item(ui: &mut egui::Ui, text: &str, keys: &str) -> bool {
    let text = egui::RichText::new(text).size(FONT);
    let button = egui::Button::new(text);
    let button = if keys.is_empty() {
        button
    } else {
        button.shortcut_text(keys)
    };
    ui.add(button).clicked()
}

/// いくつかから1つを選ぶ項目。`chosen`なら、今の選択として色を付ける。選ばれたら`true`。
pub fn choice(ui: &mut egui::Ui, text: &str, chosen: bool) -> bool {
    let text = egui::RichText::new(text).size(FONT);
    ui.add(egui::Button::new(text).selected(chosen)).clicked()
}

/// PDFのファイルについての項目。
pub fn file_items(ui: &mut egui::Ui, path: &Path) {
    if item(ui, "エクスプローラーで表示", "") {
        reveal(path);
    }
    if item(ui, "場所をコピー", "") {
        ui.ctx().copy_text(path.display().to_string());
    }
}

/// フォルダについての項目。
pub fn folder_items(ui: &mut egui::Ui, path: &Path) {
    if item(ui, "エクスプローラーで開く", "") {
        explore(format!("\"{}\"", path.display()));
    }
    if item(ui, "場所をコピー", "") {
        ui.ctx().copy_text(path.display().to_string());
    }
}

/// エクスプローラーで、`path`を選んだ状態で開く。見つからなければ、フォルダだけを開く。
fn reveal(path: &Path) {
    let argument = if path.exists() {
        format!("/select,\"{}\"", path.display())
    } else if let Some(folder) = path.parent().filter(|folder| folder.exists()) {
        format!("\"{}\"", folder.display())
    } else {
        return;
    };
    explore(argument);
}

fn explore(argument: String) {
    if cfg!(test) {
        println!("エクスプローラー: {argument}");
        return;
    }
    // `/select`の後の場所は、普通の引数と違う決まりで読まれるので、そのまま渡す。
    let _ = Command::new("explorer.exe").raw_arg(argument).spawn();
}
