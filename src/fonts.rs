//! 画面の文字に使うフォント。

use std::{env, fs, path::Path, sync::Arc};

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};

/// Windowsに入っている日本語フォントと、ファイルの中での番号。先頭から順に探す。
///
/// 中国語のフォントで代用すると「直」や「骨」の形が変わるので、日本語のものを名指しする。
const CANDIDATES: [(&str, u32); 2] = [
    ("YuGothM.ttc", 1), // Yu Gothic UI Regular
    ("meiryo.ttc", 2),  // Meiryo UI
];

/// 日本語フォントを最優先にする。見つからなければeguiの標準のまま使う。
pub fn install(ctx: &Context) {
    let windows = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let folder = Path::new(&windows).join("Fonts");
    let Some(font) = CANDIDATES.iter().find_map(|(file, index)| {
        let mut font = FontData::from_owned(fs::read(folder.join(file)).ok()?);
        font.index = *index;
        Some(font)
    }) else {
        return;
    };

    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("japanese".to_owned(), Arc::new(font));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, "japanese".to_owned());
    }
    ctx.set_fonts(fonts);
}
