//! サイドバーの「フォルダ」。開いたフォルダの中のPDFを、階層のまま並べる。

use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Receiver},
};

use eframe::egui::{self, FontId, Pos2, Rect, ScrollArea, Sense, UiBuilder, Vec2};

use crate::{
    folder::{Folder, Item, LIMIT, State},
    history::History,
    menu, picker,
    sidebar::{
        ARROW, FONT, INDENT, PADDING, ROW_HEIGHT, name, show_empty, show_file, show_filter,
        show_heading, show_note,
    },
};

/// たたんだことを、履歴のフォルダと分けて記録するための印。フォルダ名には使えない文字にする。
const TREE: &str = "*tree:";

pub struct FolderList {
    filter: String,
    folder: Option<Folder>,
    /// 出す行。`folder`の`items`の番号。
    rows: Vec<usize>,
    /// `rows`を作ったときの、記録の版。
    revision: Option<u64>,
    /// 前のフレームで、この一覧が出ていて、ウィンドウも使われていたか。
    active: bool,
    /// 選ぶ画面を出している間の、返事の受け取り口。
    picking: Option<Receiver<Option<PathBuf>>>,
    /// 絞り込みの文字が変わったので、一番上から出す。
    to_top: bool,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl FolderList {
    pub fn new(notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            filter: String::new(),
            folder: None,
            rows: Vec::new(),
            revision: None,
            active: false,
            picking: None,
            to_top: false,
            notify,
        }
    }

    /// ほかの一覧が出ている。次に出したときに調べ直す。
    pub fn hidden(&mut self) {
        self.active = false;
    }

    /// 選ぶ画面で選ばれたフォルダを、記録に入れる。
    pub fn receive(&mut self, history: &mut History) {
        let Some(answer) = self.picking.as_ref().map(Receiver::try_recv) else {
            return;
        };
        match answer {
            Ok(Some(path)) => history.set_folder(Some(&path)),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Ok(None) | Err(_) => {}
        }
        self.picking = None;
    }

    fn pick(&mut self) {
        if self.picking.is_none() {
            let notify = Arc::clone(&self.notify);
            self.picking = Some(picker::pick(move || notify()));
        }
    }

    /// 記録に合わせて開き直し、要るときだけ調べる。
    fn update(&mut self, history: &History, focused: bool, typed: bool) {
        let root = history.folder();
        if self.folder.as_ref().map(|folder| folder.root.as_str()) != root {
            self.folder = root.map(Folder::new);
            self.rows.clear();
            self.revision = None;
            self.active = false;
        }
        let Some(folder) = &mut self.folder else {
            return;
        };
        if focused && !self.active {
            folder.refresh(Arc::clone(&self.notify));
        }
        self.active = focused;
        if folder.receive() || typed || self.revision != Some(history.revision()) {
            let collapsed = |path: &str| history.is_collapsed(&key(path));
            self.rows = rows(&folder.items, folder.root.len(), &self.filter, collapsed);
            self.revision = Some(history.revision());
        }
    }

    /// 出して、選ばれたPDFの場所を返す。`open`は、今見ているPDF。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        filter: Rect,
        list: Rect,
        history: &mut History,
        open: Option<&Path>,
    ) -> Option<String> {
        let focused = ui.input(|input| input.focused);
        if history.folder().is_none() {
            self.update(history, focused, false);
            if show_invitation(ui, list) {
                self.pick();
            }
            return None;
        }
        let (typed, entered) = show_filter(ui, filter, "folder filter", &mut self.filter);
        self.update(history, focused, typed);
        self.to_top = typed;
        let folder = self.folder.as_ref()?;

        let top = list.min.y + ROW_HEIGHT;
        let (change, close) = show_root(ui, list.with_max_y(top), &folder.root);
        let mut list = list.with_min_y(top);
        let note = match folder.state {
            State::Busy if !folder.items.is_empty() => Some("探しています…".to_owned()),
            State::Full => Some(format!("{}万件で止めました", LIMIT / 10_000)),
            _ => None,
        };
        if let Some(note) = note {
            let line = list.with_min_y(list.max.y - ROW_HEIGHT);
            list.max.y = line.min.y;
            let left = line.left_center() + Vec2::new(PADDING, 0.0);
            let (font, color) = (
                FontId::proportional(FONT - 1.0),
                ui.visuals().weak_text_color(),
            );
            ui.painter()
                .text(left, egui::Align2::LEFT_CENTER, note, font, color);
        }
        let chosen = if self.rows.is_empty() {
            let text = match folder.state {
                State::Busy => "探しています…",
                State::Missing => "フォルダを開けません",
                _ if folder.items.is_empty() => "PDFはありません",
                _ => "当てはまるPDFはありません",
            };
            show_empty(ui, list, text);
            None
        } else {
            self.show_rows(ui, list, history, open, entered)
        };
        if change {
            self.pick();
        }
        if close {
            history.set_folder(None);
        }
        chosen
    }

    fn show_rows(
        &self,
        ui: &mut egui::Ui,
        list: Rect,
        history: &mut History,
        open: Option<&Path>,
        entered: bool,
    ) -> Option<String> {
        let folder = self.folder.as_ref()?;
        let mut files = self.rows.iter().map(|index| &folder.items[*index]);
        let first = files.find(|item| !item.folder).filter(|_| entered);
        let mut chosen = first.map(|item| item.path.clone());
        // ほかのフォルダに替えたら、一番上から出す。
        let id = ("folder list", &folder.root);
        let mut ui = ui.new_child(UiBuilder::new().id_salt(id).max_rect(list));
        ui.shrink_clip_rect(list);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let mut area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        if self.to_top {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show_rows(&mut ui, ROW_HEIGHT, self.rows.len(), |ui, shown| {
            // 深い階層でも、文字の場所が残るようにする。
            let deepest = (ui.available_width() * 0.4 / INDENT) as usize;
            for index in &self.rows[shown] {
                let Item {
                    path,
                    depth,
                    folder,
                } = &folder.items[*index];
                let left = PADDING + INDENT * (*depth).min(deepest) as f32;
                if *folder {
                    let searching = !self.filter.trim().is_empty();
                    let collapsed = !searching && history.is_collapsed(&key(path));
                    let response = show_heading(ui, left, name(path), None, collapsed);
                    show_note(&response, path);
                    // 絞り込みの間はいつも広げて出すので、たたまない。
                    if response.clicked() && !searching {
                        history.toggle_collapsed(&key(path));
                    }
                    continue;
                }
                let selected = open.is_some_and(|open| open.as_os_str().eq_ignore_ascii_case(path));
                let response = show_file(ui, left + ARROW, path, false, selected, false);
                if response.clicked() {
                    chosen = Some(path.clone());
                }
                response.context_menu(|ui| menu::file_items(ui, Path::new(path)));
            }
        });
        chosen
    }
}

/// たたんだことを記録するときの名前。
fn key(path: &str) -> String {
    format!("{TREE}{path}")
}

/// まだフォルダを開いていないときの画面。ボタンが押されたら`true`。
fn show_invitation(ui: &mut egui::Ui, rect: Rect) -> bool {
    let size = Vec2::new((rect.width() - PADDING * 2.0).min(150.0), 30.0);
    let button = Rect::from_center_size(rect.center(), size);
    let text = egui::RichText::new("フォルダを選ぶ").size(FONT);
    let clicked = ui.put(button, egui::Button::new(text)).clicked();
    let below = Rect::from_min_max(Pos2::new(rect.min.x, button.max.y), rect.max);
    let below = below.with_max_y((below.min.y + 40.0).min(rect.max.y));
    show_empty(ui, below, "ここに落としても開けます");
    clicked
}

/// 開いているフォルダの名前と、替えるボタン。替えるか、閉じるかを返す。
fn show_root(ui: &mut egui::Ui, rect: Rect, root: &str) -> (bool, bool) {
    let visuals = ui.visuals().clone();
    let response = ui.interact(rect, egui::Id::unique("folder root"), Sense::click());
    let font = FontId::proportional(FONT - 1.0);
    let hot = response.hovered();
    let color = visuals.text_color();
    let change = ui
        .painter()
        .layout_no_wrap("変更".to_owned(), font.clone(), color);
    let width = change.size().x + PADDING * 2.0;
    let button = rect.with_min_x(rect.max.x - width);
    let clicked = ui.interact(button, egui::Id::unique("folder change"), Sense::click());
    if clicked.hovered() {
        let fill = visuals.widgets.noninteractive.bg_stroke.color;
        ui.painter().rect_filled(button.shrink(2.0), 4.0, fill);
    }
    let corner = button.center() - change.size() / 2.0;
    ui.painter().galley(corner, change, color);

    let strong = visuals.strong_text_color();
    let mut job = egui::text::LayoutJob::simple_singleline(name(root).to_owned(), font, strong);
    job.wrap.max_width = (button.min.x - rect.min.x - PADDING).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(job);
    let corner = Pos2::new(rect.min.x + PADDING, rect.center().y - text.size().y / 2.0);
    ui.painter().galley(corner, text, strong);

    let mut close = false;
    if hot && !response.context_menu_opened() {
        show_note(&response, root);
    }
    response.context_menu(|ui| {
        menu::folder_items(ui, Path::new(root));
        ui.separator();
        close = menu::item(ui, "一覧から外す（ファイルは残る）", "");
    });
    (clicked.clicked(), close)
}

/// たたんだフォルダの中を除く。絞り込むときは、当てはまるPDFと、その上のフォルダだけにする。
///
/// `skip`は、開いたフォルダの場所の長さ。その下の名前だけから探す。
fn rows(
    items: &[Item],
    skip: usize,
    filter: &str,
    is_collapsed: impl Fn(&str) -> bool,
) -> Vec<usize> {
    let filter = filter.to_lowercase();
    let words: Vec<_> = filter.split_whitespace().collect();
    let mut rows = Vec::new();
    if words.is_empty() {
        // たたんだフォルダの深さ。それより深い行は出さない。
        let mut closed = usize::MAX;
        for (index, item) in items.iter().enumerate() {
            if item.depth > closed {
                continue;
            }
            closed = usize::MAX;
            if item.folder && is_collapsed(&item.path) {
                closed = item.depth;
            }
            rows.push(index);
        }
        return rows;
    }
    // 上のフォルダと、もう出したか。
    let mut above: Vec<(usize, bool)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        above.truncate(item.depth);
        if item.folder {
            above.push((index, false));
            continue;
        }
        let shown = item.path.get(skip..).unwrap_or_default().to_lowercase();
        if words.iter().all(|word| shown.contains(word)) {
            for (folder, done) in &mut above {
                if !std::mem::replace(done, true) {
                    rows.push(*folder);
                }
            }
            rows.push(index);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        let item = |path: &str, depth, folder| Item {
            path: format!(r"C:\資料\{path}"),
            depth,
            folder,
        };
        vec![
            item("講義", 0, true),
            item(r"講義\統計", 1, true),
            item(r"講義\統計\第2回.pdf", 2, false),
            item(r"講義\まとめ.pdf", 1, false),
            item("論文", 0, true),
            item(r"論文\Main.pdf", 1, false),
            item("a.pdf", 0, false),
        ]
    }

    fn list(filter: &str, collapsed: &[&str]) -> Vec<String> {
        let items = items();
        let closed = |path: &str| collapsed.contains(&name(path));
        let rows = rows(&items, r"C:\資料".len(), filter, closed);
        let names = rows.into_iter().map(|row| name(&items[row].path));
        names.map(str::to_owned).collect()
    }

    #[test]
    fn たたんだフォルダの中だけが消える() {
        assert_eq!(list("", &[]).len(), 7);
        let expected = ["講義", "統計", "まとめ.pdf", "論文", "Main.pdf", "a.pdf"];
        assert_eq!(list("", &["統計"]), expected);
        assert_eq!(list("", &["講義", "論文"]), ["講義", "論文", "a.pdf"]);
    }

    #[test]
    fn 絞り込むとたたんだ中からも上のフォルダと一緒に出る() {
        let expected = ["講義", "統計", "第2回.pdf"];
        assert_eq!(list("第2", &["講義"]), expected);
        assert_eq!(list("講義　2回", &[]), expected);
        assert_eq!(list("main", &[]), ["論文", "Main.pdf"]);
        // 開いたフォルダ自身の名前では探さない。
        assert!(list("資料", &[]).is_empty());
    }
}
