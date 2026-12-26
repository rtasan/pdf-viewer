//! 開いたことのあるPDFの一覧。フォルダごとに、新しい順で並べる。

use std::{collections::HashMap, path::Path};

use eframe::egui::{self, FontId, Pos2, Rect, ScrollArea, Sense, UiBuilder, Vec2, text::LayoutJob};

use crate::{history::History, presence::Presence};

const ROW_HEIGHT: f32 = 24.0;
const FONT: f32 = 13.0;
const FOLDER_FONT: f32 = 12.0;
const PADDING: f32 = 10.0;
/// フォルダの下のファイル名を、どれだけ右へ寄せるか。
const INDENT: f32 = 12.0;

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// フォルダの場所。
    Folder(String),
    /// PDFの場所。
    File(String),
}

pub struct Sidebar {
    rows: Vec<Row>,
    /// `rows`を作ったときの、記録の版。
    revision: Option<u64>,
    presence: Presence,
    focused: bool,
}

impl Sidebar {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            rows: Vec::new(),
            revision: None,
            presence: Presence::new(notify),
            focused: false,
        }
    }

    /// 表示して、クリックされたPDFの場所を返す。`open`は、今見ているPDF。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        history: &History,
        open: Option<&Path>,
    ) -> Option<String> {
        self.presence.receive();
        let changed = self.revision != Some(history.revision());
        if changed {
            self.rows = rows(history.files());
            self.revision = Some(history.revision());
        }
        // ほかのアプリで消したり戻したりした後に、調べ直す。
        let focused = ui.input(|input| input.focused);
        if changed || (focused && !self.focused) {
            for row in &self.rows {
                if let Row::File(path) = row {
                    self.presence.check(path);
                }
            }
        }
        self.focused = focused;

        ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
        let mut ui = ui.new_child(UiBuilder::new().id_salt("sidebar").max_rect(rect));
        ui.shrink_clip_rect(rect);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if self.rows.is_empty() {
            let text = "開いたPDFがここに並びます";
            let text = egui::RichText::new(text).size(FONT).weak();
            ui.centered_and_justified(|ui| ui.label(text));
            return None;
        }
        let mut clicked = None;
        let area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        area.show_rows(&mut ui, ROW_HEIGHT, self.rows.len(), |ui, shown| {
            for index in shown {
                match &self.rows[index] {
                    Row::Folder(path) => show_folder(ui, path),
                    Row::File(path) => {
                        let selected =
                            open.is_some_and(|open| open.as_os_str().eq_ignore_ascii_case(path));
                        if show_file(ui, path, selected, self.presence.is_missing(path)) {
                            clicked = Some(path.clone());
                        }
                    }
                }
            }
        });
        clicked
    }
}

/// フォルダごとにまとめる。フォルダは、中のPDFを最後に開いた順に並べる。
fn rows<'a>(files: impl Iterator<Item = &'a str>) -> Vec<Row> {
    let mut folders: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut known = HashMap::new();
    for file in files {
        let folder = Path::new(file).parent().and_then(Path::to_str);
        let folder = folder.unwrap_or_default();
        let index = *known.entry(folder.to_ascii_lowercase()).or_insert_with(|| {
            folders.push((folder, Vec::new()));
            folders.len() - 1
        });
        folders[index].1.push(file);
    }
    let mut rows = Vec::new();
    for (folder, files) in folders {
        rows.push(Row::Folder(folder.to_owned()));
        rows.extend(files.into_iter().map(|file| Row::File(file.to_owned())));
    }
    rows
}

/// 最後の部分。`C:\`のように名前がなければ、そのまま返す。
fn name(path: &str) -> &str {
    let name = Path::new(path).file_name();
    name.and_then(|name| name.to_str()).unwrap_or(path)
}

/// 1行分の場所を取り、入りきらない文字は末尾を省いて出す。
fn show_row(ui: &mut egui::Ui, left: f32, sense: Sense, job: LayoutJob) -> egui::Response {
    let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let mut job = job;
    job.wrap.max_width = (rect.width() - left - PADDING).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(job);
    let top = rect.center().y - text.size().y / 2.0;
    let color = ui.visuals().text_color();
    ui.painter()
        .galley(Pos2::new(rect.min.x + left, top), text, color);
    response
}

/// フォルダの名前と、その親の場所。`out`のような同じ名前が並んでも見分けられるようにする。
fn show_folder(ui: &mut egui::Ui, path: &str) {
    let visuals = ui.visuals();
    let format = |size, color| egui::TextFormat::simple(FontId::proportional(size), color);
    let mut job = LayoutJob::default();
    job.append(
        name(path),
        0.0,
        format(FOLDER_FONT, visuals.strong_text_color()),
    );
    if let Some(parent) = Path::new(path).parent().and_then(Path::to_str) {
        let weak = format(FOLDER_FONT - 1.0, visuals.weak_text_color());
        job.append(name(parent), 8.0, weak);
    }
    let response = show_row(ui, PADDING, Sense::hover(), job);
    show_note(&response, path);
}

/// クリックされたら`true`。
fn show_file(ui: &mut egui::Ui, path: &str, selected: bool, missing: bool) -> bool {
    let visuals = ui.visuals().clone();
    let color = if missing {
        visuals.weak_text_color()
    } else if selected {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    // 文字より先に背景を塗るため、場所を取っておく。
    let background = ui.painter().add(egui::Shape::Noop);
    let job =
        LayoutJob::simple_singleline(name(path).to_owned(), FontId::proportional(FONT), color);
    let response = show_row(ui, PADDING + INDENT, Sense::click(), job);
    let fill = if selected {
        Some(visuals.widgets.inactive.bg_fill)
    } else if response.hovered() {
        Some(visuals.widgets.noninteractive.bg_stroke.color)
    } else {
        None
    };
    if let Some(fill) = fill {
        let shape = egui::Shape::rect_filled(response.rect, 0.0, fill);
        ui.painter().set(background, shape);
    }
    let note = if missing {
        format!("{path}\n見つかりません")
    } else {
        path.to_owned()
    };
    show_note(&response, &note);
    response.clicked()
}

/// 触れている行の説明。下の行を隠さないように、右側に出す。
fn show_note(response: &egui::Response, text: &str) {
    let mut tooltip = egui::Tooltip::for_enabled(response);
    tooltip.popup = tooltip.popup.align(egui::RectAlign::RIGHT);
    tooltip.show(|ui| ui.label(text));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn フォルダもファイルも新しい順に並ぶ() {
        let files = [
            r"C:\b\2.pdf",
            r"C:\a\1.pdf",
            r"c:\B\1.pdf",
            r"D:\3.pdf",
            r"C:\a\0.pdf",
        ];
        let text = |row: Row| match row {
            Row::Folder(path) => format!("[{path}]"),
            Row::File(path) => path,
        };
        let rows: Vec<_> = rows(files.into_iter()).into_iter().map(text).collect();
        let expected = [
            r"[C:\b]",
            r"C:\b\2.pdf",
            r"c:\B\1.pdf",
            r"[C:\a]",
            r"C:\a\1.pdf",
            r"C:\a\0.pdf",
            r"[D:\]",
            r"D:\3.pdf",
        ];
        assert_eq!(rows, expected);
        assert_eq!(name(r"C:\a\1.pdf"), "1.pdf");
        assert_eq!(name(r"D:\"), r"D:\");
    }
}
