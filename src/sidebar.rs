//! 開いたことのあるPDFの一覧。フォルダごとに、新しい順で並べる。

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use eframe::egui::{self, FontId, Pos2, Rect, ScrollArea, Sense, UiBuilder, Vec2, text::LayoutJob};

use crate::{history::History, presence::Presence};

const ROW_HEIGHT: f32 = 24.0;
const FONT: f32 = 13.0;
const FOLDER_FONT: f32 = 12.0;
const PADDING: f32 = 10.0;
/// 上の絞り込みの欄と、下の設定の高さ。
pub const FILTER_HEIGHT: f32 = 38.0;
const SETTING_HEIGHT: f32 = 32.0;
/// フォルダの下のファイル名を、どれだけ右へ寄せるか。
const INDENT: f32 = 12.0;

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// ピン留めの見出し。
    Pins,
    /// ピン留めしたPDFの場所。
    Pin(String),
    /// フォルダの場所。
    Folder(String),
    /// PDFの場所。
    File(String),
}

pub struct Sidebar {
    /// 絞り込みの欄に入っている文字。
    filter: String,
    rows: Vec<Row>,
    /// `rows`を作ったときの、記録の版。
    revision: Option<u64>,
    presence: Presence,
    focused: bool,
}

impl Sidebar {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            filter: String::new(),
            rows: Vec::new(),
            revision: None,
            presence: Presence::new(notify),
            focused: false,
        }
    }

    /// 表示して、選ばれたPDFの場所を返す。`open`は、今見ているPDF。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        history: &mut History,
        open: Option<&Path>,
    ) -> Option<String> {
        self.presence.receive();
        ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
        let mut ui = ui.new_child(UiBuilder::new().id_salt("sidebar").max_rect(rect));
        ui.shrink_clip_rect(rect);
        let ui = &mut ui;
        let list = Rect::from_min_max(
            rect.min + Vec2::new(0.0, FILTER_HEIGHT),
            rect.max - Vec2::new(0.0, SETTING_HEIGHT),
        );
        let (typed, entered) = self.show_filter(ui, rect.with_max_y(list.min.y));
        show_setting(ui, rect.with_min_y(list.max.y), history);

        let changed = self.revision != Some(history.revision());
        if changed || typed {
            self.rows = rows(history, &self.filter);
            self.revision = Some(history.revision());
        }
        // ほかのアプリで消したり戻したりした後に、調べ直す。
        let focused = ui.input(|input| input.focused);
        if changed || (focused && !self.focused) {
            history.files().for_each(|path| self.presence.check(path));
        }
        self.focused = focused;

        let mut ui = ui.new_child(UiBuilder::new().id_salt("list").max_rect(list));
        ui.shrink_clip_rect(list);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if self.rows.is_empty() {
            let text = if self.filter.is_empty() {
                "開いたPDFがここに並びます"
            } else {
                "当てはまるPDFはありません"
            };
            let text = egui::RichText::new(text).size(FONT).weak();
            ui.centered_and_justified(|ui| ui.label(text));
            return None;
        }
        let first = self.rows.iter().find_map(|row| match row {
            Row::Pin(path) | Row::File(path) => Some(path),
            Row::Pins | Row::Folder(_) => None,
        });
        let mut chosen = first.filter(|_| entered).cloned();
        let area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        area.show_rows(&mut ui, ROW_HEIGHT, self.rows.len(), |ui, shown| {
            for index in shown {
                let row = &self.rows[index];
                let path = match row {
                    Row::Pins => {
                        show_heading(ui, "ピン留め", None);
                        continue;
                    }
                    Row::Folder(path) => {
                        let parent = Path::new(path).parent().and_then(Path::to_str);
                        let response = show_heading(ui, name(path), parent.map(name));
                        show_note(&response, path);
                        continue;
                    }
                    Row::Pin(path) | Row::File(path) => path,
                };
                let pinned = matches!(row, Row::Pin(_));
                let selected = open.is_some_and(|open| open.as_os_str().eq_ignore_ascii_case(path));
                let missing = self.presence.is_missing(path);
                let response = show_file(ui, path, pinned, selected, missing);
                if response.clicked() {
                    chosen = Some(path.clone());
                }
                response.context_menu(|ui| show_menu(ui, history, path, pinned));
            }
        });
        chosen
    }

    /// 絞り込みの欄を出す。文字が変わったかと、`Enter`が押されたかを返す。
    fn show_filter(&mut self, ui: &mut egui::Ui, rect: Rect) -> (bool, bool) {
        let edit = egui::TextEdit::singleline(&mut self.filter)
            .id(egui::Id::unique("sidebar filter"))
            .hint_text("絞り込み")
            .font(FontId::proportional(FONT))
            .align(egui::Align2::LEFT_CENTER);
        let response = ui.put(rect.shrink2(Vec2::new(PADDING, 6.0)), edit);
        let (enter, escape) = ui.input(|input| {
            let pressed = |key| input.key_pressed(key);
            (pressed(egui::Key::Enter), pressed(egui::Key::Escape))
        });
        let left = response.lost_focus();
        let cleared = left && escape && !self.filter.is_empty();
        if cleared {
            self.filter.clear();
        }
        let entered = left && enter && !self.filter.trim().is_empty();
        (response.changed() || cleared, entered)
    }
}

/// ピン留めを上に、残りをフォルダごとにまとめる。フォルダは、中のPDFを最後に開いた順に並べる。
fn rows(history: &History, filter: &str) -> Vec<Row> {
    let filter = filter.to_lowercase();
    let words: Vec<_> = filter.split_whitespace().collect();
    let pinned = history.pinned();
    let is_pinned: HashSet<_> = pinned.iter().copied().collect();
    let files = history.files().filter(|file| !is_pinned.contains(file));
    let files = files.filter(|file| matches(file, &words));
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
    let pins = pinned.into_iter().filter(|file| matches(file, &words));
    let mut rows: Vec<_> = pins.map(|file| Row::Pin(file.to_owned())).collect();
    if !rows.is_empty() {
        rows.insert(0, Row::Pins);
    }
    for (folder, files) in folders {
        rows.push(Row::Folder(folder.to_owned()));
        rows.extend(files.into_iter().map(|file| Row::File(file.to_owned())));
    }
    rows
}

/// 画面に出る名前（ファイル、フォルダ、その親）に、`words`がすべて含まれるか。
fn matches(file: &str, words: &[&str]) -> bool {
    let shown = Path::new(file).ancestors().take(3);
    let shown = shown.filter_map(|part| part.file_name()?.to_str());
    let shown: Vec<_> = shown.map(str::to_lowercase).collect();
    let has = |word: &&str| shown.iter().any(|name| name.contains(word));
    words.iter().all(has)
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

/// 見出し。`note`は横に薄く出す。`out`のような同じ名前のフォルダが並んでも見分けるため。
fn show_heading(ui: &mut egui::Ui, text: &str, note: Option<&str>) -> egui::Response {
    let visuals = ui.visuals();
    let format = |size, color| egui::TextFormat::simple(FontId::proportional(size), color);
    let mut job = LayoutJob::default();
    let strong = format(FOLDER_FONT, visuals.strong_text_color());
    job.append(text, 0.0, strong);
    if let Some(note) = note {
        let weak = format(FOLDER_FONT - 1.0, visuals.weak_text_color());
        job.append(note, 8.0, weak);
    }
    show_row(ui, PADDING, Sense::hover(), job)
}

/// PDFの行。`with_folder`なら、フォルダの名前も横に薄く出す。
fn show_file(
    ui: &mut egui::Ui,
    path: &str,
    with_folder: bool,
    selected: bool,
    missing: bool,
) -> egui::Response {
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
    let font = FontId::proportional(FONT);
    let mut job = LayoutJob::simple_singleline(name(path).to_owned(), font, color);
    let folder = Path::new(path).parent().and_then(Path::to_str);
    if let Some(folder) = folder.filter(|_| with_folder) {
        let font = FontId::proportional(FOLDER_FONT - 1.0);
        let weak = egui::TextFormat::simple(font, visuals.weak_text_color());
        job.append(name(folder), 8.0, weak);
    }
    let response = show_row(ui, PADDING + INDENT, Sense::click(), job);
    let fill = if selected {
        Some(visuals.widgets.inactive.bg_fill)
    } else if response.hovered() || response.context_menu_opened() {
        Some(visuals.widgets.noninteractive.bg_stroke.color)
    } else {
        None
    };
    if let Some(fill) = fill {
        let shape = egui::Shape::rect_filled(response.rect, 0.0, fill);
        ui.painter().set(background, shape);
    }
    if !response.context_menu_opened() {
        let note = if missing {
            format!("{path}\n見つかりません")
        } else {
            path.to_owned()
        };
        show_note(&response, &note);
    }
    response
}

/// 右クリックのメニュー。
fn show_menu(ui: &mut egui::Ui, history: &mut History, path: &str, pinned: bool) {
    let pin = if pinned {
        "ピン留めを外す"
    } else {
        "ピン留めする"
    };
    if ui.button(pin).clicked() {
        history.set_pinned(Path::new(path), !pinned);
    }
    if ui.button("履歴から削除（ファイルは残る）").clicked() {
        history.remove(Path::new(path));
    }
}

fn show_setting(ui: &mut egui::Ui, rect: Rect, history: &mut History) {
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().hline(rect.x_range(), rect.min.y, line);
    let rect = rect.shrink2(Vec2::new(PADDING, 0.0));
    let mut ui = ui.new_child(
        UiBuilder::new()
            .id_salt("setting")
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let mut restore = history.restores();
    let text = egui::RichText::new("前回のタブと分割を復元").size(FOLDER_FONT);
    if ui.checkbox(&mut restore, text).changed() {
        history.set_restores(restore);
    }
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

    /// 新しい順の`files`を記録し、`pins`をピン留めした一覧。
    fn list(files: &[&str], pins: &[&str], filter: &str) -> Vec<String> {
        let mut history = History::default();
        files
            .iter()
            .rev()
            .for_each(|f| history.opened(Path::new(f)));
        pins.iter()
            .for_each(|f| history.set_pinned(Path::new(f), true));
        let text = |row: Row| match row {
            Row::Pins => "[ピン留め]".to_owned(),
            Row::Pin(path) => format!("*{path}"),
            Row::Folder(path) => format!("[{path}]"),
            Row::File(path) => path,
        };
        rows(&history, filter).into_iter().map(text).collect()
    }

    const FILES: [&str; 5] = [
        r"C:\b\2.pdf",
        r"C:\a\1.pdf",
        r"c:\B\1.pdf",
        r"D:\3.pdf",
        r"C:\a\0.pdf",
    ];

    #[test]
    fn フォルダもファイルも新しい順に並ぶ() {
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
        assert_eq!(list(&FILES, &[], ""), expected);
        assert_eq!(name(r"C:\a\1.pdf"), "1.pdf");
        assert_eq!(name(r"D:\"), r"D:\");
    }

    #[test]
    fn ピン留めは一番上にまとまりフォルダには出ない() {
        let expected = [
            "[ピン留め]",
            r"*D:\3.pdf",
            r"*C:\b\2.pdf",
            r"[C:\a]",
            r"C:\a\1.pdf",
            r"C:\a\0.pdf",
            r"[c:\B]",
            r"c:\B\1.pdf",
        ];
        assert_eq!(list(&FILES, &[r"D:\3.pdf", r"C:\b\2.pdf"], ""), expected);
    }

    #[test]
    fn ファイル名とフォルダ名で絞り込める() {
        let files = [
            r"C:\利用者\研究\論文\main.pdf",
            r"C:\利用者\講義\統計学\第3回 回帰分析.pdf",
            r"C:\利用者\講義\統計学\Report.pdf",
        ];
        let find = |filter: &str| {
            let rows = list(&files, &[files[2]], filter);
            let files = rows.into_iter().filter(|row| !row.starts_with('['));
            files.map(|row| name(&row).to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(find("回帰"), ["第3回 回帰分析.pdf"]);
        assert_eq!(find("report"), ["Report.pdf"]);
        assert_eq!(find("研究"), ["main.pdf"]);
        // 空白で区切ると、すべてを含むものだけになる。全角の空白でもよい。
        assert_eq!(find("統計　第3"), ["第3回 回帰分析.pdf"]);
        assert_eq!(find(" 講義 "), ["Report.pdf", "第3回 回帰分析.pdf"]);
        // 画面に出ていない上のフォルダでは探さない。
        assert!(find("利用者").is_empty());
    }
}
