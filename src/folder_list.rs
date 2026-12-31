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
        ARROW, Chosen, FONT, INDENT, PADDING, ROW_HEIGHT, name, picked, show_empty, show_file,
        show_filter, show_heading, show_note,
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
    /// 見える位置まで動かすPDF。探し終わるまで覚えておく。
    reveal: Option<String>,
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
            reveal: None,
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

    /// `folder`を開き、その中の`pdf`の行を見える所に出す。
    pub fn open(&mut self, history: &mut History, folder: &Path, pdf: &Path) {
        history.set_folder(Some(folder));
        self.filter.clear();
        self.rows.clear();
        self.revision = None;
        // たたんだフォルダの中にあれば、そこまで広げる。
        let above = pdf.ancestors().skip(1).take_while(|above| *above != folder);
        for above in above.filter_map(Path::to_str).map(key) {
            if history.is_collapsed(&above) {
                history.toggle_collapsed(&above);
            }
        }
        self.reveal = pdf.to_str().map(str::to_owned);
        // 同じフォルダを開き直したときも、増えたPDFを探す。
        self.active = false;
    }

    fn pick(&mut self) {
        if self.picking.is_none() {
            let notify = Arc::clone(&self.notify);
            self.picking = Some(picker::pick(move || notify()));
        }
    }

    /// 開くフォルダが替わっていたら入れ替え、前の絞り込みを消す。
    fn sync_folder(&mut self, history: &History) {
        let root = history.folder();
        let same = match (&self.folder, root) {
            (Some(folder), Some(root)) => folder.root.eq_ignore_ascii_case(root),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.folder = root.map(Folder::new);
            self.filter.clear();
            self.rows.clear();
            self.revision = None;
            self.active = false;
        }
    }

    /// 記録に合わせて開き直し、要るときだけ調べる。
    fn update(&mut self, history: &History, focused: bool, typed: bool) {
        self.sync_folder(history);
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

    /// 出して、選ばれたPDFを返す。`open`は、今見ているPDF。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        filter: Rect,
        list: Rect,
        history: &mut History,
        open: Option<&Path>,
    ) -> Option<Chosen> {
        let focused = ui.input(|input| input.focused);
        if history.folder().is_none() {
            self.update(history, focused, false);
            match show_invitation(ui, list, open) {
                Some(Change::Open(folder)) => self.open(history, &folder, open?),
                Some(Change::Pick) => self.pick(),
                Some(Change::Close) | None => {}
            }
            return None;
        }
        self.sync_folder(history);
        let (typed, entered) = show_filter(ui, filter, "folder filter", &mut self.filter);
        self.update(history, focused, typed);
        self.to_top = typed;
        let folder = self.folder.as_ref()?;

        let top = list.min.y + ROW_HEIGHT;
        let change = show_root(ui, list.with_max_y(top), &folder.root, open);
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
        // 一覧が替わるまでに動かしたら、そちらを優先する。
        let moved = ui.rect_contains_pointer(list)
            && ui.input(|input| input.smooth_scroll_delta().y != 0.0);
        if moved || !self.folder.as_ref()?.is_searching() {
            self.reveal = None;
        }
        match change {
            Some(Change::Open(folder)) => {
                self.open(history, &folder, open?);
                ui.ctx().request_repaint();
            }
            Some(Change::Pick) => self.pick(),
            Some(Change::Close) => history.set_folder(None),
            None => {}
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
    ) -> Option<Chosen> {
        let folder = self.folder.as_ref()?;
        let mut files = self.rows.iter().map(|index| &folder.items[*index]);
        let first = files.find(|item| !item.folder).filter(|_| entered);
        let mut chosen = first.map(|item| Chosen::File(item.path.clone()));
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
        let reveal = self.reveal.as_deref().and_then(|path| {
            let same = |index: &usize| folder.items[*index].path.eq_ignore_ascii_case(path);
            self.rows.iter().position(same)
        });
        if let Some(row) = reveal {
            let middle = (row as f32 + 0.5) * ROW_HEIGHT - list.height() / 2.0;
            area = area.vertical_scroll_offset(middle.max(0.0));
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
                chosen = picked(&response, path).or(chosen.take());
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

/// 開くフォルダの替え方。
enum Change {
    Open(PathBuf),
    /// 選ぶ画面を出す。
    Pick,
    /// 一覧から外す。
    Close,
}

/// まだフォルダを開いていないときの画面。`open`は、今見ているPDF。
fn show_invitation(ui: &mut egui::Ui, rect: Rect, open: Option<&Path>) -> Option<Change> {
    let size = Vec2::new((rect.width() - PADDING * 2.0).min(190.0), 30.0);
    let button = Rect::from_center_size(rect.center(), size);
    let mut change = None;
    let current = open.and_then(Path::parent);
    let text = egui::RichText::new("今のPDFのフォルダを開く").size(FONT);
    let above = button.translate(Vec2::new(0.0, -size.y - 8.0));
    let first = ui.add_enabled_ui(current.is_some(), |ui| {
        ui.put(above, egui::Button::new(text)).clicked()
    });
    if first.inner {
        change = current.map(|folder| Change::Open(folder.to_owned()));
    }
    let text = egui::RichText::new("フォルダを選ぶ").size(FONT);
    if ui.put(button, egui::Button::new(text)).clicked() {
        change = Some(Change::Pick);
    }
    let below = Rect::from_min_max(Pos2::new(rect.min.x, button.max.y), rect.max);
    let below = below.with_max_y((below.min.y + 40.0).min(rect.max.y));
    show_empty(ui, below, "ここに落としても開けます");
    change
}

/// 「変更」のメニュー。`open`は、今見ているPDF。
fn show_changes(ui: &mut egui::Ui, open: Option<&Path>) -> Option<Change> {
    /// 項目に出すフォルダ名の、最大の字数。
    const LONGEST: usize = 24;
    let mut change = None;
    // TeXのPDFは`out`に1つだけ入っていることが多いので、その上も選べるようにする。
    let current = open.and_then(Path::parent);
    let above = current.and_then(Path::parent);
    for (text, folder) in [("今のPDFのフォルダ", current), ("その1つ上", above)] {
        let label = folder.and_then(Path::to_str).map(|folder| {
            let name = name(folder);
            let short: String = name.chars().take(LONGEST).collect();
            let rest = if short.len() < name.len() { "…" } else { "" };
            format!("{text}（{short}{rest}）")
        });
        ui.add_enabled_ui(label.is_some(), |ui| {
            if menu::item(ui, label.as_deref().unwrap_or(text), "") {
                change = folder.map(|folder| Change::Open(folder.to_owned()));
            }
        });
    }
    ui.separator();
    if menu::item(ui, "ほかのフォルダを選ぶ…", "") {
        change = Some(Change::Pick);
    }
    change
}

/// 開いているフォルダの名前と、替えるボタン。
fn show_root(ui: &mut egui::Ui, rect: Rect, root: &str, open: Option<&Path>) -> Option<Change> {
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
    let replace = ui.interact(button, egui::Id::unique("folder change"), Sense::click());
    let popup = egui::Popup::menu(&replace).show(|ui| show_changes(ui, open));
    let mut result = popup.and_then(|popup| popup.inner);
    if replace.hovered() {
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

    if hot && !response.context_menu_opened() {
        show_note(&response, root);
    }
    response.context_menu(|ui| {
        menu::folder_items(ui, Path::new(root));
        ui.separator();
        if menu::item(ui, "一覧から外す（ファイルは残る）", "") {
            result = Some(Change::Close);
        }
    });
    result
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
    fn 開いたpdfまでのフォルダだけを広げる() {
        let mut history = History::default();
        for folder in [r"C:\資料", r"C:\資料\訳", r"C:\資料\訳\out", r"C:\資料\別"] {
            history.toggle_collapsed(&key(folder));
        }
        let mut list = FolderList::new(Arc::new(|| {}));
        list.filter = "別".to_owned();
        let pdf = Path::new(r"C:\資料\訳\out\main.pdf");
        list.open(&mut history, Path::new(r"C:\資料"), pdf);
        assert_eq!(history.folder(), Some(r"C:\資料"));
        assert!(!history.is_collapsed(&key(r"C:\資料\訳")));
        assert!(!history.is_collapsed(&key(r"C:\資料\訳\out")));
        assert!(history.is_collapsed(&key(r"C:\資料\別")));
        assert_eq!(list.filter, "");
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

    #[test]
    fn 別のフォルダに替えると絞り込みが消える() {
        let mut history = History::default();
        history.set_folder(Some(Path::new(r"C:\資料A")));
        let mut list = FolderList::new(Arc::new(|| {}));
        list.update(&history, false, false);
        list.filter = "統計".to_owned();

        // 同じフォルダのままなら、絞り込みは残る（大文字小文字の違いも含む）。
        history.set_folder(Some(Path::new(r"c:\資料a")));
        list.update(&history, false, false);
        assert_eq!(list.filter, "統計");

        // 別のフォルダに替えたら、そのフレームの描画時点で絞り込みが消えている。
        history.set_folder(Some(Path::new(r"C:\資料B")));
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 400.0));
        let filter = Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 36.0));
        let body = Rect::from_min_max(Pos2::new(0.0, 36.0), Pos2::new(240.0, 400.0));
        let input = egui::RawInput {
            screen_rect: Some(rect),
            focused: false,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    list.show(ui, filter, body, &mut history, None);
                });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        assert_eq!(list.filter, "");
        assert!(!texts.iter().any(|text| text == "統計"), "{texts:?}");

        // 一覧から外したときも絞り込みを消す。
        list.filter = "論文".to_owned();
        history.set_folder(None);
        list.update(&history, false, false);
        assert_eq!(list.filter, "");

        // 「サイドバーでフォルダを開く」で同じフォルダを開いたときは今までどおり消して位置を合わせる。
        history.set_folder(Some(Path::new(r"C:\資料B")));
        list.update(&history, false, false);
        list.filter = "別".to_owned();
        list.open(
            &mut history,
            Path::new(r"C:\資料B"),
            Path::new(r"C:\資料B\x.pdf"),
        );
        assert_eq!(list.filter, "");
        assert_eq!(list.reveal.as_deref(), Some(r"C:\資料B\x.pdf"));
        assert!(!list.active);
    }
}
