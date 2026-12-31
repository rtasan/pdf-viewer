//! 開いたことのあるPDFの一覧と、フォルダ、目次の切り替え。一覧は、フォルダごとに新しい順で並べる。

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use eframe::egui::{self, FontId, Pos2, Rect, ScrollArea, Sense, UiBuilder, Vec2, text::LayoutJob};

use crate::{
    folder_list::FolderList,
    history::{History, Page},
    menu,
    outline::Outline,
    presence::Presence,
};

pub const ROW_HEIGHT: f32 = 24.0;
pub const FONT: f32 = 13.0;
const FOLDER_FONT: f32 = 12.0;
pub const PADDING: f32 = 10.0;
/// 一番上の、一覧の切り替えの高さ。タブの帯とそろえる。
pub const SWITCH_HEIGHT: f32 = 30.0;
/// 絞り込みの欄と、下の設定の高さ。
const FILTER_HEIGHT: f32 = 36.0;
const SETTING_HEIGHT: f32 = 32.0;
/// 一覧が始まる高さ。
pub const LIST_TOP: f32 = SWITCH_HEIGHT + FILTER_HEIGHT;
/// 左上に置く、サイドバーを開閉するボタンの幅。
pub const TOGGLE_WIDTH: f32 = 34.0;
/// 見出しの三角の幅と、フォルダの下のファイル名をさらに右へ寄せる幅。
pub const ARROW: f32 = 14.0;
pub const INDENT: f32 = 10.0;
/// ピン留めをたたんだことを、フォルダと同じ所に記録するための名前。フォルダ名には使えない文字にする。
const PINS: &str = "*pins";

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// ピン留めの見出し。たたんでいれば`true`。
    Pins(bool),
    /// ピン留めしたPDFの場所。
    Pin(String),
    /// フォルダの場所と、たたんでいるか。
    Folder(String, bool),
    /// PDFの場所。
    File(String),
}

/// 今見ているPDF。
pub struct Open<'a> {
    pub path: &'a Path,
    /// 読み終わるまでは`None`。
    pub outline: Option<&'a mut Outline>,
    /// 今読んでいるページと、その中の高さ。
    pub place: (usize, f32),
}

/// サイドバーで選ばれたもの。
#[derive(Debug, PartialEq)]
pub enum Chosen {
    /// PDFの場所。
    File(String),
    /// ドラッグし始めた、PDFの場所。
    Carried(String),
    /// 目次の見出しの番号と、横の参照用区画に出すか。
    Heading(usize, bool),
}

pub struct Sidebar {
    /// 絞り込みの欄に入っている文字。
    filter: String,
    rows: Vec<Row>,
    /// `rows`を作ったときの、記録の版。
    revision: Option<u64>,
    presence: Presence,
    focused: bool,
    /// ほかの表示の間にアプリへ戻ったので、履歴を出したときに存在を調べ直す。
    recheck: bool,
    folder: FolderList,
}

impl Sidebar {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(notify);
        let on_folder = Arc::clone(&notify);
        Self {
            filter: String::new(),
            rows: Vec::new(),
            revision: None,
            presence: Presence::new(move || notify()),
            focused: false,
            recheck: false,
            folder: FolderList::new(on_folder),
        }
    }

    /// `pdf`の入っているフォルダを、「フォルダ」の一覧で開く。
    pub fn open_folder_of(&mut self, history: &mut History, pdf: &Path) {
        if let Some(folder) = pdf.parent() {
            self.folder.open(history, folder, pdf);
        }
    }

    /// 表示して、選ばれたものを返す。`open`は、今見ているPDF。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        history: &mut History,
        open: Option<Open>,
    ) -> Option<Chosen> {
        self.presence.receive();
        self.folder.receive(history);
        ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
        let mut ui = ui.new_child(UiBuilder::new().id_salt("sidebar").max_rect(rect));
        ui.shrink_clip_rect(rect);
        let ui = &mut ui;
        let (split, setting) = (rect.min.y + SWITCH_HEIGHT, rect.max.y - SETTING_HEIGHT);
        show_switch(ui, rect.with_max_y(split), history);
        show_settings(ui, rect.with_min_y(setting), history);
        let top = rect.min.y + LIST_TOP;
        let filter = Rect::from_x_y_ranges(rect.x_range(), split..=top);
        let list = Rect::from_x_y_ranges(rect.x_range(), top..=setting);
        // ほかのアプリで消したり戻したりした後に、調べ直す。
        let focused = ui.input(|input| input.focused);
        if focused && !self.focused {
            self.recheck = true;
        }
        self.focused = focused;

        let page = history.sidebar().page;
        if page == Page::Outline {
            self.folder.hidden();
            return show_outline(ui, filter, list, open);
        }
        let open = open.map(|open| open.path);
        if page == Page::Folder {
            return self.folder.show(ui, filter, list, history, open);
        }
        self.folder.hidden();
        let (typed, entered) = show_filter(ui, filter, "sidebar filter", &mut self.filter);

        let changed = self.revision != Some(history.revision());
        if changed || typed {
            self.rows = rows(history, &self.filter);
            self.revision = Some(history.revision());
        }
        if changed || self.recheck {
            history.files().for_each(|path| self.presence.check(path));
            self.recheck = false;
        }

        let searching = !self.filter.trim().is_empty();
        if self.rows.is_empty() {
            let text = if searching {
                "当てはまるPDFはありません"
            } else {
                "開いたPDFがここに並びます"
            };
            show_empty(ui, list, text);
            return None;
        }
        let mut ui = ui.new_child(UiBuilder::new().id_salt("list").max_rect(list));
        ui.shrink_clip_rect(list);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let first = self.rows.iter().find_map(|row| match row {
            Row::Pin(path) | Row::File(path) => Some(path),
            Row::Pins(_) | Row::Folder(..) => None,
        });
        let mut chosen = first.filter(|_| entered).cloned().map(Chosen::File);
        let area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        area.show_rows(&mut ui, ROW_HEIGHT, self.rows.len(), |ui, shown| {
            for index in shown {
                let row = &self.rows[index];
                let path = match row {
                    Row::Pins(collapsed) => {
                        // 絞り込みの間はいつも広げて出すので、たたまない。
                        if show_heading(ui, PADDING, "ピン留め", None, *collapsed).clicked()
                            && !searching
                        {
                            history.toggle_collapsed(PINS);
                        }
                        continue;
                    }
                    Row::Folder(path, collapsed) => {
                        let parent = Path::new(path).parent().and_then(Path::to_str);
                        let note = parent.map(name);
                        let response = show_heading(ui, PADDING, name(path), note, *collapsed);
                        show_note(&response, path);
                        // 絞り込みの間はいつも広げて出すので、たたまない。
                        if response.clicked() && !searching {
                            history.toggle_collapsed(path);
                        }
                        continue;
                    }
                    Row::Pin(path) | Row::File(path) => path,
                };
                let pinned = matches!(row, Row::Pin(_));
                let selected = open.is_some_and(|open| open.as_os_str().eq_ignore_ascii_case(path));
                let missing = self.presence.is_missing(path);
                let response = show_file(
                    ui,
                    PADDING + ARROW + INDENT,
                    path,
                    pinned,
                    selected,
                    missing,
                );
                chosen = picked(&response, path).or(chosen.take());
                response.context_menu(|ui| show_menu(ui, history, path, pinned));
            }
        });
        chosen
    }
}

/// 出す一覧を切り替える。
fn show_switch(ui: &mut egui::Ui, rect: Rect, history: &mut History) {
    let mut state = history.sidebar();
    let visuals = ui.visuals().clone();
    let mut left = rect.min.x + TOGGLE_WIDTH;
    let pages = [
        ("履歴", Page::History),
        ("フォルダ", Page::Folder),
        ("目次", Page::Outline),
    ];
    for (text, page) in pages {
        let active = state.page == page;
        let color = if active {
            visuals.strong_text_color()
        } else {
            visuals.weak_text_color()
        };
        let font = FontId::proportional(FONT);
        let text = ui.painter().layout_no_wrap(text.to_owned(), font, color);
        let width = text.size().x + PADDING * 2.0;
        let button = Rect::from_x_y_ranges(left..=left + width, rect.y_range());
        left += width;
        let id = egui::Id::unique(("sidebar switch", page));
        let response = ui.interact(button, id, Sense::click());
        if active {
            let line = button.shrink2(Vec2::new(PADDING, 0.0));
            let line = line.with_min_y(line.max.y - 2.0);
            let accent = visuals.selection.bg_fill;
            ui.painter().rect_filled(line, 0.0, accent);
        } else if response.hovered() {
            let fill = visuals.widgets.noninteractive.bg_stroke.color;
            ui.painter()
                .rect_filled(button.shrink2(Vec2::new(2.0, 4.0)), 4.0, fill);
        }
        let corner = button.center() - text.size() / 2.0;
        ui.painter().galley(corner, text, color);
        if response.clicked() && !active {
            state.page = page;
            history.set_sidebar(state);
            ui.ctx().request_repaint();
        }
    }
}

fn show_outline(ui: &mut egui::Ui, filter: Rect, list: Rect, open: Option<Open>) -> Option<Chosen> {
    let Some(open) = open else {
        show_empty(ui, list, "開いているPDFはありません");
        return None;
    };
    // 読んでいる間は、何も出さずに待つ。
    let outline = open.outline?;
    let (typed, entered) = show_filter(ui, filter, "outline filter", outline.filter());
    if typed {
        outline.filtered();
    }
    let first = outline.first().filter(|_| entered);
    ui.push_id(open.path, |ui| outline.show(ui, list, open.place))
        .inner
        .or(first)
}

/// 絞り込みの欄を出す。文字が変わったかと、`Enter`が押されたかを返す。
pub fn show_filter(ui: &mut egui::Ui, rect: Rect, id: &str, filter: &mut String) -> (bool, bool) {
    let edit = egui::TextEdit::singleline(filter)
        .id(egui::Id::unique(id))
        .hint_text("絞り込み")
        .font(FontId::proportional(FONT))
        .align(egui::Align2::LEFT_CENTER);
    let response = ui.put(rect.shrink2(Vec2::new(PADDING, 5.0)), edit);
    let (enter, escape) = ui.input(|input| {
        let pressed = |key| input.key_pressed(key);
        (pressed(egui::Key::Enter), pressed(egui::Key::Escape))
    });
    let left = response.lost_focus();
    let cleared = left && escape && !filter.is_empty();
    if cleared {
        filter.clear();
    }
    let entered = left && enter && !filter.trim().is_empty();
    (response.changed() || cleared, entered)
}

/// 一覧の代わりに出す説明。
pub fn show_empty(ui: &mut egui::Ui, rect: Rect, text: &str) {
    let mut ui = ui.new_child(UiBuilder::new().id_salt("empty").max_rect(rect));
    let text = egui::RichText::new(text).size(FONT).weak();
    ui.centered_and_justified(|ui| ui.label(text));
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
    // 絞り込みで見つかったものは、たたんだフォルダの中でも出す。
    let collapsed = |folder| words.is_empty() && history.is_collapsed(folder);
    let pins = pinned.into_iter().filter(|file| matches(file, &words));
    let mut rows: Vec<_> = pins.map(|file| Row::Pin(file.to_owned())).collect();
    if !rows.is_empty() {
        if collapsed(PINS) {
            rows.clear();
        }
        rows.insert(0, Row::Pins(collapsed(PINS)));
    }
    for (folder, files) in folders {
        let collapsed = collapsed(folder);
        rows.push(Row::Folder(folder.to_owned(), collapsed));
        if !collapsed {
            rows.extend(files.into_iter().map(|file| Row::File(file.to_owned())));
        }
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
pub fn name(path: &str) -> &str {
    let name = Path::new(path).file_name();
    name.and_then(|name| name.to_str()).unwrap_or(path)
}

/// 1行分の場所を取り、入りきらない文字は末尾を省いて出す。省いたかも返す。
pub fn show_row(
    ui: &mut egui::Ui,
    left: f32,
    sense: Sense,
    job: LayoutJob,
) -> (egui::Response, bool) {
    let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let mut job = job;
    job.wrap.max_width = (rect.width() - left - PADDING).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(job);
    let top = rect.center().y - text.size().y / 2.0;
    let color = ui.visuals().text_color();
    let elided = text.elided;
    ui.painter()
        .galley(Pos2::new(rect.min.x + left, top), text, color);
    (response, elided)
}

/// 右向きの山形。広げているときは下に向ける。
pub fn show_arrow(ui: &egui::Ui, center: Pos2, collapsed: bool) {
    let arrow = [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)];
    let arrow = arrow.map(|(x, y)| {
        let (x, y) = if collapsed { (x, y) } else { (y, x) };
        center + Vec2::new(x, y)
    });
    let stroke = egui::Stroke::new(1.0, ui.visuals().text_color());
    ui.painter().line(arrow.to_vec(), stroke);
}

/// 見出し。`note`は横に薄く出す。`out`のような同じ名前のフォルダが並んでも見分けるため。
pub fn show_heading(
    ui: &mut egui::Ui,
    left: f32,
    text: &str,
    note: Option<&str>,
    collapsed: bool,
) -> egui::Response {
    let visuals = ui.visuals().clone();
    let format = |size, color| egui::TextFormat::simple(FontId::proportional(size), color);
    let mut job = LayoutJob::default();
    let strong = format(FOLDER_FONT, visuals.strong_text_color());
    job.append(text, 0.0, strong);
    if let Some(note) = note {
        let weak = format(FOLDER_FONT - 1.0, visuals.weak_text_color());
        job.append(note, 8.0, weak);
    }
    let background = ui.painter().add(egui::Shape::Noop);
    let (response, _) = show_row(ui, left + ARROW, Sense::click(), job);
    if response.hovered() {
        let fill = visuals.widgets.noninteractive.bg_stroke.color;
        let shape = egui::Shape::rect_filled(response.rect, 0.0, fill);
        ui.painter().set(background, shape);
    }
    let center = response.rect.left_center() + Vec2::new(left + 3.0, 0.0);
    show_arrow(ui, center, collapsed);
    response
}

/// サイドバーを開閉するボタン。クリックされたら`true`。
pub fn show_toggle(ui: &mut egui::Ui, rect: Rect, shown: bool) -> bool {
    let id = egui::Id::unique("sidebar toggle");
    let response = ui.interact(rect, id, Sense::click());
    let visuals = ui.visuals();
    if response.hovered() {
        let fill = visuals.widgets.noninteractive.bg_stroke.color;
        ui.painter().rect_filled(rect.shrink(4.0), 4.0, fill);
    }
    let color = visuals.text_color();
    let frame = Rect::from_center_size(rect.center(), Vec2::new(15.0, 12.0));
    let stroke = egui::Stroke::new(1.0, color);
    ui.painter()
        .rect_stroke(frame, 2.0, stroke, egui::StrokeKind::Inside);
    let split = frame.min.x + 5.0;
    if shown {
        ui.painter()
            .rect_filled(frame.with_max_x(split), 2.0, color);
    } else {
        ui.painter().vline(split, frame.y_range(), stroke);
    }
    let text = if shown {
        "サイドバーを閉じる（Ctrl+B）"
    } else {
        "サイドバーを開く（Ctrl+B）"
    };
    response.on_hover_text(text).clicked()
}

/// PDFの行。`left`は文字の左端。`with_folder`なら、フォルダの名前も横に薄く出す。
pub fn show_file(
    ui: &mut egui::Ui,
    left: f32,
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
    // 指でなぞったときは、一覧のスクロールに任せる。指は、触れる前には位置がない。
    let touch = ui.input(|input| {
        input.has_touch_screen() && (input.any_touches() || input.pointer.latest_pos().is_none())
    });
    let sense = if touch {
        Sense::click()
    } else {
        Sense::click_and_drag()
    };
    let (response, _) = show_row(ui, left, sense, job);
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
    if !response.context_menu_opened() && !response.dragged() {
        let note = if missing {
            format!("{path}\n見つかりません")
        } else {
            path.to_owned()
        };
        show_note(&response, &note);
    }
    response
}

/// PDFの行への操作で、選ばれたもの。
pub fn picked(response: &egui::Response, path: &str) -> Option<Chosen> {
    if response.clicked() {
        Some(Chosen::File(path.to_owned()))
    } else if response.drag_started_by(egui::PointerButton::Primary) {
        Some(Chosen::Carried(path.to_owned()))
    } else {
        None
    }
}

/// 右クリックのメニュー。
fn show_menu(ui: &mut egui::Ui, history: &mut History, path: &str, pinned: bool) {
    let pin = if pinned {
        "ピン留めを外す"
    } else {
        "ピン留めする"
    };
    if menu::item(ui, pin, "") {
        history.set_pinned(Path::new(path), !pinned);
    }
    if menu::item(ui, "履歴から削除（ファイルは残る）", "") {
        history.remove(Path::new(path));
    }
    ui.separator();
    menu::file_items(ui, Path::new(path));
}

/// 一番下の「設定」。押すと、項目を上に出す。
fn show_settings(ui: &mut egui::Ui, rect: Rect, history: &mut History) {
    let visuals = ui.visuals().clone();
    let line = visuals.widgets.noninteractive.bg_stroke;
    let response = ui.interact(rect, egui::Id::unique("settings"), Sense::click());
    let popup = egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if response.hovered() || popup.is_open() {
        ui.painter().rect_filled(rect, 0.0, line.color);
    }
    ui.painter().hline(rect.x_range(), rect.min.y, line);
    let left = rect.left_center() + Vec2::new(PADDING, 0.0);
    let font = FontId::proportional(FOLDER_FONT);
    let color = visuals.text_color();
    ui.painter()
        .text(left, egui::Align2::LEFT_CENTER, "設定", font, color);
    popup.show(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        let mut check = |text, mut on: bool| {
            let text = egui::RichText::new(text).size(FONT);
            ui.checkbox(&mut on, text).changed().then_some(on)
        };
        if let Some(on) = check(
            "起動したとき、前回のタブと分割を復元する",
            history.restores(),
        ) {
            history.set_restores(on);
        }
        if let Some(on) = check("リンクに触れたら、参照先を小窓に出す", history.peeks())
        {
            history.set_peeks(on);
        }
        if let Some(on) = check("横に出した参照先を、リンクと線でつなぐ", history.ties())
        {
            history.set_ties(on);
        }
        if let Some(on) = check("リンクを枠で囲む", history.frames()) {
            history.set_frames(on);
        }
        let text = "スクロールバーに乗せたら、ページの縮小版を出す";
        if let Some(on) = check(text, history.overviews()) {
            history.set_overviews(on);
        }
    });
}

/// 触れている行の説明。下の行を隠さないように、右側に出す。
pub fn show_note(response: &egui::Response, text: &str) {
    let mut tooltip = egui::Tooltip::for_enabled(response);
    tooltip.popup = tooltip.popup.align(egui::RectAlign::RIGHT);
    tooltip.show(|ui| ui.label(text));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 新しい順の`files`を記録し、`pins`をピン留めした一覧。
    fn list(files: &[&str], pins: &[&str], filter: &str) -> Vec<String> {
        describe(&record(files, pins), filter)
    }

    fn record(files: &[&str], pins: &[&str]) -> History {
        let mut history = History::default();
        files
            .iter()
            .rev()
            .for_each(|f| history.opened(Path::new(f)));
        pins.iter()
            .for_each(|f| history.set_pinned(Path::new(f), true));
        history
    }

    /// たたんだ見出しには`+`を付ける。
    fn describe(history: &History, filter: &str) -> Vec<String> {
        let mark = |collapsed| if collapsed { "+" } else { "" };
        let text = |row: Row| match row {
            Row::Pins(collapsed) => format!("[ピン留め]{}", mark(collapsed)),
            Row::Pin(path) => format!("*{path}"),
            Row::Folder(path, collapsed) => format!("[{path}]{}", mark(collapsed)),
            Row::File(path) => path,
        };
        rows(history, filter).into_iter().map(text).collect()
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
    fn たたんだフォルダの中は絞り込んだときだけ出る() {
        let mut history = record(&FILES, &[r"D:\3.pdf"]);
        history.toggle_collapsed(r"c:\B");
        history.toggle_collapsed(PINS);
        let expected = [
            "[ピン留め]+",
            r"[C:\b]+",
            r"[C:\a]",
            r"C:\a\1.pdf",
            r"C:\a\0.pdf",
        ];
        assert_eq!(describe(&history, ""), expected);
        assert_eq!(describe(&history, "2"), [r"[C:\b]", r"C:\b\2.pdf"]);
        assert_eq!(describe(&history, "3"), ["[ピン留め]", r"*D:\3.pdf"]);
        history.toggle_collapsed(r"C:\b");
        assert_eq!(describe(&history, "").len(), 7);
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

    struct Stage {
        ctx: egui::Context,
        sidebar: Sidebar,
        history: History,
        time: f64,
    }

    impl Stage {
        fn new(history: History, notify: impl Fn() + Send + Sync + 'static) -> Self {
            Self {
                ctx: egui::Context::default(),
                sidebar: Sidebar::new(notify),
                history,
                time: 0.0,
            }
        }

        fn frame(&mut self, focused: bool, events: Vec<egui::Event>) -> Vec<String> {
            self.time += 0.1;
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 400.0));
            let input = egui::RawInput {
                screen_rect: Some(rect),
                time: Some(self.time),
                focused,
                events,
                ..Default::default()
            };
            let (sidebar, history) = (&mut self.sidebar, &mut self.history);
            let mut output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        sidebar.show(ui, rect, history, None);
                    });
            });
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_texts(&clipped.shape, &mut texts);
            }
            texts
        }

        fn click_row(&mut self, row: usize) {
            let pos = Pos2::new(80.0, LIST_TOP + ROW_HEIGHT * (row as f32 + 0.5));
            let button = |pressed| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            self.frame(true, vec![egui::Event::PointerMoved(pos)]);
            self.frame(true, button(true));
            self.frame(true, button(false));
            self.frame(true, Vec::new());
        }
    }

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_texts(shape, out);
                }
            }
            _ => {}
        }
    }

    struct TempFile(std::path::PathBuf);

    impl Drop for TempFile {
        fn drop(&mut self) {
            _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn 空白だけの絞り込みは絞り込んでいないときと同じ() {
        let mut history = record(&FILES, &[r"D:\3.pdf"]);
        history.toggle_collapsed(r"c:\B");
        history.toggle_collapsed(PINS);
        assert_eq!(describe(&history, " "), describe(&history, ""));
        assert_eq!(describe(&history, "　\t "), describe(&history, ""));

        let mut stage = Stage::new(record(&FILES, &[r"D:\3.pdf"]), || {});
        stage.sidebar.filter = " 　".to_owned();
        stage.frame(true, Vec::new());
        // 0: [ピン留め], 1: *D:\3.pdf, 2: [C:\b]
        stage.click_row(2);
        assert!(stage.history.is_collapsed(r"C:\b"));
        stage.click_row(0);
        assert!(stage.history.is_collapsed(PINS));

        let mut empty = Stage::new(History::default(), || {});
        empty.sidebar.filter = " ".to_owned();
        let texts = empty.frame(true, Vec::new());
        assert!(
            texts.iter().any(|text| text == "開いたPDFがここに並びます"),
            "{texts:?}"
        );
    }

    #[test]
    fn 絞り込み中はピン留めの開閉が変わらない() {
        for initially_collapsed in [false, true] {
            let mut history = record(&FILES, &[r"D:\3.pdf"]);
            if initially_collapsed {
                history.toggle_collapsed(PINS);
            }
            let mut stage = Stage::new(history, || {});
            stage.sidebar.filter = "3".to_owned();
            stage.frame(true, Vec::new());
            // 0: [ピン留め], 1: *D:\3.pdf
            stage.click_row(0);
            assert_eq!(stage.history.is_collapsed(PINS), initially_collapsed);
        }
    }

    #[test]
    fn ほかの表示の間にアプリへ戻っても履歴に切り替えると存在を調べ直す() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };

        for (index, other) in [Page::Folder, Page::Outline].into_iter().enumerate() {
            let name = format!("pdf-viewer-sidebar-{}-{index}.pdf", std::process::id());
            let file = TempFile(std::env::temp_dir().join(name));
            std::fs::write(&file.0, "").unwrap();
            let path = file.0.to_str().unwrap();

            let mut history = History::default();
            history.opened(&file.0);
            let (tx, rx) = mpsc::channel();
            let mut stage = Stage::new(history, move || {
                _ = tx.send(());
            });

            stage.frame(true, Vec::new());
            assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
            stage.frame(true, Vec::new());
            assert!(!stage.sidebar.presence.is_missing(path));
            while rx.try_recv().is_ok() {}

            let mut state = stage.history.sidebar();
            state.page = other;
            stage.history.set_sidebar(state);
            stage.frame(true, Vec::new());
            // ほかの表示のまま別アプリへ移り、ファイルを消してから戻る。
            stage.frame(false, Vec::new());
            std::fs::remove_file(&file.0).unwrap();
            stage.frame(true, Vec::new());

            state.page = Page::History;
            stage.history.set_sidebar(state);
            stage.frame(true, Vec::new());
            let start = Instant::now();
            while !stage.sidebar.presence.is_missing(path)
                && start.elapsed() < Duration::from_secs(1)
            {
                _ = rx.recv_timeout(Duration::from_millis(50));
                stage.frame(true, Vec::new());
            }
            assert!(
                stage.sidebar.presence.is_missing(path),
                "{other:?}から戻った後に調べ直していない"
            );
        }
    }
}
