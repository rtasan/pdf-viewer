//! ウィンドウの中身。タブの帯、区画の分割、ドラッグを受け持ち、開いているPDFを管理する。

use std::{
    collections::HashMap,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Modifiers, Pos2, Rect, ScrollArea, Sense,
    Stroke, UiBuilder, Vec2, scroll_area::ScrollBarVisibility, text::LayoutJob,
};

use crate::{
    folder::is_pdf,
    history::{History, Page, Spot, Tab},
    menu,
    outline::Outline,
    panes::{GroupId, Panes, Side, TabId, drop_side, half},
    pdfium::{PageSize, Trouble},
    peek::Goal,
    renderer::{Ask, DocId, Event, Job, ReferenceRequest, Renderer},
    sidebar::{self, Chosen, Open, SWITCH_HEIGHT, Sidebar, TOGGLE_WIDTH, show_toggle},
    target::{Area, Spotlight},
    tie::{self, End},
    trail::Trail,
    viewer::{Copied, UPLOAD_PIXELS_PER_FRAME, Viewer, owner},
    web,
};

const TAB_HEIGHT: f32 = 30.0;
const TAB_MAX_WIDTH: f32 = 240.0;
const TAB_FONT: f32 = 13.0;
const CLOSE_SIZE: f32 = 18.0;
/// 境目の線の太さと、つかめる幅。
const SASH: f32 = 1.0;
const SASH_GRAB: f32 = 7.0;
/// サイドバーの最小の幅と、ウィンドウの幅に対する最大の割合。
const SIDEBAR_MIN: f32 = 120.0;
const SIDEBAR_MAX_PART: f32 = 0.6;
/// ページの外側の色。
pub const BACKGROUND: Color32 = Color32::from_gray(0x50);
/// 閉じたタブを覚えておく数。
const MAX_CLOSED: usize = 20;

/// 開いているPDF。何枚のタブで見ていても1つだけ持つ。
struct Document {
    path: PathBuf,
    /// 描画スレッドに読み込みを頼んだか。復元したタブは、表に出るまで読まない。
    loading: bool,
    /// 読めたら、開いた日時を記録するか。復元や読み直しでは記録しない。
    opening: bool,
    /// 読み終わるまでは`None`。
    sizes: Option<Result<Arc<[PageSize]>, Trouble>>,
    /// 最後に記録した場所。
    place: Option<Spot>,
    /// 目次。サイドバーに出すときに読む。
    outline: Option<Outline>,
    /// 目次を頼んだか。読み直したら、もう一度頼む。
    outlining: bool,
}

enum Action {
    Activate(TabId),
    Close(TabId),
    /// 同じ区画の、ほかのタブを閉じる。
    CloseOthers(TabId),
    Reopen,
    /// PDFのフォルダを、サイドバーの一覧で開く。
    Folder(TabId),
    Drag(TabId),
    /// 参照用のタブを、普通のタブにする。
    Keep,
}

/// ドラッグ中のものを落とす場所。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    /// タブの帯の、何番目か。
    Bar(GroupId, usize),
    /// 区画の中央。
    Center(GroupId),
    /// 区画の端。隣に新しい区画を作る。
    Edge(GroupId, Side),
}

/// 画面に出ている1つの区画。
struct Place {
    group: GroupId,
    bar: Rect,
    body: Rect,
    /// タブの帯の中の、各タブの場所。
    tabs: Vec<Rect>,
}

/// 参照用区画に出した参照先と、押したリンクのつながり。
struct Tie {
    from: TabId,
    /// 押したリンクの、ページと範囲。
    link: (usize, Area),
    /// 参照用区画のタブと、そこに出した参照先。
    tab: TabId,
    goal: Goal,
    /// 参照先の範囲。推定が終わるまでは`None`。
    spotlight: Option<Spotlight>,
}

#[derive(Clone, Copy)]
enum Reference {
    Temporary(TabId),
    /// 元からあったタブと、参照を出す前に見ていた場所。
    Existing(TabId, Option<Spot>),
}

impl Reference {
    fn tab(self) -> TabId {
        match self {
            Self::Temporary(tab) | Self::Existing(tab, _) => tab,
        }
    }
}

/// 閉じたタブ。元の場所に戻すために覚えておく。
struct Closed {
    path: PathBuf,
    place: Option<Spot>,
    group: GroupId,
    /// 区画の中で、左から何番目だったか。
    index: usize,
    /// 隣の区画と、そこから見た向き。区画ごと消えたときに、作り直すため。
    beside: Option<(GroupId, Side)>,
}

/// ドラッグしているもの。
#[derive(Clone)]
enum Dragged {
    Tab(TabId),
    /// サイドバーの一覧のPDF。
    File(PathBuf),
}

pub struct Workspace {
    renderer: Renderer,
    history: History,
    sidebar: Sidebar,
    panes: Panes,
    documents: HashMap<DocId, Document>,
    viewers: HashMap<TabId, Viewer>,
    /// 最後に表示した本文の領域。eguiに入力を渡す前の判定にも使う。
    bodies: Vec<Rect>,
    /// 本文に張り出す部分も含む、境界をつかめる領域。
    sash_grabs: Vec<Rect>,
    /// 本文に渡さなかった押下の位置。区画のフォーカスは普段どおり移す。
    stop_position: Option<Pos2>,
    /// 停止のために押下を取り除き、離す操作を待っているボタン。
    stop_buttons: [bool; egui::NUM_POINTER_BUTTONS],
    dragging: Option<Dragged>,
    /// 後に閉じたものほど後ろ。
    closed: Vec<Closed>,
    /// 次の参照もここに出し、`Esc`で参照表示を終える。
    reference: Option<Reference>,
    /// 参照用タブに送った最後の飛び先の依頼。
    reference_request: Option<ReferenceRequest>,
    tie: Option<Tie>,
    /// 前のフレームで文字を入力していたか。`Esc`を押したフレームでは、もう欄から外れている。
    typing: bool,
    /// 帯からはみ出していたら、見える所まで動かすタブ。
    reveal: Option<TabId>,
    /// 最後に描画スレッドへ知らせた、表に出ているPDFの一覧。
    shown_docs: Vec<DocId>,
    title: String,
}

impl Workspace {
    pub fn new(renderer: Renderer, history: History, sidebar: Sidebar) -> Self {
        Self {
            renderer,
            history,
            sidebar,
            panes: Panes::new(),
            documents: HashMap::new(),
            viewers: HashMap::new(),
            bodies: Vec::new(),
            sash_grabs: Vec::new(),
            stop_position: None,
            stop_buttons: [false; egui::NUM_POINTER_BUTTONS],
            dragging: None,
            closed: Vec::new(),
            reference: None,
            reference_request: None,
            tie: None,
            typing: false,
            reveal: None,
            shown_docs: Vec::new(),
            title: String::new(),
        }
    }

    /// 今使っている区画で開く。その区画ですでに開いていれば、そのタブを表に出す。
    /// フォルダなら、サイドバーに中のPDFを出す。
    pub fn open(&mut self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        // つながらない場所のPDFで画面を止めないように、名前がPDFなら調べない。
        if !is_pdf(&path) && path.is_dir() {
            self.history.set_folder(Some(&path));
            self.show_folder();
            return;
        }
        let group = self.panes.focused();
        let doc = self.open_document(path);
        if let Some(tab) = self.tab_of(doc, group) {
            self.activate(tab);
            return;
        }
        let tab = self.panes.new_id();
        let place = self.history.place(&self.documents[&doc].path);
        self.add_viewer(tab, doc, place);
        self.panes.open(tab, group);
        self.reveal = Some(tab);
    }

    /// PDFを読み込み、開いたことを記録する。読めていなければ、読めたときに記録する。
    fn open_document(&mut self, path: PathBuf) -> DocId {
        let doc = self.document(path);
        self.start_opening(doc);
        doc
    }

    fn start_opening(&mut self, doc: DocId) {
        let document = self.documents.get_mut(&doc).expect("文書がある");
        if matches!(document.sizes, Some(Ok(_))) {
            self.history.opened(&document.path);
        } else {
            document.opening = true;
        }
        self.load(doc);
    }

    /// `group`で`doc`を開いているタブ。
    fn tab_of(&self, doc: DocId, group: GroupId) -> Option<TabId> {
        let mut tabs = self.panes.group(group).tabs.iter().copied();
        tabs.find(|tab| self.viewers[tab].doc == doc)
    }

    /// 元に戻せるように覚えてから閉じる。参照用のタブは一時的なものなので、覚えない。
    fn dismiss(&mut self, tab: TabId) {
        if let Some(group) = self
            .panes
            .group_of(tab)
            .filter(|_| !matches!(self.reference, Some(Reference::Temporary(id)) if id == tab))
        {
            let viewer = &self.viewers[&tab];
            let mut tabs = self.panes.group(group).tabs.iter();
            self.closed.push(Closed {
                path: self.documents[&viewer.doc].path.clone(),
                place: viewer.place,
                group,
                index: tabs.position(|other| *other == tab).unwrap_or(0),
                beside: self.panes.beside(group),
            });
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        self.close(tab);
    }

    fn dismiss_others(&mut self, tab: TabId) {
        let Some(group) = self.panes.group_of(tab) else {
            return;
        };
        self.activate(tab);
        for other in self.panes.group(group).tabs.clone() {
            if other != tab {
                self.dismiss(other);
            }
        }
    }

    /// 最後に閉じたタブを、元の場所に開き直す。そこで同じPDFを開いていたら、その前のものにする。
    fn reopen(&mut self) {
        while let Some(closed) = self.closed.pop() {
            let group = self.panes.revive(closed.group, closed.beside);
            let doc = self.document(closed.path);
            if self.tab_of(doc, group).is_none() {
                self.start_opening(doc);
                let tab = self.panes.new_id();
                self.add_viewer(tab, doc, closed.place);
                self.panes.insert(tab, group, closed.index);
                self.reveal = Some(tab);
                return;
            }
        }
    }

    /// サイドバーに「フォルダ」の一覧を出す。
    fn show_folder(&mut self) {
        let mut state = self.history.sidebar();
        (state.shown, state.page) = (true, Page::Folder);
        self.history.set_sidebar(state);
    }

    pub fn toggle_sidebar(&mut self) {
        let mut state = self.history.sidebar();
        state.shown = !state.shown;
        self.history.set_sidebar(state);
    }

    /// サイドバーを出し、残りの場所を返す。
    fn show_sidebar(&mut self, ui: &mut egui::Ui) -> Rect {
        let whole = ui.max_rect();
        let mut state = self.history.sidebar();
        if !state.shown {
            return whole;
        }
        let max = (whole.width() * SIDEBAR_MAX_PART).max(SIDEBAR_MIN);
        let width = state.width.clamp(SIDEBAR_MIN, max).round();
        let split = whole.min.x + width;
        let line = Rect::from_x_y_ranges(split..=split + SASH, whole.y_range());

        let rect = whole.with_max_x(split);
        let active = self.active();
        let open = active.and_then(|tab| {
            let viewer = &self.viewers[&tab];
            let document = self.documents.get_mut(&viewer.doc)?;
            let ready = matches!(document.sizes, Some(Ok(_)));
            if state.page == Page::Outline
                && ready
                && !std::mem::replace(&mut document.outlining, true)
            {
                self.renderer.ask(viewer.doc, tab, Ask::Outline);
            }
            Some(Open {
                path: &document.path,
                outline: document.outline.as_mut(),
                place: viewer.reading(),
            })
        });
        let chosen = self.sidebar.show(ui, rect, &mut self.history, open);
        match (chosen, active) {
            (Some(Chosen::File(path)), _) => self.open(Path::new(&path)),
            (Some(Chosen::Carried(path)), _) => {
                self.dragging = Some(Dragged::File(PathBuf::from(path)));
            }
            (Some(Chosen::Heading(index, true)), Some(tab)) => {
                self.refer(tab, Ask::Heading(index));
                self.tie = None;
            }
            (Some(Chosen::Heading(index, false)), Some(tab)) => {
                let doc = self.viewers[&tab].doc;
                self.renderer.ask(doc, tab, Ask::Heading(index));
            }
            _ => {}
        }
        // 目次に切り替えていることがあるので、読み直す。
        state = self.history.sidebar();
        let response = show_sash(ui, "sidebar sash", line, false);
        self.sash_grabs.push(response.interact_rect);
        if response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            state.width = (pointer.x - whole.min.x).clamp(SIDEBAR_MIN, max);
            self.history.set_sidebar(state);
            ui.ctx().request_repaint();
        }
        whole.with_min_x(line.max.x)
    }

    /// 前回のタブと分割に戻す。ほかのPDFを開く前に呼ぶ。
    pub fn restore(&mut self) {
        let Some(session) = self.history.session() else {
            return;
        };
        let (panes, tabs) = Panes::restore(session);
        self.panes = panes;
        for (tab, Tab { path, place }) in tabs {
            let doc = self.document(path.into());
            // 前回読めなかったPDFは、読めたときに初めて記録する。
            if place.is_none() {
                self.documents.get_mut(&doc).expect("今作った").opening = true;
            }
            self.add_viewer(tab, doc, place);
        }
    }

    /// 表に出ているタブのPDFを読み込む。
    pub fn load_shown(&mut self) {
        let shown: Vec<_> = self.panes.shown().collect();
        for tab in shown {
            self.load(self.viewers[&tab].doc);
        }
    }

    fn load(&mut self, doc: DocId) {
        let document = self.documents.get_mut(&doc).expect("開いている");
        if !std::mem::replace(&mut document.loading, true) {
            self.renderer.open(doc, document.path.clone());
        }
    }

    fn add_viewer(&mut self, tab: TabId, doc: DocId, place: Option<Spot>) {
        let mut viewer = Viewer::new(tab, doc);
        viewer.choose_slides(self.history.slides(&self.documents[&doc].path));
        if let Some(place) = place {
            viewer.restore(place);
        }
        if let Some(sizes) = &self.documents[&doc].sizes {
            viewer.opened(sizes.clone());
        }
        self.viewers.insert(tab, viewer);
    }

    /// 開いているPDFを探し、なければ加える。読み込みはまだ頼まない。
    fn document(&mut self, path: PathBuf) -> DocId {
        let same = |document: &Document| document.path.as_os_str().eq_ignore_ascii_case(&path);
        let known = self.documents.iter().find(|(_, document)| same(document));
        if let Some((doc, _)) = known {
            return *doc;
        }
        let doc = self.panes.new_id();
        let document = Document {
            path,
            opening: false,
            loading: false,
            sizes: None,
            place: None,
            outline: None,
            outlining: false,
        };
        self.documents.insert(doc, document);
        doc
    }

    fn activate(&mut self, tab: TabId) {
        self.panes.activate(tab);
        self.reveal = Some(tab);
    }

    fn close(&mut self, tab: TabId) {
        self.panes.close(tab);
        if self.reference_tab() == Some(tab) {
            self.reference = None;
            self.reference_request = None;
            self.tie = None;
        }
        let Some(viewer) = self.viewers.remove(&tab) else {
            return;
        };
        self.renderer.cancel_reads(tab);
        if self.viewers.values().all(|other| other.doc != viewer.doc) {
            self.documents.remove(&viewer.doc);
            self.renderer.close(viewer.doc);
        }
    }

    fn active(&self) -> Option<TabId> {
        self.panes.group(self.panes.focused()).active()
    }

    fn duplicate(&mut self, tab: TabId) -> TabId {
        let new = self.panes.new_id();
        let viewer = self.viewers[&tab].duplicate(new);
        self.viewers.insert(new, viewer);
        new
    }

    fn reference_tab(&self) -> Option<TabId> {
        self.reference.map(Reference::tab)
    }

    /// `from`の参照先を、横の参照用区画に出す。使っている区画は変えない。
    fn refer(&mut self, from: TabId, to: Ask) {
        let Some(source) = self.panes.group_of(from) else {
            return;
        };
        let doc = self.viewers[&from].doc;
        let old = self.reference.and_then(|reference| {
            let group = self.panes.group_of(reference.tab())?;
            // 参照を開く元の区画には出さない。
            (group != source).then_some((reference, group))
        });
        let reference = if let Some((current, _)) =
            old.filter(|(current, _)| self.viewers[&current.tab()].doc == doc)
        {
            self.panes.activate(current.tab());
            current
        } else {
            let next = if let Some(tab) = old.and_then(|(_, group)| self.tab_of(doc, group)) {
                self.panes.activate(tab);
                Reference::Existing(tab, self.viewers[&tab].place)
            } else {
                let new = self.duplicate(from);
                self.viewers
                    .get_mut(&new)
                    .expect("今作った")
                    .begin_reference();
                if let Some((current, group)) = old {
                    self.panes.activate(current.tab());
                    self.panes.open(new, group);
                } else {
                    self.panes.move_tab_beside(new, source, Side::Right);
                }
                Reference::Temporary(new)
            };
            if self.reference_tab() == Some(from) {
                // これまでの参照タブが本文になったので、閉じずに残す。
                self.keep();
            } else {
                self.end_reference();
            }
            next
        };
        let tab = reference.tab();
        if let Some(viewer) = self.viewers.get_mut(&tab) {
            viewer.end_reference();
        }
        self.reference = Some(reference);
        self.reveal = Some(tab);
        self.panes.focus(source);
        self.request_reference_jump(doc, tab, to);
    }

    fn request_reference_jump(&mut self, doc: DocId, tab: TabId, to: Ask) {
        let request = ReferenceRequest(self.panes.new_id());
        self.reference_request = Some(request);
        self.renderer.ask_reference(doc, tab, to, request);
    }

    fn end_reference(&mut self) {
        if let Some(Reference::Temporary(tab)) = self.reference {
            self.close(tab);
        } else {
            self.keep();
        }
    }

    /// 参照用のタブを、普通のタブにする。
    fn keep(&mut self) {
        if let Some(reference) = self.reference.take()
            && let Some(viewer) = self.viewers.get_mut(&reference.tab())
        {
            viewer.end_reference();
        }
        self.reference_request = None;
        self.tie = None;
    }

    /// 表のタブと同じPDFの同じ場所を、隣の区画にも出す。
    pub fn split(&mut self, side: Side) {
        if let Some(tab) = self.active() {
            let new = self.duplicate(tab);
            let group = self.panes.focused();
            self.panes.move_tab_beside(new, group, side);
        }
    }

    /// 同じPDFを2×2に並べる。測定に使う。
    pub fn split_in_four(&mut self) {
        let Some(left) = self.active() else {
            return;
        };
        self.split(Side::Right);
        self.split(Side::Down);
        self.activate(left);
        self.split(Side::Down);
    }

    /// 表に出ているタブ。
    pub fn shown(&mut self) -> impl Iterator<Item = &mut Viewer> {
        let shown: Vec<_> = self.panes.shown().collect();
        let viewers = self.viewers.iter_mut();
        viewers.filter_map(move |(tab, viewer)| shown.contains(tab).then_some(viewer))
    }

    /// 中ボタンのスクロールを終えるクリックだけを、eguiが判定する前に取り除く。
    pub fn filter_autoscroll_click(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // keysと同じ条件で、Escによる停止を優先する。
        let escapes = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key { key: Key::Escape, pressed: true, modifiers, .. }
                    if modifiers.matches_logically(Modifiers::NONE)
            )
        });
        let mut scrolling = if escapes {
            None
        } else {
            self.viewers
                .values_mut()
                .find(|viewer| viewer.is_autoscrolling())
        };
        for event in &mut input.events {
            if scrolling
                .as_deref_mut()
                .is_some_and(|viewer| viewer.autoscroll_drag_ended(event))
            {
                scrolling = None;
                crate::wheel::take(ctx);
            }
            let egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } = *event
            else {
                continue;
            };
            let waiting = &mut self.stop_buttons[button as usize];
            if !pressed {
                if std::mem::take(waiting) {
                    *event = egui::Event::PointerMoved(pos);
                }
                continue;
            }
            *waiting = false;
            let Some(viewer) = scrolling.take() else {
                continue;
            };
            if self.bodies.iter().any(|rect| rect.contains(pos))
                && !self.sash_grabs.iter().any(|rect| rect.contains(pos))
                && ctx
                    .layer_id_at(pos)
                    .is_none_or(|layer| layer.order == egui::Order::Background)
            {
                self.stop_position = Some(pos);
                viewer.stop_autoscroll();
                crate::wheel::take(ctx);
                *waiting = true;
                *event = egui::Event::PointerMoved(pos);
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive(ui.ctx());
        for file in ui.input(|input| input.raw.dropped_files.clone()) {
            self.open(file.path());
        }
        self.keys(ui);
        // 区画の間のすき間が、そのまま境目の線になる。
        let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
        ui.painter().rect_filled(ui.max_rect(), 0.0, line);
        self.sash_grabs.clear();
        let whole = self.show_sidebar(ui);
        self.load_shown();

        let (groups, sashes) = self.panes.layout(whole, SASH);
        self.focus_clicked(ui, &groups);
        let mut actions = Vec::new();
        let mut places = Vec::new();
        let sidebar = self.history.sidebar().shown;
        for (group, rect) in &groups {
            let rect = rect.intersect(whole);
            let split = (rect.min.y + TAB_HEIGHT).min(rect.max.y);
            let mut bar = rect.with_max_y(split);
            if !sidebar && rect.min == whole.min {
                // サイドバーを開くボタンの分を空ける。
                ui.painter().rect_filled(bar, 0.0, bar_color(ui.visuals()));
                bar.min.x = (bar.min.x + TOGGLE_WIDTH).min(bar.max.x);
            }
            let tabs = self.show_bar(ui, *group, bar, &mut actions);
            places.push(Place {
                group: *group,
                bar,
                body: rect.with_min_y(split),
                tabs,
            });
        }
        let button = Vec2::new(TOGGLE_WIDTH, SWITCH_HEIGHT);
        let button = Rect::from_min_size(ui.max_rect().min, button);
        if show_toggle(ui, button, sidebar) {
            self.toggle_sidebar();
        }
        self.bodies.clear();
        self.bodies.extend(
            places
                .iter()
                .filter(|place| self.panes.group(place.group).active().is_some())
                .map(|place| place.body),
        );
        self.show_bodies(ui, &places);
        for (index, sash) in sashes.iter().enumerate() {
            let across = usize::from(sash.stacked);
            let response = show_sash(ui, ("sash", index), sash.rect, sash.stacked);
            self.sash_grabs.push(response.interact_rect);
            if response.double_clicked() {
                self.panes.even_out(sash);
            } else if response.dragged() {
                self.panes.drag_sash(sash, response.drag_delta()[across]);
            }
        }
        for action in actions {
            match action {
                Action::Activate(tab) => self.activate(tab),
                Action::Close(tab) => self.dismiss(tab),
                Action::CloseOthers(tab) => self.dismiss_others(tab),
                Action::Reopen => self.reopen(),
                Action::Folder(tab) => {
                    let path = &self.documents[&self.viewers[&tab].doc].path;
                    self.sidebar.open_folder_of(&mut self.history, path);
                    self.show_folder();
                }
                Action::Drag(tab) => self.dragging = Some(Dragged::Tab(tab)),
                Action::Keep => self.keep(),
            }
        }
        self.drag(ui, &places);
        self.typing = ui.ctx().text_edit_focused();
        self.update_title(ui.ctx());
        self.choose_slides();
        self.remember();
        if let Some(left) = self.history.save_if_due() {
            ui.ctx().request_repaint_after(left);
        }
    }

    /// 見ている場所と並びを記録する。同じPDFを並べていたら、最後に使った区画の場所を残す。
    /// 右クリックで選んだスライド表示を、同じPDFのほかのタブにも使い、記録する。
    fn choose_slides(&mut self) {
        let mut viewers = self.viewers.values_mut();
        let Some((doc, slides)) =
            viewers.find_map(|viewer| Some((viewer.doc, viewer.slides_chosen.take()?)))
        else {
            return;
        };
        for viewer in self.viewers.values_mut().filter(|v| v.doc == doc) {
            viewer.choose_slides(Some(slides));
        }
        self.history.set_slides(&self.documents[&doc].path, slides);
    }

    /// 一時的な参照タブは記録せず、通常タブは参照を出す前の位置を記録する。
    fn remember(&mut self) {
        let session = self.panes.save(|tab| {
            let viewer = &self.viewers[&tab];
            let place = match self.reference {
                Some(Reference::Temporary(id)) if id == tab => return None,
                Some(Reference::Existing(id, place)) if id == tab => place,
                _ => viewer.place,
            };
            let path = &self.documents[&viewer.doc].path;
            Some(Tab {
                path: path.to_string_lossy().into_owned(),
                place,
            })
        });
        self.history.set_session(session);
        let mut seen = Vec::new();
        let reference = self.reference_tab();
        for tab in self.panes.shown().filter(|tab| Some(*tab) != reference) {
            let viewer = &self.viewers[&tab];
            if seen.contains(&viewer.doc) {
                continue;
            }
            seen.push(viewer.doc);
            let Some(document) = self.documents.get_mut(&viewer.doc) else {
                continue;
            };
            if let Some(place) = viewer.place.filter(|_| viewer.place != document.place) {
                document.place = Some(place);
                self.history.set_place(&document.path, place);
            }
        }
    }

    /// 終わる前に、記録を書き終える。
    pub fn finish(&mut self) {
        self.history.finish();
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Some(event) = self.renderer.try_next() {
            self.handle(ctx, event);
        }
    }

    fn handle(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Opened { doc, sizes } => {
                let sizes = sizes.map(Arc::from);
                if let Some(tie) = &self.tie
                    && self.viewers.get(&tie.from).is_none_or(|v| v.doc == doc)
                {
                    // 書き出し直すと、リンクの場所が変わる。
                    self.tie = None;
                }
                for viewer in self.viewers.values_mut().filter(|v| v.doc == doc) {
                    viewer.opened(sizes.clone());
                }
                if let Some(document) = self.documents.get_mut(&doc) {
                    if sizes.is_ok() && std::mem::take(&mut document.opening) {
                        self.history.opened(&document.path);
                    }
                    document.sizes = Some(sizes);
                    document.outlining = false;
                }
            }
            Event::Rendered { job, strips } => {
                if let Some(viewer) = self.viewers.get_mut(&owner(job.tab)) {
                    viewer.rendered(job, strips);
                }
            }
            Event::Links { tab, page, links } => {
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.linked(page, links);
                }
            }
            Event::Text { tab, page, text } => {
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.read(page, text);
                }
            }
            Event::Labels { tab, labels } => {
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.labels = labels;
                }
            }
            Event::Read { tab, page, text } => {
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.read_plain(page, text);
                }
            }
            Event::Outline { doc, headings } => {
                if let Some(document) = self.documents.get_mut(&doc) {
                    match &mut document.outline {
                        Some(outline) => outline.replace(headings),
                        outline => *outline = Some(Outline::new(headings)),
                    }
                }
            }
            Event::Reached { tab, to, found } => {
                // 番号の照合に使う情報で、タブの位置は変えない。
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.reached(to, found);
                }
            }
            Event::Peeked {
                tab,
                goal,
                image,
                shot,
            } => {
                if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.peeked(ctx, goal, image, shot);
                }
            }
            Event::Found {
                tab,
                goal,
                spotlight,
                reference,
            } => {
                if let Some(request) = reference {
                    if self.reference_request != Some(request) || self.reference_tab() != Some(tab)
                    {
                        return;
                    }
                    // 参照を送ったら、線も新しい所につなぎ直す。
                    if let Some(tie) = &mut self.tie {
                        tie.goal = goal;
                        tie.spotlight = Some(spotlight);
                    }
                    if let Some(viewer) = self.viewers.get_mut(&tab) {
                        viewer.found_reference(spotlight);
                    }
                } else if let Some(viewer) = self.viewers.get_mut(&tab) {
                    viewer.found(spotlight);
                }
            }
        }
    }

    fn keys(&mut self, ui: &egui::Ui) {
        // 中ボタンのスクロールをしていれば、`Esc`は先にそれを終える。
        if self.viewers.values().any(Viewer::is_autoscrolling)
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            for viewer in self.viewers.values_mut() {
                viewer.stop_autoscroll();
            }
        }
        let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, key));
        if pressed(Key::B) {
            self.toggle_sidebar();
        }
        let (find, number) = (pressed(Key::F), pressed(Key::G));
        // 文字の欄やメニューを出していれば、`Esc`はそれを閉じるために残しておく。
        let front = self.typing || egui::Popup::is_any_open(ui.ctx());
        let active = self.active().and_then(|tab| self.viewers.get_mut(&tab));
        let mut searching = false;
        if let Some(viewer) = active {
            let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
            searching = viewer.is_searching();
            if number {
                viewer.open_pager();
            }
            if find || (!searching && pressed(Key::F3)) {
                viewer.open_search();
            } else if searching && !front && pressed(Key::Escape) {
                viewer.close_search();
            }
        }
        // 本文の区画を使ったまま、横に出した参照を送れるようにする。
        if let Some(tab) = self.reference_tab().filter(|_| !front && !searching)
            && self.panes.shown().any(|shown| shown == tab)
            && let Some(viewer) = self.viewers.get_mut(&tab)
            && viewer.trail.is_some()
        {
            let pressed = |keys| ui.input_mut(|input| input.consume_key(keys, Key::Enter));
            let back = pressed(Modifiers::SHIFT);
            let step = i32::from(pressed(Modifiers::NONE)) - i32::from(back);
            viewer.step_trail(ui.ctx(), step);
        }
        if self.reference.is_some()
            && !front
            && !searching
            && self.dragging.is_none()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.end_reference();
        }
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        if ui.input_mut(|input| input.consume_key(shift, Key::T)) {
            self.reopen();
        }
        let (split, close) = (pressed(Key::Backslash), pressed(Key::W));
        let step = i32::from(pressed(Key::PageDown)) - i32::from(pressed(Key::PageUp));
        let Some(tab) = self.active() else {
            return;
        };
        if step != 0 {
            let tabs = &self.panes.group(self.panes.focused()).tabs;
            let index = tabs.iter().position(|other| *other == tab).unwrap_or(0) as i32;
            let next = tabs[(index + step).rem_euclid(tabs.len() as i32) as usize];
            self.activate(next);
        }
        if split {
            self.split(Side::Right);
        }
        if close {
            self.dismiss(tab);
        }
    }

    fn focus_clicked(&mut self, ui: &egui::Ui, groups: &[(GroupId, Rect)]) {
        let pointer = ui.input(|input| {
            let pressed = input.pointer.any_pressed();
            input.pointer.interact_pos().filter(|_| pressed)
        });
        // 隣の区画に重なった小窓やメニューを押しても、使う区画は変えない。
        let front = |pointer| {
            let layer = ui.ctx().layer_id_at(pointer);
            layer.is_some_and(|layer| layer.order != egui::Order::Background)
        };
        let pointer = pointer
            .filter(|pointer| !front(*pointer))
            .or(self.stop_position.take());
        if let Some(pointer) = pointer {
            let hit = groups.iter().find(|(_, rect)| rect.contains(pointer));
            if let Some((group, _)) = hit {
                self.panes.focus(*group);
            }
        }
    }

    /// タブに出す名前。同じ名前のPDFを開いていたら、フォルダ名も付ける。
    fn label(&self, doc: DocId) -> String {
        let name = |path: &Path| {
            path.file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        };
        let path = &self.documents[&doc].path;
        let own = name(path);
        let mut others = self.documents.iter().filter(|(other, _)| **other != doc);
        match path.parent() {
            Some(folder) if others.any(|(_, other)| name(&other.path) == own) => {
                let location = folder
                    .file_name()
                    .unwrap_or(folder.as_os_str())
                    .to_string_lossy();
                format!("{own} — {location}")
            }
            _ => own,
        }
    }

    fn show_bar(
        &mut self,
        ui: &mut egui::Ui,
        group: GroupId,
        bar: Rect,
        actions: &mut Vec<Action>,
    ) -> Vec<Rect> {
        let focused = self.panes.focused() == group;
        ui.painter().rect_filled(bar, 0.0, bar_color(ui.visuals()));
        let mut ui = ui.new_child(UiBuilder::new().id_salt(("bar", group)).max_rect(bar));
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.style_mut().always_scroll_the_only_direction = true;
        let area = ScrollArea::horizontal()
            .id_salt(group)
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO)
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
        area.show(&mut ui, |ui| {
            ui.horizontal(|ui| {
                let tabs = self.panes.group(group).tabs.clone();
                let tabs = tabs.into_iter();
                tabs.map(|tab| self.show_tab(ui, group, tab, focused, actions))
                    .collect()
            })
            .inner
        })
        .inner
    }

    fn show_tab(
        &mut self,
        ui: &mut egui::Ui,
        group: GroupId,
        tab: TabId,
        focused: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        const PADDING: f32 = 10.0;
        let active = self.panes.group(group).active() == Some(tab);
        let doc = self.viewers[&tab].doc;
        let reference = self.reference_tab() == Some(tab);
        let visuals = ui.visuals().clone();
        let color = if active && focused {
            visuals.strong_text_color()
        } else if active {
            visuals.text_color()
        } else {
            visuals.weak_text_color()
        };
        let font = FontId::proportional(TAB_FONT);
        let mut job = LayoutJob::simple_singleline(self.label(doc), font, color);
        let buttons = CLOSE_SIZE * if reference { 2.0 } else { 1.0 };
        job.wrap.max_width = TAB_MAX_WIDTH - PADDING * 2.0 - buttons;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let text = ui.painter().layout_job(job);

        let width = PADDING + text.size().x + PADDING / 2.0 + buttons + PADDING / 2.0;
        let (_, rect) = ui.allocate_space(Vec2::new(width, TAB_HEIGHT));
        let id = Id::unique(("tab", tab));
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let close = Rect::from_center_size(
            Pos2::new(
                rect.max.x - PADDING / 2.0 - CLOSE_SIZE / 2.0,
                rect.center().y,
            ),
            Vec2::splat(CLOSE_SIZE),
        );
        let close_response = ui.interact(close, id.with("close"), Sense::click());

        let painter = ui.painter();
        let hovered = response.hovered() || close_response.hovered();
        if active {
            painter.rect_filled(rect, 0.0, visuals.panel_fill);
            if focused {
                let line = rect.with_max_y(rect.min.y + 2.0);
                painter.rect_filled(line, 0.0, visuals.selection.bg_fill);
            }
        } else if hovered {
            painter.rect_filled(rect, 0.0, visuals.faint_bg_color);
        }
        let border = visuals.widgets.noninteractive.bg_stroke;
        painter.vline(rect.max.x, rect.y_range(), border);
        let left = Pos2::new(rect.min.x + PADDING, rect.center().y - text.size().y / 2.0);
        painter.galley(left, text, color);
        if active || hovered {
            if close_response.hovered() {
                painter.rect_filled(close, 3.0, visuals.widgets.hovered.bg_fill);
            }
            let cross = close.shrink(5.5);
            let stroke = Stroke::new(1.0, color);
            painter.line_segment([cross.left_top(), cross.right_bottom()], stroke);
            painter.line_segment([cross.right_top(), cross.left_bottom()], stroke);
        }

        if reference {
            let pin = close.translate(Vec2::new(-CLOSE_SIZE, 0.0));
            let pin_response = ui.interact(pin, id.with("pin"), Sense::click());
            if pin_response.hovered() {
                ui.painter()
                    .rect_filled(pin, 3.0, visuals.widgets.hovered.bg_fill);
            }
            show_pin(ui, pin.center(), color);
            let note = if matches!(self.reference, Some(Reference::Existing(..))) {
                "普通の区画に変える（Escでもタブを残す）"
            } else {
                "普通の区画に変える（今は参照用で、Escで閉じる）"
            };
            if pin_response.on_hover_text(note).clicked() {
                actions.push(Action::Keep);
            }
        }

        if self.reveal == Some(tab) {
            ui.scroll_to_rect(rect, None);
            self.reveal = None;
        }
        if close_response.clicked() || response.middle_clicked() {
            actions.push(Action::Close(tab));
        } else if response.drag_started_by(egui::PointerButton::Primary) {
            actions.push(Action::Drag(tab));
        } else if !active
            && response.is_pointer_button_down_on()
            && ui.input(|input| input.pointer.primary_pressed())
        {
            actions.push(Action::Activate(tab));
        }
        let path = &self.documents[&doc].path;
        response.context_menu(|ui| {
            if menu::item(ui, "閉じる", "Ctrl+W") {
                actions.push(Action::Close(tab));
            }
            let others = self.panes.group(group).tabs.len() > 1;
            ui.add_enabled_ui(others, |ui| {
                if menu::item(ui, "ほかのタブを閉じる", "") {
                    actions.push(Action::CloseOthers(tab));
                }
            });
            ui.add_enabled_ui(!self.closed.is_empty(), |ui| {
                if menu::item(ui, "閉じたタブを開き直す", "Ctrl+Shift+T") {
                    actions.push(Action::Reopen);
                }
            });
            ui.separator();
            if menu::item(ui, "サイドバーでフォルダを開く", "") {
                actions.push(Action::Folder(tab));
            }
            menu::file_items(ui, path);
        });
        if self.dragging.is_none() && !response.context_menu_opened() {
            response.on_hover_text(path.display().to_string());
        }
        rect
    }

    /// 区画の中身を出し、描いてほしいページをまとめて頼む。
    fn show_bodies(&mut self, ui: &mut egui::Ui, places: &[Place]) {
        let scale = ui.pixels_per_point();
        let shown: Vec<_> = self.panes.shown().collect();
        for (tab, viewer) in &mut self.viewers {
            if !shown.contains(tab) {
                viewer.hide(scale);
            }
        }

        let focused = self.panes.focused();
        let mut budget = UPLOAD_PIXELS_PER_FRAME;
        let mut wanted = Vec::new();
        let mut aside = None;
        let mut trail_jump = None;
        let reference = self.reference_tab();
        // 今使っている区画を先にして、同じ急ぎ具合ならそちらを優先する。
        let mut places: Vec<_> = places.iter().collect();
        places.sort_by_key(|place| place.group != focused);
        for place in &places {
            ui.painter().rect_filled(place.body, 0.0, BACKGROUND);
            let mut ui = ui.new_child(UiBuilder::new().id_salt("body").max_rect(place.body));
            ui.shrink_clip_rect(place.body);
            let active = self.panes.group(place.group).active();
            match active.and_then(|tab| self.viewers.get_mut(&tab)) {
                Some(viewer) => {
                    viewer.peeks = self.history.peeks();
                    viewer.frames = self.history.frames();
                    viewer.overviews = self.history.overviews();
                    viewer.overview_width = self.history.overview_width();
                    wanted.extend(viewer.show(&mut ui, place.group == focused, &mut budget));
                    self.history.set_overview_width(viewer.overview_width);
                    for ask in viewer.asks.drain(..) {
                        self.renderer.ask(viewer.doc, viewer.tab, ask);
                    }
                    if let Some(goal) = viewer.trail_jump.take()
                        && reference == Some(viewer.tab)
                    {
                        trail_jump = Some((viewer.doc, viewer.tab, goal));
                    }
                    if let Some(password) = viewer.password.take() {
                        self.renderer.unlock(viewer.doc, password);
                    }
                    if let Some(pages) = viewer.link_reads.take() {
                        self.renderer.read_links(viewer.doc, viewer.tab, pages);
                    }
                    if let Some(pages) = viewer.reads.take() {
                        self.renderer.read(viewer.doc, viewer.tab, pages);
                    }
                    if let Some(link) = viewer.aside.take() {
                        aside = Some((viewer.tab, link));
                    }
                    if let Some(Copied { text, pages }) = viewer.copied.take() {
                        let path = &self.documents[&viewer.doc].path;
                        ui.ctx().copy_text(match pages {
                            Some(pages) => cite(&text, path, &pages),
                            None => text,
                        });
                    }
                    if let Some(url) = viewer.url.take() {
                        web::open(&url);
                    }
                }
                None => {
                    ui.painter().text(
                        place.body.center(),
                        Align2::CENTER_CENTER,
                        "開いているPDFはありません",
                        FontId::proportional(16.0),
                        Color32::from_gray(0xC0),
                    );
                }
            }
        }
        self.show_tie(ui, &places);
        self.share_pictures();

        // 同じPDFの区画が同じものを頼んだら、1回だけ描いて分け合う。
        let uploading: Vec<_> = self.viewers.values().flat_map(Viewer::uploading).collect();
        wanted.sort_by_key(|(rank, _)| *rank);
        let mut jobs: Vec<Job> = Vec::new();
        for (_, job) in wanted {
            let mut known = jobs.iter().chain(&uploading);
            if !known.any(|other| job.same_picture(other)) {
                jobs.push(job);
            }
        }
        self.renderer.request(jobs);
        if let Some((from, link)) = aside {
            let goal = link.goals[link.at];
            self.refer(from, Ask::Spotlight(goal));
            let reference = self.reference_tab();
            if let Some(viewer) = reference.and_then(|tab| self.viewers.get_mut(&tab)) {
                viewer.trail = Trail::new(link.name, link.goals, link.at);
            }
            self.tie = reference.map(|tab| Tie {
                from,
                link: (link.page, link.area),
                tab,
                goal,
                spotlight: None,
            });
            ui.ctx().request_repaint();
        } else if let Some((doc, tab, goal)) = trail_jump {
            self.request_reference_jump(doc, tab, Ask::Spotlight(goal));
        }
        let mut shown_docs: Vec<_> = self
            .panes
            .shown()
            .filter_map(|tab| self.viewers.get(&tab).map(|viewer| viewer.doc))
            .collect();
        shown_docs.sort_unstable();
        shown_docs.dedup();
        if shown_docs != self.shown_docs {
            self.shown_docs = shown_docs;
            self.renderer.set_shown(self.shown_docs.clone());
        }
    }

    /// 参照用区画に出した参照先を、押したリンクと線でつなぐ。
    fn show_tie(&self, ui: &egui::Ui, places: &[&Place]) {
        if let Some((link, target, spotlight)) = self.tied(places, ui.pixels_per_point()) {
            let scale = ui.pixels_per_point();
            let ways = self.tie.as_ref().and_then(|tie| {
                let (page, area) = tie.link;
                let out = self.viewers.get(&tie.from)?.way(page, area, scale);
                let into = self.viewers.get(&tie.tab)?.way_to(spotlight, scale);
                Some((out, into))
            });
            let (out, into) = ways.unwrap_or_default();
            tie::show(ui.painter(), (link, out), (target, into), !spotlight.band);
        }
    }

    /// 線でつなぐ、リンクと参照先の場所。出さないときは`None`。
    fn tied(&self, places: &[&Place], scale: f32) -> Option<(End, End, Spotlight)> {
        let tie = self.tie.as_ref()?;
        if self.reference_tab() != Some(tie.tab) || !self.history.ties() {
            return None;
        }
        let end = |tab: TabId, page, area| {
            let active = |place: &&&Place| self.panes.group(place.group).active() == Some(tab);
            let pane = places.iter().find(active)?.body;
            let mark = self.viewers.get(&tab)?.on_screen(page, area, scale)?;
            Some(End { pane, mark })
        };
        let (page, area) = tie.link;
        let spotlight = tie.spotlight?;
        let link = end(tie.from, page, area)?;
        let target = end(tie.tab, spotlight.page, spotlight.area)?;
        Some((link, target, spotlight))
    }

    /// 描き終えた画像を、同じPDFを出しているほかのタブにも渡す。
    fn share_pictures(&mut self) {
        let mut finished = Vec::new();
        for viewer in self.viewers.values_mut() {
            let pictures = viewer.take_finished();
            finished.extend(pictures.into_iter().map(|p| (viewer.doc, p)));
        }
        // 小窓と、それを出しているタブとの間でも分け合う。
        for (doc, (page, picture)) in finished {
            for viewer in self.viewers.values_mut().filter(|v| v.doc == doc) {
                viewer.adopt(page, &picture);
            }
        }
    }

    fn drag(&mut self, ui: &egui::Ui, places: &[Place]) {
        let Some(dragged) = self.dragging.clone() else {
            return;
        };
        let (pointer, down, cancel, copy) = ui.input(|input| {
            (
                input.pointer.interact_pos(),
                input.pointer.primary_down(),
                input.key_pressed(Key::Escape),
                input.modifiers.command,
            )
        });
        let gone = matches!(dragged, Dragged::Tab(tab) if !self.viewers.contains_key(&tab));
        if cancel || gone {
            self.dragging = None;
            return;
        }
        // 一覧のPDFは、いつも新しく開くだけなので、複製はない。
        let copy = copy && matches!(dragged, Dragged::Tab(_));
        let target = pointer.and_then(|pointer| target(pointer, places));
        // 空の区画を分割しても、空の区画が残るだけなので、そのまま使う。
        let target = target.map(|target| match target {
            Target::Edge(group, _) if self.panes.group(group).tabs.is_empty() => {
                Target::Center(group)
            }
            target => target,
        });
        if !down {
            self.dragging = None;
            match (dragged, target) {
                (Dragged::Tab(tab), Some(target)) => self.drop_tab(tab, target, copy),
                (Dragged::File(path), Some(target)) => self.drop_file(path, target),
                (_, None) => {}
            }
            ui.ctx().request_repaint();
            return;
        }

        let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("タブのドラッグ"));
        let painter = ui.ctx().layer_painter(layer);
        let accent = ui.visuals().selection.bg_fill;
        let place = |group| places.iter().find(|place| place.group == group);
        match target {
            Some(Target::Bar(group, index)) => {
                if let Some(place) = place(group) {
                    let edge = |rect: &Rect| rect.min.x;
                    let last = place.tabs.last().map_or(place.bar.min.x, |rect| rect.max.x);
                    let x = place.tabs.get(index).map_or(last, edge);
                    painter.vline(x, place.bar.y_range(), Stroke::new(2.0, accent));
                }
            }
            Some(Target::Center(group)) => {
                if let Some(place) = place(group) {
                    painter.rect_filled(place.body, 0.0, accent.gamma_multiply(0.35));
                }
            }
            Some(Target::Edge(group, side)) => {
                if let Some(place) = place(group) {
                    let rect = half(place.body, side);
                    painter.rect_filled(rect, 0.0, accent.gamma_multiply(0.35));
                }
            }
            None => {}
        }
        if let Some(pointer) = pointer {
            let color = ui.visuals().strong_text_color();
            let name = match dragged {
                Dragged::Tab(tab) => self.label(self.viewers[&tab].doc),
                Dragged::File(path) => sidebar::name(&path.to_string_lossy()).to_owned(),
            };
            let text = painter.layout_no_wrap(name, FontId::proportional(TAB_FONT), color);
            let rect = Rect::from_min_size(pointer + Vec2::new(12.0, 12.0), text.size());
            painter.rect_filled(rect.expand(5.0), 3.0, ui.visuals().panel_fill);
            painter.galley(rect.min, text, color);
        }
        ui.ctx().set_cursor_icon(if copy {
            CursorIcon::Copy
        } else {
            CursorIcon::Grabbing
        });
    }

    /// 一覧のPDFを、落とした所に開く。
    fn drop_file(&mut self, path: PathBuf, target: Target) {
        let (group, index) = match target {
            Target::Center(group) => {
                self.panes.focus(group);
                self.open(&path);
                return;
            }
            Target::Bar(group, index) => (group, index),
            Target::Edge(group, side) => (self.panes.split(group, side), 0),
        };
        let doc = self.open_document(path);
        // 1つの区画に同じPDFを2枚は置かない。
        if let Some(tab) = self.tab_of(doc, group) {
            self.drop_tab(tab, target, false);
            return;
        }
        let tab = self.panes.new_id();
        let place = self.history.place(&self.documents[&doc].path);
        self.add_viewer(tab, doc, place);
        self.panes.insert(tab, group, index);
        self.reveal = Some(tab);
    }

    fn drop_tab(&mut self, tab: TabId, target: Target, copy: bool) {
        if matches!(target, Target::Center(group) if self.panes.group_of(tab) == Some(group)) {
            return;
        }
        let tab = if copy { self.duplicate(tab) } else { tab };
        if self.reference_tab() == Some(tab) {
            // 自分で場所を決めたら、普通の区画として扱う。
            self.keep();
        }
        match target {
            Target::Bar(group, index) => self.panes.move_tab(tab, group, index),
            Target::Center(group) => {
                let group_tabs = self.panes.group(group);
                let active = group_tabs.active();
                let index = group_tabs.tabs.iter().position(|t| Some(*t) == active);
                let index = index.map_or(0, |index| index + 1);
                self.panes.move_tab(tab, group, index);
            }
            Target::Edge(group, side) => self.panes.move_tab_beside(tab, group, side),
        }
        self.reveal = Some(tab);
        // 1つの区画に同じPDFを2枚は置かない。今落とした方を残す。
        let doc = self.viewers[&tab].doc;
        let group = self.panes.group_of(tab).expect("落としたタブの区画がある");
        let tabs = &self.panes.group(group).tabs;
        let same = |other: &&TabId| **other != tab && self.viewers[other].doc == doc;
        let old: Vec<_> = tabs.iter().filter(same).copied().collect();
        for old in old {
            self.close(old);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = self.active().map_or_else(
            || "pdf-viewer".to_owned(),
            |tab| self.label(self.viewers[&tab].doc),
        );
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

/// 動かせる境目を出す。`stacked`なら上下に動く。
fn show_sash(
    ui: &egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    rect: Rect,
    stacked: bool,
) -> egui::Response {
    let mut grab = Vec2::ZERO;
    grab[usize::from(stacked)] = (SASH_GRAB - SASH) / 2.0;
    let id = ui.scope_id().with(id);
    let response = ui.interact(rect.expand2(grab), id, Sense::click_and_drag());
    let active = response.hovered() || response.dragged();
    let visuals = ui.visuals();
    let color = if active {
        visuals.selection.bg_fill
    } else {
        visuals.widgets.noninteractive.bg_stroke.color
    };
    let line = if active { grab / 3.0 } else { Vec2::ZERO };
    ui.painter().rect_filled(rect.expand2(line), 0.0, color);
    if active {
        ui.ctx().set_cursor_icon(if stacked {
            CursorIcon::ResizeVertical
        } else {
            CursorIcon::ResizeHorizontal
        });
    }
    response
}

/// 画びょうの形を描く。
fn show_pin(ui: &egui::Ui, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.0, color);
    let at = |x: f32, y: f32| center + Vec2::new(x, y);
    let head = Rect::from_min_max(at(-2.0, -5.0), at(2.0, 0.5));
    let painter = ui.painter();
    painter.rect_stroke(head, 0.0, stroke, egui::StrokeKind::Middle);
    painter.line_segment([at(-4.0, 0.5), at(4.0, 0.5)], stroke);
    painter.line_segment([at(0.0, 0.5), at(0.0, 5.0)], stroke);
}

/// タブの帯の色。表のタブ（`panel_fill`）と見分けられる濃さにする。
fn bar_color(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_gray(0x0C)
    } else {
        Color32::from_gray(0xDC)
    }
}

fn target(pointer: Pos2, places: &[Place]) -> Option<Target> {
    places.iter().find_map(|place| {
        if place.bar.contains(pointer) {
            // タブの真ん中を越えたら、その後ろに入れる。
            let before = |rect: &&Rect| rect.center().x < pointer.x;
            let index = place.tabs.iter().filter(before).count();
            Some(Target::Bar(place.group, index))
        } else if place.body.contains(pointer) {
            Some(match drop_side(pointer, place.body) {
                Some(side) => Target::Edge(place.group, side),
                None => Target::Center(place.group),
            })
        } else {
            None
        }
    })
}

/// 引用した文章に、どのPDFの何ページかを付ける。AIのアプリに貼って質問するときに使う。
fn cite(text: &str, path: &Path, pages: &RangeInclusive<usize>) -> String {
    let quote: Vec<_> = text.lines().map(|line| format!("> {line}")).collect();
    let (first, last) = (pages.start() + 1, pages.end() + 1);
    let pages = if first == last {
        first.to_string()
    } else {
        format!("{first}〜{last}")
    };
    // 段落の間は1行空けないと、貼った先で1つの段落になる。
    let quote = quote.join("\n>\n");
    format!("{quote}\n\n{} の{pages}ページ\n", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::Anchor,
        outline::Heading,
        sidebar::LIST_TOP,
        target::{Area, Destination, Found, Link, Spotlight},
        text::{Glyph, PageText},
    };

    const SCREEN: Vec2 = Vec2::new(1000.0, 600.0);

    /// 操作を1フレームずつ渡すための、画面の代わり。
    struct Screen {
        ctx: egui::Context,
        workspace: Workspace,
        time: f64,
    }

    const A4: PageSize = PageSize {
        width: 595.0,
        height: 842.0,
    };

    impl Screen {
        /// 閉じて、起動し直した状態にする。読み込みはまだ終わっていない。
        fn restart(self) -> Self {
            let mut workspace = Workspace::new(
                Renderer::fake(),
                self.workspace.history,
                Sidebar::new(|| {}),
            );
            workspace.restore();
            Self {
                ctx: egui::Context::default(),
                workspace,
                time: 0.0,
            }
        }

        /// 読み込みを頼んだPDFを、読めたことにして表示する。
        fn load(&mut self) {
            let workspace = &mut self.workspace;
            for viewer in workspace.viewers.values_mut() {
                let document = workspace.documents.get_mut(&viewer.doc).unwrap();
                if document.loading {
                    document.sizes = Some(Ok(vec![A4; 10].into()));
                    viewer.opened(Ok(vec![A4; 10].into()));
                }
            }
            self.frame(Vec::new(), Modifiers::NONE);
            self.frame(Vec::new(), Modifiers::NONE);
        }

        /// 読み込みを頼んだPDFの名前。
        fn loading(&self) -> Vec<String> {
            let documents = self.workspace.documents.iter();
            let loading = documents.filter(|(_, document)| document.loading);
            let mut names: Vec<_> = loading.map(|(d, _)| self.workspace.label(*d)).collect();
            names.sort();
            names
        }

        fn new(files: &[&str]) -> Self {
            let mut workspace =
                Workspace::new(Renderer::fake(), History::default(), Sidebar::new(|| {}));
            // 区画の場所を決め打ちしているテストのために隠す。
            workspace.toggle_sidebar();
            for file in files {
                workspace.open(Path::new(file));
            }
            let size = PageSize {
                width: 595.0,
                height: 842.0,
            };
            for viewer in workspace.viewers.values_mut() {
                viewer.opened(Ok(vec![size; 10].into()));
            }
            let mut screen = Self {
                ctx: egui::Context::default(),
                workspace,
                time: 0.0,
            };
            screen.frame(Vec::new(), Modifiers::NONE);
            screen.frame(Vec::new(), Modifiers::NONE);
            screen
        }

        fn frame(&mut self, mut events: Vec<egui::Event>, modifiers: Modifiers) {
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            self.time += 0.1;
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let workspace = &mut self.workspace;
            workspace.filter_autoscroll_click(&self.ctx, &mut input);
            let mut output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| workspace.show(ui));
            });
            output.textures_delta.clear();
        }

        fn button(&mut self, pos: Pos2, button: egui::PointerButton, pressed: bool, m: Modifiers) {
            let event = egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: m,
            };
            self.frame(vec![egui::Event::PointerMoved(pos), event], m);
        }

        fn click(&mut self, pos: Pos2, button: egui::PointerButton) {
            self.frame(vec![egui::Event::PointerMoved(pos)], Modifiers::NONE);
            self.button(pos, button, true, Modifiers::NONE);
            self.button(pos, button, false, Modifiers::NONE);
        }

        /// 最初のページ全体を、6ページ目へのリンクにする。
        fn link_first_page(&mut self, tab: TabId) -> Destination {
            let to = Destination {
                page: 5,
                x: None,
                y: None,
            };
            self.workspace.viewers.get_mut(&tab).unwrap().linked(
                0,
                vec![Link {
                    area: Area {
                        left: 0.0,
                        top: 0.0,
                        right: A4.width,
                        bottom: A4.height,
                    },
                    target: crate::target::Target::Place(to),
                    color: None,
                }],
            );
            to
        }

        fn drag(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
            let primary = egui::PointerButton::Primary;
            self.frame(vec![egui::Event::PointerMoved(from)], modifiers);
            self.button(from, primary, true, modifiers);
            for step in 1..=4 {
                let pos = from + (to - from) * (step as f32 / 4.0);
                self.frame(vec![egui::Event::PointerMoved(pos)], modifiers);
            }
            self.button(to, primary, false, modifiers);
            // 並びが変わり、新しい場所が記録されるまで待つ。
            self.frame(Vec::new(), Modifiers::NONE);
            self.frame(Vec::new(), Modifiers::NONE);
        }

        /// `Ctrl`を押しながらキーを押す。
        fn key(&mut self, key: Key) {
            self.press(key, Modifiers::COMMAND);
        }

        fn press(&mut self, key: Key, modifiers: Modifiers) {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            self.frame(vec![event], modifiers);
            self.frame(Vec::new(), Modifiers::NONE);
        }

        /// タブの真ん中あたり。
        fn tab(&self, name: &str) -> Pos2 {
            let tab = self.id(name);
            let response = self.ctx.read_response(Id::unique(("tab", tab)));
            response.expect("タブが出ている").rect.center() - Vec2::new(10.0, 0.0)
        }

        /// 同じ名前のタブがいくつかあれば、最初に開いたもの。
        fn id(&self, name: &str) -> TabId {
            let workspace = &self.workspace;
            let tabs = workspace.viewers.iter();
            let tabs = tabs.filter(|(_, viewer)| workspace.label(viewer.doc) == name);
            tabs.map(|(tab, _)| *tab).min().expect("タブがある")
        }

        /// 左上から順の、各区画のタブの名前。`*`は表のタブ。
        fn names(&self) -> Vec<String> {
            let workspace = &self.workspace;
            let rect = Rect::from_min_size(Pos2::ZERO, SCREEN);
            let (groups, _) = workspace.panes.layout(rect, SASH);
            let describe = |(id, _): (GroupId, Rect)| {
                let group = workspace.panes.group(id);
                let name = |tab: &TabId| {
                    let mark = if group.active() == Some(*tab) {
                        "*"
                    } else {
                        ""
                    };
                    mark.to_owned() + &workspace.label(workspace.viewers[tab].doc)
                };
                group.tabs.iter().map(name).collect::<Vec<_>>().join(" ")
            };
            groups.into_iter().map(describe).collect()
        }
    }

    #[test]
    fn タブを端に落とすと分割し中央に落とすと移動する() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        assert_eq!(screen.names(), ["a.pdf *b.pdf"]);
        let right = Pos2::new(980.0, 300.0);
        screen.drag(screen.tab("a.pdf"), right, Modifiers::NONE);
        assert_eq!(screen.names(), ["*b.pdf", "*a.pdf"]);
        let bottom = Pos2::new(750.0, 590.0);
        screen.drag(screen.tab("b.pdf"), bottom, Modifiers::NONE);
        assert_eq!(screen.names(), ["*a.pdf", "*b.pdf"]);
        let center = Pos2::new(500.0, 150.0);
        screen.drag(screen.tab("b.pdf"), center, Modifiers::NONE);
        assert_eq!(screen.names(), ["a.pdf *b.pdf"]);
    }

    #[test]
    fn 帯の中で並べ替えられる() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf", "c.pdf"]);
        let end = Pos2::new(900.0, 15.0);
        screen.drag(screen.tab("a.pdf"), end, Modifiers::NONE);
        assert_eq!(screen.names(), ["b.pdf c.pdf *a.pdf"]);
    }

    #[test]
    fn 右に分割すると同じpdfの同じ場所が出る() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen
            .workspace
            .shown()
            .next()
            .unwrap()
            .scroll_to_part(0.5, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.key(Key::Backslash);
        assert_eq!(screen.names(), ["*a.pdf", "*a.pdf"]);
        assert_eq!(screen.workspace.documents.len(), 1);
        let places: Vec<_> = screen
            .workspace
            .shown()
            .map(|v| v.place.unwrap().top)
            .collect();
        assert_eq!(places[0].page, places[1].page);
        assert!(places[0].page > 0);
        assert!((places[0].part - places[1].part).abs() < 0.01, "{places:?}");

        // 片方だけ動かしても、もう片方は動かない。
        screen
            .workspace
            .shown()
            .next()
            .unwrap()
            .scroll_to_part(0.0, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let mut pages: Vec<_> = screen
            .workspace
            .shown()
            .map(|v| v.place.unwrap().top.page)
            .collect();
        pages.sort_unstable();
        assert_eq!(pages, [0, places[0].page]);
    }

    #[test]
    fn 閉じたpdfを開き直すと最後に使った区画の場所から始まる() {
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        let sizes: Arc<[PageSize]> = vec![size; 10].into();
        let mut screen = Screen::new(&["a.pdf"]);
        let path = screen.workspace.documents.values().next().unwrap();
        let path = path.path.clone();
        screen.workspace.history.opened(&path);
        // 左右に並べ、左は先頭のまま、使っている右だけを動かす。
        screen.key(Key::Backslash);
        let right = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&right).unwrap();
        viewer.scroll_to_part(0.5, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let place = screen.workspace.viewers[&right].place.unwrap();
        assert!(place.top.page > 0);
        assert_eq!(screen.workspace.history.place(&path), Some(place));

        screen.workspace.panes.focus(0);
        screen.key(Key::W);
        screen.key(Key::W);
        assert!(screen.workspace.documents.is_empty());
        screen.workspace.open(&path);
        let tab = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.opened(Ok(sizes));
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
        let again = screen.workspace.viewers[&tab].place.unwrap();
        assert!(again.top.page > 0, "{again:?}");
    }

    #[test]
    fn スライド表示の選択は同じpdfのタブにそろえて次も使う() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let (a, b) = (screen.id("a.pdf"), screen.id("b.pdf"));
        let path = |screen: &Screen, tab| {
            let doc = screen.workspace.viewers[&tab].doc;
            screen.workspace.documents[&doc].path.clone()
        };
        let (first, second) = (path(&screen, a), path(&screen, b));
        screen.workspace.history.opened(&first);
        screen.workspace.history.opened(&second);
        screen.workspace.activate(a);
        screen.key(Key::Backslash);
        let copy = screen.workspace.active().unwrap();
        assert_ne!(copy, a);
        screen.workspace.viewers.get_mut(&a).unwrap().slides_chosen = Some(true);
        screen.frame(Vec::new(), Modifiers::NONE);
        let slides = |screen: &Screen, tab| screen.workspace.viewers[&tab].is_slides();
        assert_eq!(
            [a, copy, b].map(|tab| slides(&screen, tab)),
            [true, true, false]
        );

        // 開き直して日時を記録し直しても、選んだものは残る。
        screen.workspace.history.opened(&first);
        assert_eq!(screen.workspace.history.slides(&first), Some(true));
        assert_eq!(screen.workspace.history.slides(&second), None);
        screen.workspace.close(a);
        screen.workspace.close(copy);
        screen.workspace.open(&first);
        let again = screen.workspace.active().unwrap();
        assert!(slides(&screen, again));
    }

    const REOPEN: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

    #[test]
    fn 重複を飛ばしてもpdfの履歴の順番は変わらない() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let a = screen.id("a.pdf");
        screen.workspace.dismiss(a);
        screen.workspace.open(Path::new("a.pdf"));
        screen.load();
        screen.workspace.open(Path::new("a.pdf"));
        screen.workspace.open(Path::new("b.pdf"));
        let files = |screen: &Screen| {
            screen
                .workspace
                .history
                .files()
                .map(|path| sidebar::name(path).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(files(&screen), ["b.pdf", "a.pdf"]);
        let a = screen.id("a.pdf");
        screen.press(Key::T, REOPEN);
        assert_eq!(files(&screen), ["b.pdf", "a.pdf"]);
        assert_eq!(screen.id("a.pdf"), a);
        assert!(screen.workspace.closed.is_empty());
    }

    #[test]
    fn 閉じたタブを逆の順に元の順番で開き直せる() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf", "c.pdf"]);
        let middle = screen.id("b.pdf");
        screen.workspace.activate(middle);
        screen.key(Key::W);
        screen.key(Key::W);
        assert_eq!(screen.names(), ["*a.pdf"]);
        screen.press(Key::T, REOPEN);
        assert_eq!(screen.names(), ["a.pdf *c.pdf"]);
        // 開き直す前に自分で開いていたら、増やさない。
        screen.workspace.open(Path::new("b.pdf"));
        screen.press(Key::T, REOPEN);
        assert_eq!(screen.names(), ["a.pdf c.pdf *b.pdf"]);
        assert!(screen.workspace.closed.is_empty());

        for _ in 0..3 {
            screen.key(Key::W);
        }
        assert_eq!(screen.names(), [""]);
        for _ in 0..4 {
            screen.press(Key::T, REOPEN);
        }
        assert_eq!(screen.names(), ["a.pdf c.pdf *b.pdf"]);
    }

    #[test]
    fn メニューを開いているときのescはメニューだけを閉じる() {
        let mut screen = Screen::new(&["a.pdf"]);
        refer(&mut screen, "a.pdf", 300.0);
        let pos = screen.tab("a.pdf");
        screen.click(pos, egui::PointerButton::Secondary);
        screen.frame(Vec::new(), Modifiers::NONE);
        assert!(egui::Popup::is_any_open(&screen.ctx));
        escape(&mut screen);
        assert!(!egui::Popup::is_any_open(&screen.ctx));
        assert!(screen.workspace.reference.is_some());
        escape(&mut screen);
        assert!(screen.workspace.reference.is_none());

        screen.key(Key::F);
        screen.click(Pos2::new(300.0, 400.0), egui::PointerButton::Primary);
        screen.click(pos, egui::PointerButton::Secondary);
        screen.frame(Vec::new(), Modifiers::NONE);
        let is_searching = |screen: &Screen| {
            let mut viewers = screen.workspace.viewers.values();
            viewers.any(Viewer::is_searching)
        };
        escape(&mut screen);
        assert!(is_searching(&screen));
        escape(&mut screen);
        assert!(!is_searching(&screen));
    }

    #[test]
    fn タブの右クリックからまとめて閉じて開き直せる() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf", "c.pdf"]);
        let mut choose = |tab: &str, item: usize| {
            let pos = screen.tab(tab);
            screen.click(pos, egui::PointerButton::Secondary);
            // 開いた大きさが決まるまで待つ。
            (0..20).for_each(|_| screen.frame(Vec::new(), Modifiers::NONE));
            let item = pos + Vec2::new(30.0, 16.0 + 20.0 * item as f32);
            screen.click(item, egui::PointerButton::Primary);
            (0..20).for_each(|_| screen.frame(Vec::new(), Modifiers::NONE));
            screen.names()
        };
        assert_eq!(choose("a.pdf", 1), ["*a.pdf"]);
        assert_eq!(choose("a.pdf", 2), ["a.pdf *c.pdf"]);
        assert_eq!(choose("a.pdf", 2), ["a.pdf *b.pdf c.pdf"]);
        assert_eq!(choose("c.pdf", 0), ["a.pdf *b.pdf"]);
        // 右クリックだけでは、表のタブは変わらない。
        assert_eq!(choose("a.pdf", 9), ["a.pdf *b.pdf"]);
    }

    #[test]
    fn 区画ごと閉じたタブは区画も元の側に作り直す() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        let right = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&right).unwrap();
        viewer.scroll_to_part(0.5, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let place = screen.workspace.viewers[&right].place;
        assert!(place.unwrap().top.page > 0);

        screen.key(Key::W);
        assert_eq!(screen.names(), ["*a.pdf"]);
        screen.press(Key::T, REOPEN);
        assert_eq!(screen.names(), ["*a.pdf", "*a.pdf"]);
        let again = screen.workspace.active().unwrap();
        assert_eq!(screen.workspace.viewers[&again].place, place);
        let rect = Rect::from_min_size(Pos2::ZERO, SCREEN);
        let (groups, _) = screen.workspace.panes.layout(rect, SASH);
        assert_eq!(groups[1].0, screen.workspace.panes.focused());
    }

    #[test]
    fn 起動し直すと分割とタブと場所が元に戻る() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf", "c.pdf"]);
        screen.drag(
            screen.tab("c.pdf"),
            Pos2::new(980.0, 300.0),
            Modifiers::NONE,
        );
        screen.key(Key::Backslash);
        let tab = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.set_zoom(2.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.scroll_to_part(0.5, 1.0);
        for _ in 0..3 {
            screen.frame(Vec::new(), Modifiers::NONE);
        }
        let names = screen.names();
        assert_eq!(names, ["a.pdf *b.pdf", "*c.pdf", "*c.pdf"]);
        let places = |screen: &mut Screen| -> Vec<_> {
            let shown: Vec<_> = screen.workspace.panes.shown().collect();
            let viewers = &screen.workspace.viewers;
            shown
                .iter()
                .map(|tab| viewers[tab].place.unwrap())
                .collect()
        };
        let before = places(&mut screen);
        assert!(before[0].top.page > 0 && before[0].width.is_some());

        let mut screen = screen.restart();
        assert_eq!(screen.names(), names);
        screen.frame(Vec::new(), Modifiers::NONE);
        // 裏のタブは、表に出るまで読まない。
        assert_eq!(screen.loading(), ["b.pdf", "c.pdf"]);
        // 読み込む前に閉じても、場所を忘れない。
        let mut screen = screen.restart();
        assert_eq!(places(&mut screen), before);
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.load();
        for (before, after) in before.iter().zip(places(&mut screen)) {
            assert_eq!(before.width, after.width);
            assert_eq!(before.top.page, after.top.page);
            assert!((before.top.part - after.top.part).abs() < 0.002);
            assert!((before.left - after.left).abs() < 0.002);
        }
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(screen.loading(), ["a.pdf", "b.pdf", "c.pdf"]);
    }

    #[test]
    fn 小窓の設定は開いている区画にすぐ効く() {
        let mut screen = Screen::new(&["a.pdf"]);
        let peeks = |screen: &mut Screen| {
            screen.frame(Vec::new(), Modifiers::NONE);
            screen.workspace.viewers.values().all(|viewer| viewer.peeks)
        };
        assert!(peeks(&mut screen));
        screen.workspace.history.set_peeks(false);
        assert!(!peeks(&mut screen));
        screen.workspace.history.set_peeks(true);
        assert!(peeks(&mut screen));
    }

    #[test]
    fn 引用には段落ごとの印とページが付く() {
        let path = Path::new(r"C:\資料\論文 1.pdf");
        assert_eq!(
            cite("一つめ。\n二つめ。", path, &(4..=4)),
            "> 一つめ。\n>\n> 二つめ。\n\nC:\\資料\\論文 1.pdf の5ページ\n"
        );
        assert!(cite("a", path, &(4..=6)).ends_with(" の5〜7ページ\n"));
    }

    #[test]
    fn 復元したうえで指定したpdfを表に出す() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]).restart();
        screen.workspace.open(Path::new("c.pdf"));
        assert_eq!(screen.names(), ["a.pdf b.pdf *c.pdf"]);
        // 裏に回ったPDFは読まない。
        screen.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(screen.loading(), ["c.pdf"]);
        // 前回のタブにあれば、増やさずにそのタブを出す。
        let mut screen = screen.restart();
        screen.workspace.open(Path::new("a.pdf"));
        assert_eq!(screen.names(), ["*a.pdf b.pdf c.pdf"]);
    }

    #[test]
    fn 見つからないpdfのタブも場所と一緒に残る() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let tab = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.scroll_to_part(0.5, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let place = screen.workspace.viewers[&tab].place;
        for _ in 0..2 {
            screen = screen.restart();
            let tab = screen.workspace.active().unwrap();
            let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
            viewer.opened(Err("読めない".to_owned().into()));
            screen.frame(Vec::new(), Modifiers::NONE);
            assert_eq!(screen.names(), ["a.pdf *b.pdf"]);
            assert_eq!(screen.workspace.viewers[&tab].place, place);
        }
    }

    #[test]
    fn サイドバーから最後に使った区画に開ける() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let old = std::path::absolute("old.pdf").unwrap();
        screen.workspace.history.opened(&old);
        screen.key(Key::Backslash);
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        assert_eq!(screen.names(), ["*a.pdf b.pdf", "*b.pdf"]);
        screen.key(Key::B);
        // 1行目はフォルダ、2行目がファイル。フォルダをたたむと、下の行はなくなる。
        let folder = Pos2::new(60.0, LIST_TOP + 12.0);
        let file = Pos2::new(60.0, LIST_TOP + 36.0);
        screen.click(folder, egui::PointerButton::Primary);
        screen.click(file, egui::PointerButton::Primary);
        assert_eq!(screen.names(), ["*a.pdf b.pdf", "*b.pdf"]);
        screen.click(folder, egui::PointerButton::Primary);
        screen.click(
            Pos2::new(60.0, LIST_TOP + 36.0),
            egui::PointerButton::Primary,
        );
        assert_eq!(screen.names(), ["a.pdf *old.pdf b.pdf", "*b.pdf"]);
        screen.key(Key::B);
        assert!(!screen.workspace.history.sidebar().shown);
    }

    #[test]
    fn 絞り込んでenterで開きescで元に戻せる() {
        let mut screen = Screen::new(&["a.pdf"]);
        for name in ["検定.pdf", "回帰.pdf"] {
            let path = std::path::absolute(name).unwrap();
            screen.workspace.history.opened(&path);
        }
        screen.key(Key::B);
        let filter = Pos2::new(100.0, (SWITCH_HEIGHT + LIST_TOP) / 2.0);
        let press = |screen: &mut Screen, key| {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            screen.frame(vec![event], Modifiers::NONE);
            screen.frame(Vec::new(), Modifiers::NONE);
        };
        let write = |screen: &mut Screen, text: &str| {
            screen.click(filter, egui::PointerButton::Primary);
            screen.frame(vec![egui::Event::Text(text.to_owned())], Modifiers::NONE);
        };
        write(&mut screen, "検定");
        press(&mut screen, Key::Escape);
        // 消えた後は、新しい順の先頭に戻る。
        let first = Pos2::new(60.0, LIST_TOP + 36.0);
        screen.click(first, egui::PointerButton::Primary);
        assert_eq!(screen.names(), ["a.pdf *回帰.pdf"]);
        write(&mut screen, "検定");
        press(&mut screen, Key::Enter);
        assert_eq!(screen.names(), ["a.pdf 回帰.pdf *検定.pdf"]);
    }

    #[test]
    fn 中ボタンのスクロールは押した区画だけで動きescやホイールで終わる() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        screen.load();
        let active = screen.workspace.active().unwrap();
        // 右の区画の真ん中。
        screen.click(Pos2::new(750.0, 200.0), egui::PointerButton::Middle);
        assert!(screen.workspace.viewers[&active].is_autoscrolling());
        let count = |screen: &Screen| {
            let viewers = screen.workspace.viewers.values();
            viewers.filter(|viewer| viewer.is_autoscrolling()).count()
        };
        assert_eq!(count(&screen), 1);
        screen.press(Key::Escape, Modifiers::NONE);
        assert_eq!(count(&screen), 0);
        // `Esc`で終えただけで、タブは閉じない。
        assert_eq!(screen.workspace.viewers.len(), 2);

        screen.click(Pos2::new(750.0, 200.0), egui::PointerButton::Middle);
        assert_eq!(count(&screen), 1);
        crate::wheel::leave(
            &screen.ctx,
            crate::slides::Rolled {
                notches: -1.0,
                fine: 0.0,
            },
        );
        screen.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(count(&screen), 0);
    }

    #[test]
    fn 中ボタンのスクロールを終えるクリックではリンクを開かない() {
        let start = Pos2::new(750.0, 200.0);
        for x in [750.0, 250.0] {
            let mut screen = Screen::new(&["a.pdf"]);
            screen.key(Key::Backslash);
            screen.load();
            let right = screen.workspace.active().unwrap();
            let left = screen.id("a.pdf");
            let target = if x == start.x { right } else { left };
            screen.link_first_page(target);
            screen.click(start, egui::PointerButton::Middle);
            assert!(screen.workspace.viewers[&right].is_autoscrolling());

            let click_link = |screen: &mut Screen| {
                let at = Pos2::new(x, start.y);
                let primary = egui::PointerButton::Primary;
                let ctrl = Modifiers::COMMAND;
                screen.button(at, primary, true, ctrl);
                screen.button(at, primary, false, ctrl);
            };
            click_link(&mut screen);
            assert!(!screen.workspace.viewers[&right].is_autoscrolling());
            assert!(screen.workspace.reference_tab().is_none(), "x={x}");

            click_link(&mut screen);
            assert!(screen.workspace.reference_tab().is_some(), "x={x}");
        }
    }

    #[test]
    fn 中ボタンスクロール中でも本文に張り出した分割境界をドラッグできる() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        screen.load();
        let right = screen.workspace.active().unwrap();
        let middle = egui::PointerButton::Middle;
        screen.click(Pos2::new(750.0, 200.0), middle);
        assert!(screen.workspace.viewers[&right].is_autoscrolling());

        let whole = Rect::from_min_size(Pos2::ZERO, SCREEN);
        let (_, before) = screen.workspace.panes.layout(whole, SASH);
        let boundary = before[0].rect;
        let from = Pos2::new(boundary.max.x + 1.0, boundary.center().y);
        screen.drag(from, from + Vec2::new(80.0, 0.0), Modifiers::NONE);

        let (_, after) = screen.workspace.panes.layout(whole, SASH);
        assert!(after[0].rect.center().x > boundary.center().x + 40.0);
        assert!(!screen.workspace.viewers[&right].is_autoscrolling());
    }

    #[test]
    fn 中ボタンを押したまま移動して離すと同じフレームの左クリックでリンクを開く() {
        for batched in [false, true] {
            let mut screen = Screen::new(&["a.pdf"]);
            screen.key(Key::Backslash);
            screen.load();
            let left = screen.id("a.pdf");
            let right = screen.workspace.active().unwrap();
            let to = screen.link_first_page(left);
            let start = Pos2::new(750.0, 200.0);
            let far = Pos2::new(750.0, 400.0);
            let middle = egui::PointerButton::Middle;
            screen.button(start, middle, true, Modifiers::NONE);
            assert!(screen.workspace.viewers[&right].is_autoscrolling());

            let mut events = Vec::new();
            let moved = egui::Event::PointerMoved(far);
            if batched {
                events.push(moved);
            } else {
                screen.frame(vec![moved], Modifiers::NONE);
            }
            let left_page = Pos2::new(250.0, 200.0);
            events.extend([
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: middle,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::PointerMoved(left_page),
                egui::Event::PointerButton {
                    pos: left_page,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: left_page,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]);
            screen.frame(events, Modifiers::NONE);
            assert!(!screen.workspace.viewers[&right].is_autoscrolling());
            assert!(
                screen
                    .workspace
                    .renderer
                    .asked()
                    .iter()
                    .any(|(tab, ask)| *tab == left
                        && matches!(ask, Ask::Spotlight(Goal::To(goal)) if *goal == to)),
                "batched={batched}"
            );
        }
    }

    #[test]
    fn 停止クリックと次のクリックが同じフレームでもリンクを開く() {
        click_after_autoscroll(false);
    }

    #[test]
    fn escと同じフレームのクリックでリンクを開く() {
        click_after_autoscroll(true);
    }

    fn click_after_autoscroll(escape: bool) {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        screen.load();
        let left = screen.id("a.pdf");
        let right = screen.workspace.active().unwrap();
        let to = screen.link_first_page(left);
        screen.click(Pos2::new(750.0, 200.0), egui::PointerButton::Middle);
        assert!(screen.workspace.viewers[&right].is_autoscrolling());

        let pos = Pos2::new(250.0, 200.0);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut events = vec![egui::Event::PointerMoved(pos)];
        if escape {
            events.push(egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        } else {
            events.extend([click(true), click(false)]);
        }
        events.extend([click(true), click(false)]);
        screen.frame(events, Modifiers::NONE);
        assert!(!screen.workspace.viewers[&right].is_autoscrolling());
        let asked = screen.workspace.renderer.asked();
        assert!(
            asked.iter().any(|(tab, ask)| *tab == left
                && matches!(ask, Ask::Spotlight(Goal::To(goal)) if *goal == to)),
            "escape={escape}"
        );
    }

    #[test]
    fn 中ボタンのスクロールを終えるクリックではどの区画でも文字を選び始めない() {
        let start = Pos2::new(750.0, 200.0);
        for x in [750.0, 250.0] {
            let mut screen = Screen::new(&["a.pdf"]);
            screen.key(Key::Backslash);
            screen.load();
            let right = screen.workspace.active().unwrap();
            let target = if x == start.x {
                right
            } else {
                screen.id("a.pdf")
            };
            screen.click(start, egui::PointerButton::Middle);
            assert!(screen.workspace.viewers[&right].is_autoscrolling());

            let at = Pos2::new(x, start.y);
            let primary = egui::PointerButton::Primary;
            screen.button(at, primary, true, Modifiers::NONE);
            assert!(!screen.workspace.viewers[&right].is_autoscrolling());
            assert!(!screen.workspace.viewers[&target].is_selecting());
            screen.button(at, primary, false, Modifiers::NONE);

            screen.button(at, primary, true, Modifiers::NONE);
            assert!(screen.workspace.viewers[&target].is_selecting());
        }
    }

    /// `a.pdf`と`b.pdf`を開き、`c.pdf`を履歴の一番上に残した画面。
    fn listed() -> Screen {
        let files = ["a.pdf", "b.pdf", "c.pdf"];
        let mut screen = Screen::new(&files);
        for file in files {
            let path = std::path::absolute(file).unwrap();
            screen.workspace.history.opened(&path);
        }
        screen.key(Key::W);
        screen.key(Key::B);
        screen.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(screen.names(), ["a.pdf *b.pdf"]);
        screen
    }

    /// 履歴の`row`番目のPDFの行。その上には、フォルダの見出しがある。
    fn row(row: usize) -> Pos2 {
        Pos2::new(
            100.0,
            sidebar::LIST_TOP + sidebar::ROW_HEIGHT * (row as f32 + 1.5),
        )
    }

    #[test]
    fn 一覧のpdfを落とした所に開ける() {
        let bar = TAB_HEIGHT / 2.0;
        // 区画は、横が240から1000まで。
        for (to, names) in [
            (Pos2::new(620.0, 350.0), vec!["a.pdf b.pdf *c.pdf"]),
            (Pos2::new(980.0, 350.0), vec!["a.pdf *b.pdf", "*c.pdf"]),
            (Pos2::new(260.0, 350.0), vec!["*c.pdf", "a.pdf *b.pdf"]),
            (Pos2::new(245.0, bar), vec!["*c.pdf a.pdf b.pdf"]),
            // 一覧の上で離したら、何もしない。
            (Pos2::new(100.0, 400.0), vec!["a.pdf *b.pdf"]),
        ] {
            let mut screen = listed();
            screen.drag(row(0), to, Modifiers::NONE);
            assert_eq!(screen.names(), names, "{to}");
            assert!(screen.workspace.dragging.is_none());
        }
        // 押しただけなら、今までどおり開く。
        let mut screen = listed();
        screen.click(row(0), egui::PointerButton::Primary);
        assert_eq!(screen.names(), ["a.pdf b.pdf *c.pdf"]);
    }

    #[test]
    fn 開いているpdfを一覧から落とすと並べるか今のタブを使う() {
        let (center, edge) = (Pos2::new(620.0, 350.0), Pos2::new(980.0, 350.0));
        // 履歴は、`c.pdf`、`b.pdf`、`a.pdf`の順。
        let mut screen = listed();
        screen.drag(row(2), center, Modifiers::NONE);
        assert_eq!(screen.names(), ["*a.pdf b.pdf"]);
        let mut screen = listed();
        let end = Pos2::new(900.0, TAB_HEIGHT / 2.0);
        screen.drag(row(2), end, Modifiers::NONE);
        assert_eq!(screen.names(), ["b.pdf *a.pdf"]);
        let mut screen = listed();
        screen.drag(row(1), edge, Modifiers::NONE);
        assert_eq!(screen.names(), ["a.pdf *b.pdf", "*b.pdf"]);
    }

    #[test]
    fn 何も開いていなければ端に落としても区画を増やさない() {
        let mut screen = listed();
        screen.key(Key::W);
        screen.key(Key::W);
        screen.drag(row(0), Pos2::new(980.0, 350.0), Modifiers::NONE);
        assert_eq!(screen.names(), ["*c.pdf"]);
    }

    #[test]
    fn 一覧からのドラッグはescで取りやめる() {
        let mut screen = listed();
        let primary = egui::PointerButton::Primary;
        let to = Pos2::new(620.0, 350.0);
        screen.frame(vec![egui::Event::PointerMoved(row(0))], Modifiers::NONE);
        screen.button(row(0), primary, true, Modifiers::NONE);
        screen.frame(vec![egui::Event::PointerMoved(to)], Modifiers::NONE);
        assert!(screen.workspace.dragging.is_some());
        screen.press(Key::Escape, Modifiers::NONE);
        screen.button(to, primary, false, Modifiers::NONE);
        assert_eq!(screen.names(), ["a.pdf *b.pdf"]);
    }

    #[test]
    fn 左上のボタンでサイドバーを開閉できる() {
        let mut screen = Screen::new(&["a.pdf"]);
        let button = Pos2::new(15.0, 15.0);
        assert!(!screen.workspace.history.sidebar().shown);
        // ボタンとタブは重ならない。
        assert!(screen.tab("a.pdf").x > TOGGLE_WIDTH);
        for shown in [true, false] {
            screen.click(button, egui::PointerButton::Primary);
            assert_eq!(screen.workspace.history.sidebar().shown, shown);
            screen.frame(Vec::new(), Modifiers::NONE);
        }
        assert_eq!(screen.names(), ["*a.pdf"]);
    }

    #[test]
    fn サイドバーの幅と表示は次の起動でも変わらない() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::B);
        screen.frame(Vec::new(), Modifiers::NONE);
        let edge = Pos2::new(240.0, 300.0);
        screen.drag(edge, Pos2::new(400.0, 300.0), Modifiers::NONE);
        assert_eq!(screen.workspace.history.sidebar().width, 400.0);
        // 狭くしすぎても消えず、広げすぎても資料が残る。
        screen.drag(
            Pos2::new(400.0, 300.0),
            Pos2::new(5.0, 300.0),
            Modifiers::NONE,
        );
        assert_eq!(screen.workspace.history.sidebar().width, SIDEBAR_MIN);
        let far = Pos2::new(990.0, 300.0);
        screen.drag(Pos2::new(SIDEBAR_MIN, 300.0), far, Modifiers::NONE);
        assert_eq!(screen.workspace.history.sidebar().width, 600.0);
        let screen = screen.restart();
        assert!(screen.workspace.history.sidebar().shown);
        assert_eq!(screen.workspace.history.sidebar().width, 600.0);
    }

    #[test]
    fn ctrlを押しながら落とすと複製する() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let right = Pos2::new(980.0, 300.0);
        screen.drag(screen.tab("b.pdf"), right, Modifiers::COMMAND);
        assert_eq!(screen.names(), ["a.pdf *b.pdf", "*b.pdf"]);
    }

    #[test]
    fn 同じpdfがある区画に移すと1枚にまとまる() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        let tab = screen.workspace.active().unwrap();
        let group = screen.names().len();
        assert_eq!(group, 2);
        let other = screen.workspace.panes.shown().find(|t| *t != tab).unwrap();
        let other = screen.workspace.panes.group_of(other).unwrap();
        screen.workspace.drop_tab(tab, Target::Center(other), false);
        assert_eq!(screen.names(), ["*a.pdf"]);
        assert_eq!(screen.workspace.viewers.len(), 1);
    }

    #[test]
    fn 単独のタブを自分の端に落としても別の区画は閉じない() {
        let mut screen = Screen::new(&["a.pdf"]);
        let left = screen.workspace.active().unwrap();
        let left_group = screen.workspace.panes.focused();
        screen.workspace.split(Side::Right);
        let right = screen.workspace.active().unwrap();
        let right_group = screen.workspace.panes.focused();
        screen
            .workspace
            .drop_tab(left, Target::Edge(left_group, Side::Right), false);
        assert_eq!(screen.workspace.panes.group_of(left), Some(left_group));
        assert_eq!(screen.workspace.panes.group_of(right), Some(right_group));
        assert_eq!(screen.workspace.viewers.len(), 2);
    }

    #[test]
    fn 同じpdfの区画が並んでも同じページは1回だけ頼む() {
        let mut screen = Screen::new(&["a.pdf"]);
        let one = screen.workspace.renderer.requested();
        screen.workspace.split_in_four();
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
        let four = screen.workspace.renderer.requested();
        // 幅が半分になるので内容は違うが、件数は増えない。
        assert!(!one.is_empty());
        assert!(four.len() <= one.len() + 2, "{} {}", one.len(), four.len());
        for (index, job) in four.iter().enumerate() {
            assert!(!four[..index].iter().any(|other| job.same_picture(other)));
        }
    }

    #[test]
    fn 履歴から消したpdfは復元しても履歴に戻らない() {
        let mut screen = Screen::new(&["a.pdf"]);
        let path = std::path::absolute("a.pdf").unwrap();
        screen.workspace.history.opened(&path);
        screen.workspace.history.remove(&path);
        screen.frame(Vec::new(), Modifiers::NONE);
        let screen = screen.restart();
        assert_eq!(screen.names(), ["*a.pdf"]);
        assert!(screen.workspace.documents.values().all(|d| !d.opening));
        assert_eq!(screen.workspace.history.files().count(), 0);
    }

    #[derive(Debug)]
    struct Dropped(&'static str);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            Path::new(self.0)
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("読まない".to_owned())
        }
    }

    #[test]
    fn ウィンドウに落としたpdfは使っている区画で開く() {
        let mut screen = Screen::new(&["a.pdf"]);
        screen.key(Key::Backslash);
        let input = egui::RawInput {
            dropped_files: vec![Arc::new(Dropped("b.pdf")), Arc::new(Dropped("c.pdf"))],
            ..Default::default()
        };
        let workspace = &mut screen.workspace;
        let mut output = screen.ctx.run_ui(input, |ui| workspace.show(ui));
        output.textures_delta.clear();
        assert_eq!(screen.names(), ["*a.pdf", "a.pdf b.pdf *c.pdf"]);
    }

    #[test]
    fn 落としたフォルダの中のpdfを一覧から開ける() {
        let root = std::env::temp_dir().join(format!("pdf-viewer-drop-{}", std::process::id()));
        std::fs::create_dir_all(root.join("講義")).unwrap();
        for file in ["講義/第1回.pdf", "b.pdf"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let mut screen = Screen::new(&["a.pdf"]);
        screen.workspace.open(&root);
        assert_eq!(screen.names(), ["*a.pdf"]);
        // 裏で探し終わるまで待つ。
        let row = |index: usize| Pos2::new(60.0, LIST_TOP + 12.0 + 24.0 * index as f32);
        for _ in 0..100 {
            screen.frame(Vec::new(), Modifiers::NONE);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::fs::remove_dir_all(&root).unwrap();
        // 上から、開いたフォルダ、講義、第1回、b。
        let primary = egui::PointerButton::Primary;
        screen.click(row(2), primary);
        assert_eq!(screen.names(), ["a.pdf *第1回.pdf"]);
        // 講義をたたむと、すぐ下がbになる。
        screen.click(row(1), primary);
        screen.click(row(2), primary);
        assert_eq!(screen.names(), ["a.pdf 第1回.pdf *b.pdf"]);
        screen.drag(row(2), Pos2::new(980.0, 300.0), Modifiers::NONE);
        assert_eq!(screen.names(), ["a.pdf 第1回.pdf *b.pdf", "*b.pdf"]);
        let screen = screen.restart();
        assert_eq!(screen.workspace.history.folder(), root.to_str());
        assert_eq!(screen.workspace.history.sidebar().page, Page::Folder);
    }

    #[test]
    fn 今のpdfのフォルダを一覧で開ける() {
        let root = std::env::temp_dir().join(format!("pdf-viewer-current-{}", std::process::id()));
        let out = root.join("訳").join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut files: Vec<_> = (0..60)
            .map(|index| root.join(format!("{index}.pdf")))
            .collect();
        files.push(out.join("main.pdf"));
        for file in &files {
            std::fs::write(file, "").unwrap();
        }
        let primary = egui::PointerButton::Primary;
        let wait = |screen: &mut Screen| {
            (0..20).for_each(|_| screen.frame(Vec::new(), Modifiers::NONE));
        };
        let main = files[60].to_str().unwrap().to_owned();
        let last = files[59].to_str().unwrap().to_owned();
        let mut screen = Screen::new(&["a.pdf", &main]);
        let folder = |screen: &Screen| screen.workspace.history.folder().map(str::to_owned);
        // タブの右クリックから。区切りの下の、最初の項目。
        let pos = screen.tab("main.pdf");
        screen.click(pos, egui::PointerButton::Secondary);
        wait(&mut screen);
        screen.click(pos + Vec2::new(30.0, 100.0), primary);
        wait(&mut screen);
        assert_eq!(folder(&screen).as_deref(), out.to_str());
        let state = screen.workspace.history.sidebar();
        assert!(state.shown && state.page == Page::Folder);

        // 「変更」のメニューから。
        let change = Pos2::new(state.width - 20.0, LIST_TOP + 12.0);
        let choose = |screen: &mut Screen, item: usize| {
            screen.click(change, primary);
            wait(screen);
            assert!(egui::Popup::is_any_open(&screen.ctx));
            screen.click(change + Vec2::new(20.0, 28.0 + 24.0 * item as f32), primary);
            wait(screen);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
        };
        choose(&mut screen, 1);
        assert_eq!(
            folder(&screen),
            out.parent().unwrap().to_str().map(str::to_owned)
        );
        choose(&mut screen, 0);
        assert_eq!(folder(&screen).as_deref(), out.to_str());

        // 長い一覧の一番下にあるPDFも、見える所に出る。
        screen.workspace.open(Path::new(&last));
        choose(&mut screen, 0);
        assert_eq!(folder(&screen).as_deref(), root.to_str());
        // 裏で探し終わるまで待つ。
        for _ in 0..100 {
            screen.frame(Vec::new(), Modifiers::NONE);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let bottom = SCREEN.y - 32.0 - 12.0;
        screen.click(screen.tab("a.pdf"), primary);
        screen.click(Pos2::new(60.0, bottom), primary);
        assert_eq!(screen.names(), ["a.pdf main.pdf *59.pdf"]);

        // PDFを開いていなければ、押しても替わらない。
        (0..3).for_each(|_| screen.key(Key::W));
        assert_eq!(screen.names(), [""]);
        screen.click(change, primary);
        wait(&mut screen);
        screen.click(change + Vec2::new(20.0, 28.0), primary);
        wait(&mut screen);
        assert_eq!(folder(&screen).as_deref(), root.to_str());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn 閉じたpdfは手放し最後まで閉じても動く() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        assert_eq!(screen.names(), ["*a.pdf b.pdf"]);
        screen.click(screen.tab("b.pdf"), egui::PointerButton::Middle);
        assert_eq!(screen.names(), ["*a.pdf"]);
        assert_eq!(screen.workspace.documents.len(), 1);
        screen.key(Key::W);
        assert_eq!(screen.names(), [""]);
        assert!(screen.workspace.documents.is_empty());
        screen.key(Key::W);
        screen.key(Key::Backslash);
    }

    #[test]
    fn 閉じたタブのリンク読み取りだけ取り消す() {
        let mut screen = Screen::new(&["a.pdf"]);
        let workspace = &mut screen.workspace;
        let left = workspace.active().unwrap();
        let doc = workspace.viewers[&left].doc;
        workspace.split(Side::Right);
        let right = workspace.active().unwrap();
        workspace.renderer.ask(doc, left, Ask::Links(1));
        workspace.renderer.ask(doc, right, Ask::Links(2));
        workspace.renderer.read_links(doc, left, vec![3, 4]);
        workspace.renderer.read_links(doc, right, vec![5, 6]);
        workspace.dismiss(left);
        assert!(workspace.documents.contains_key(&doc));
        assert_eq!(
            workspace.renderer.pending_link_reads(),
            [(doc, right, 2), (doc, right, 5), (doc, right, 6)]
        );
    }

    #[test]
    fn 同じ名前のときだけフォルダ名を付ける() {
        let mut screen = Screen::new(&["x/main.pdf", "y/main.pdf", "x/other.pdf"]);
        let expected = ["main.pdf — x main.pdf — y *other.pdf"];
        assert_eq!(screen.names(), expected);
        // 開いているPDFをもう一度開くと、そのタブが表に出る。
        screen.workspace.open(Path::new("x/main.pdf"));
        let expected = ["*main.pdf — x main.pdf — y other.pdf"];
        assert_eq!(screen.names(), expected);
    }

    #[test]
    fn 同名のpdfがドライブの直下にあるときはドライブのルートを付ける() {
        let screen = Screen::new(&[r"C:\main.pdf", r"C:\docs\main.pdf"]);
        assert_eq!(screen.names(), [r"main.pdf — C:\ *main.pdf — docs"]);
    }

    /// `name`のタブの、最初のページの左上あたりに参照を置き、`Ctrl`を押しながらクリックする。
    fn refer(screen: &mut Screen, name: &str, x: f32) {
        let tab = screen.id(name);
        let area = Area {
            left: 0.0,
            top: 0.0,
            right: 600.0,
            bottom: 800.0,
        };
        let to = Destination {
            page: 5,
            x: None,
            y: Some(100.0),
        };
        let target = crate::target::Target::Place(to);
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.linked(
            0,
            vec![Link {
                area,
                target,
                color: None,
            }],
        );
        let pos = Pos2::new(x, 200.0);
        let ctrl = Modifiers::COMMAND;
        screen.frame(vec![egui::Event::PointerMoved(pos)], ctrl);
        screen.button(pos, egui::PointerButton::Primary, true, ctrl);
        screen.button(pos, egui::PointerButton::Primary, false, ctrl);
        // 描画スレッドの代わりに、飛び先を答える。
        if let Some(tab) = screen.workspace.reference_tab() {
            let spotlight = Spotlight {
                page: 5,
                area,
                title: None,
                band: false,
                gap: area.top,
                lane: None,
                margin: None,
            };
            let found = Event::Found {
                tab,
                goal: Goal::To(to),
                spotlight,
                reference: screen.workspace.reference_request,
            };
            screen.workspace.handle(&screen.ctx, found);
        }
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
    }

    fn escape(screen: &mut Screen) {
        let event = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        screen.frame(vec![event], Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
    }

    /// サイドバーに目次を出し、`titles`を答える。
    fn show_outline(screen: &mut Screen, titles: &[&str]) {
        screen.load();
        screen.key(Key::B);
        let switch = screen
            .ctx
            .read_response(Id::unique(("sidebar switch", Page::Outline)));
        let switch = switch.expect("切り替えが出ている").rect.center();
        screen.workspace.renderer.asked();
        screen.click(switch, egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        answer_outline(screen, titles);
        screen.frame(Vec::new(), Modifiers::NONE);
    }

    /// 目次を1回だけ頼まれたことを確かめて、答える。
    fn answer_outline(screen: &mut Screen, titles: &[&str]) {
        let asked = screen.workspace.renderer.asked();
        let asked = asked.iter().filter(|(_, ask)| *ask == Ask::Outline);
        assert_eq!(asked.count(), 1);
        let headings = titles.iter().enumerate().map(|(index, title)| Heading {
            title: (*title).to_owned(),
            level: 0,
            place: Some((index, 0.0)),
        });
        let headings = headings.collect();
        let tab = screen.workspace.active().unwrap();
        let doc = screen.workspace.viewers[&tab].doc;
        screen
            .workspace
            .handle(&screen.ctx, Event::Outline { doc, headings });
    }

    /// 目次の`row`行目。
    fn heading(row: usize) -> Pos2 {
        Pos2::new(100.0, LIST_TOP + 12.0 + 24.0 * row as f32)
    }

    #[test]
    fn 目次の見出しをクリックすると飛びctrlなら横に出す() {
        let mut screen = Screen::new(&["a.pdf"]);
        show_outline(&mut screen, &["はじめに", "方法"]);
        let body = screen.workspace.active().unwrap();
        screen.click(heading(1), egui::PointerButton::Primary);
        let jumps = |screen: &Screen| {
            let asked = screen.workspace.renderer.asked().into_iter();
            let jump = |(_, ask): &(TabId, Ask)| matches!(ask, Ask::Heading(_));
            asked.filter(jump).collect::<Vec<_>>()
        };
        assert_eq!(jumps(&screen), [(body, Ask::Heading(1))]);

        let ctrl = Modifiers::COMMAND;
        screen.button(heading(0), egui::PointerButton::Primary, true, ctrl);
        screen.button(heading(0), egui::PointerButton::Primary, false, ctrl);
        let reference = screen.workspace.reference_tab().unwrap();
        assert_eq!(jumps(&screen), [(reference, Ask::Heading(0))]);
        assert_eq!(screen.workspace.active(), Some(body));
    }

    #[test]
    fn 目次は使っている区画のpdfのもので読み直すと新しくする() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        show_outline(&mut screen, &["bの見出し"]);
        let titles = |screen: &Screen| {
            let documents = screen.workspace.documents.values();
            let outlines = documents.filter_map(|own| own.outline.as_ref());
            let titles = outlines.flat_map(Outline::titles);
            let mut titles: Vec<_> = titles.map(str::to_owned).collect();
            titles.sort();
            titles
        };
        assert_eq!(titles(&screen), ["bの見出し"]);
        // 別のタブに移ると、そのPDFの目次を読む。戻ったときは読み直さない。
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        screen.load();
        answer_outline(&mut screen, &["aの見出し"]);
        screen.click(screen.tab("b.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        let asked = screen.workspace.renderer.asked();
        assert!(!asked.iter().any(|(_, ask)| *ask == Ask::Outline));

        // 読み直しても、新しい目次が届くまでは前のものを出しておく。
        let doc = screen.workspace.viewers[&screen.id("b.pdf")].doc;
        let sizes = Ok(vec![A4; 10]);
        screen
            .workspace
            .handle(&screen.ctx, Event::Opened { doc, sizes });
        screen.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(titles(&screen), ["aの見出し", "bの見出し"]);
        answer_outline(&mut screen, &["bの新しい見出し"]);
        assert_eq!(titles(&screen), ["aの見出し", "bの新しい見出し"]);
    }

    #[test]
    fn 検索の欄は使っている区画に出てescで先に閉じる() {
        let mut screen = Screen::new(&["a.pdf"]);
        let body = screen.workspace.active().unwrap();
        refer(&mut screen, "a.pdf", 200.0);
        screen.key(Key::F);
        let searching = |screen: &Screen| {
            let viewers = screen.workspace.viewers.values();
            let open = viewers.filter(|viewer| viewer.is_searching());
            open.map(|viewer| viewer.tab).collect::<Vec<_>>()
        };
        assert_eq!(searching(&screen), [body]);
        // 欄に入力できる。もう一度押しても、欄は1つのまま。
        assert!(screen.workspace.typing);
        screen.key(Key::F);
        assert_eq!(searching(&screen), [body]);
        escape(&mut screen);
        assert_eq!((searching(&screen), screen.names().len()), (vec![], 2));

        // 本文をクリックして欄から離れていても、Escは先に検索を閉じる。
        screen.key(Key::F);
        screen.click(Pos2::new(200.0, 500.0), egui::PointerButton::Primary);
        assert!(!screen.workspace.typing);
        escape(&mut screen);
        assert_eq!((searching(&screen), screen.names().len()), (vec![], 2));
        escape(&mut screen);
        assert_eq!(screen.names(), ["*a.pdf"]);
    }

    #[test]
    fn 参照は本文を動かさず横の同じ区画に出てescで閉じる() {
        let mut screen = Screen::new(&["a.pdf"]);
        let body = screen.workspace.active().unwrap();
        for _ in 0..3 {
            refer(&mut screen, "a.pdf", 200.0);
            assert_eq!(screen.names(), ["*a.pdf", "*a.pdf"]);
            // 本文の位置も、使っている区画も変わらない。
            assert_eq!(screen.workspace.active(), Some(body));
            assert_eq!(screen.workspace.viewers[&body].place.unwrap().top.page, 0);
            let reference = screen.workspace.reference_tab().unwrap();
            let place = screen.workspace.viewers[&reference].place.unwrap();
            assert!((4..=5).contains(&place.top.page), "{place:?}");
        }
        escape(&mut screen);
        assert_eq!(screen.names(), ["*a.pdf"]);
        assert_eq!(screen.workspace.active(), Some(body));
        // 参照用区画がなければ、何も閉じない。
        escape(&mut screen);
        assert_eq!(screen.names(), ["*a.pdf"]);
    }

    #[test]
    fn 別のpdfの参照も同じ区画に出る() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        refer(&mut screen, "b.pdf", 200.0);
        assert_eq!(screen.names(), ["a.pdf *b.pdf", "*b.pdf"]);
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        refer(&mut screen, "a.pdf", 200.0);
        assert_eq!(screen.names(), ["*a.pdf b.pdf", "*a.pdf"]);
        assert_eq!(screen.workspace.viewers.len(), 3);
    }

    #[test]
    fn 参照先に再利用した通常タブを保存し閉じずに残す() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf", "c.pdf"]);
        let a = screen.id("a.pdf");
        let b = screen.id("b.pdf");
        let c = screen.id("c.pdf");
        let source = screen.workspace.panes.focused();
        let to = Ask::Heading(0);
        screen.workspace.refer(b, to);
        let temporary = screen.workspace.reference_tab().unwrap();
        let group = screen.workspace.panes.group_of(temporary).unwrap();
        screen.workspace.panes.focus(group);
        screen.workspace.open(Path::new("a.pdf"));
        let existing = screen.workspace.active().unwrap();
        let original_place = screen.workspace.viewers[&existing].place;
        screen.workspace.renderer.asked();

        screen.workspace.refer(a, to);
        assert_eq!(screen.workspace.panes.group(group).tabs, [existing]);
        assert!(!screen.workspace.viewers.contains_key(&temporary));
        assert_eq!(screen.workspace.renderer.asked(), [(existing, to)]);
        assert_eq!(screen.workspace.panes.focused(), source);
        screen.workspace.viewers.get_mut(&existing).unwrap().place = Some(Spot {
            top: Anchor {
                page: 5,
                part: 0.0,
                gap: 0.0,
            },
            left: 0.0,
            width: None,
            fit: None,
        });
        screen.workspace.remember();
        let expected = screen.workspace.panes.save(|tab| {
            let viewer = &screen.workspace.viewers[&tab];
            Some(Tab {
                path: screen.workspace.documents[&viewer.doc]
                    .path
                    .to_string_lossy()
                    .into_owned(),
                place: if tab == existing {
                    original_place
                } else {
                    viewer.place
                },
            })
        });
        assert_eq!(screen.workspace.history.session(), Some(expected));

        screen.workspace.refer(c, to);
        let temporary = screen.workspace.reference_tab().unwrap();
        assert_eq!(screen.workspace.panes.group_of(existing), Some(group));
        screen.workspace.refer(a, to);
        assert!(!screen.workspace.viewers.contains_key(&temporary));
        escape(&mut screen);
        assert!(screen.workspace.reference.is_none());
        assert_eq!(screen.workspace.panes.group(group).tabs, [existing]);
    }

    fn 参照用区画に通常タブを開く(screen: &mut Screen) -> (TabId, TabId, GroupId) {
        let a = screen.id("a.pdf");
        let b = screen.id("b.pdf");
        screen.workspace.refer(b, Ask::Heading(0));
        let temporary = screen.workspace.reference_tab().unwrap();
        let group = screen.workspace.panes.group_of(temporary).unwrap();
        screen.workspace.panes.focus(group);
        screen.workspace.open(Path::new("a.pdf"));
        let existing = screen.workspace.active().unwrap();
        screen.load();
        (a, existing, group)
    }

    #[test]
    fn 参照用区画の通常タブからも参照は横に出す() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let (_, from, group) = 参照用区画に通常タブを開く(&mut screen);
        let to = Destination {
            page: 5,
            x: None,
            y: None,
        };
        screen.workspace.refer(from, Ask::Spotlight(Goal::To(to)));
        let destination = screen.workspace.reference_tab().unwrap();
        assert_ne!(screen.workspace.panes.group_of(destination), Some(group));
        assert_eq!(screen.workspace.panes.group_of(from), Some(group));
        assert_eq!(screen.workspace.active(), Some(from));

        let group = screen.workspace.panes.group_of(destination).unwrap();
        screen
            .workspace
            .refer(destination, Ask::Spotlight(Goal::To(to)));
        let next = screen.workspace.reference_tab().unwrap();
        assert_ne!(screen.workspace.panes.group_of(next), Some(group));
        assert_eq!(screen.workspace.panes.group_of(destination), Some(group));
        assert_eq!(screen.workspace.active(), Some(destination));
    }

    #[test]
    fn 参照を終えた通常タブは古い応答や適用前のジャンプで動かない() {
        let mut pages = Vec::new();
        for switch in [false, true] {
            for late in [true, false] {
                let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
                let b = screen.id("b.pdf");
                let (a, tab, _) = 参照用区画に通常タブを開く(&mut screen);
                let to = Destination {
                    page: 5,
                    x: None,
                    y: None,
                };
                screen.workspace.refer(a, Ask::Spotlight(Goal::To(to)));
                assert_eq!(screen.workspace.reference_tab(), Some(tab));
                let before = screen.workspace.viewers[&tab].place.unwrap().top.page;
                assert_eq!(before, 0);
                let request = screen.workspace.reference_request;
                assert!(request.is_some());
                let answer = |screen: &mut Screen, reference| {
                    let area = origin(to.page);
                    screen.workspace.handle(
                        &screen.ctx,
                        Event::Found {
                            tab,
                            goal: Goal::To(to),
                            spotlight: Spotlight {
                                page: to.page,
                                area,
                                title: None,
                                band: false,
                                gap: area.top,
                                lane: None,
                                margin: None,
                            },
                            reference,
                        },
                    );
                };
                if !late {
                    answer(&mut screen, request);
                }
                if switch {
                    screen.workspace.refer(b, Ask::Heading(0));
                    screen.workspace.activate(tab);
                } else {
                    escape(&mut screen);
                }
                if late {
                    answer(&mut screen, request);
                }
                screen.frame(Vec::new(), Modifiers::NONE);
                screen.frame(Vec::new(), Modifiers::NONE);
                pages.push(screen.workspace.viewers[&tab].place.unwrap().top.page);
                if !switch && late {
                    answer(&mut screen, None);
                    screen.frame(Vec::new(), Modifiers::NONE);
                    screen.frame(Vec::new(), Modifiers::NONE);
                    assert_eq!(screen.workspace.viewers[&tab].place.unwrap().top.page, 5);
                }
                if switch && late {
                    // 同じタブに同じ参照を出し直しても、前の応答では動かない。
                    screen.workspace.refer(a, Ask::Spotlight(Goal::To(to)));
                    assert_eq!(screen.workspace.reference_tab(), Some(tab));
                    let current = screen.workspace.reference_request;
                    assert_ne!(current, request);
                    answer(&mut screen, request);
                    screen.frame(Vec::new(), Modifiers::NONE);
                    assert_eq!(screen.workspace.viewers[&tab].place.unwrap().top.page, 0);
                    answer(&mut screen, current);
                    screen.frame(Vec::new(), Modifiers::NONE);
                    screen.frame(Vec::new(), Modifiers::NONE);
                    assert_eq!(screen.workspace.viewers[&tab].place.unwrap().top.page, 5);
                }
            }
        }
        assert_eq!(pages, [0, 0, 0, 0]);
    }

    #[test]
    fn ピンの印で普通の区画に変わる() {
        let mut screen = Screen::new(&["a.pdf"]);
        refer(&mut screen, "a.pdf", 200.0);
        let reference = screen.workspace.reference_tab().unwrap();
        let id = Id::unique(("tab", reference)).with("pin");
        let pin = screen.ctx.read_response(id).unwrap().rect.center();
        screen.click(pin, egui::PointerButton::Primary);
        assert!(screen.workspace.reference.is_none());
        escape(&mut screen);
        assert_eq!(screen.names(), ["*a.pdf", "*a.pdf"]);
        // 次の参照は、新しい参照用区画に出る。
        refer(&mut screen, "a.pdf", 200.0);
        assert_eq!(screen.names().len(), 3);
    }

    /// 線でつながっている、リンクと参照先の場所。
    fn tied(screen: &Screen) -> Option<(End, End)> {
        let workspace = &screen.workspace;
        let whole = Rect::from_min_size(Pos2::ZERO, SCREEN);
        let (groups, _) = workspace.panes.layout(whole, SASH);
        let place = |(group, rect): &(GroupId, Rect)| Place {
            group: *group,
            bar: Rect::NOTHING,
            body: rect.with_min_y(rect.min.y + TAB_HEIGHT),
            tabs: Vec::new(),
        };
        let places: Vec<_> = groups.iter().map(place).collect();
        let places: Vec<_> = places.iter().collect();
        let (link, target, _) = workspace.tied(&places, 1.0)?;
        Some((link, target))
    }

    #[test]
    fn 参照先とリンクを線でつなぎ普通の区画にすると消す() {
        let mut screen = Screen::new(&["a.pdf"]);
        assert!(tied(&screen).is_none());
        refer(&mut screen, "a.pdf", 200.0);
        let (link, target) = tied(&screen).unwrap();
        // 左の1ページ目のリンクと、右の6ページ目。
        assert!(link.pane.max.x <= target.pane.min.x);
        assert!(link.pane.intersects(link.mark) && target.pane.intersects(target.mark));

        // スクロールすると、一緒に動く。
        let tab = screen.workspace.active().unwrap();
        let viewer = screen.workspace.viewers.get_mut(&tab).unwrap();
        viewer.scroll_to_part(0.02, 1.0);
        screen.frame(Vec::new(), Modifiers::NONE);
        let (moved, still) = tied(&screen).unwrap();
        assert!(moved.mark.min.y < link.mark.min.y - 10.0);
        assert_eq!(still.mark, target.mark);

        screen.workspace.history.set_ties(false);
        assert!(tied(&screen).is_none());
        screen.workspace.history.set_ties(true);
        assert!(tied(&screen).is_some());
        screen.workspace.reference = None;
        assert!(tied(&screen).is_none());
    }

    #[test]
    fn 読み直しと目次からの参照では線を出さない() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        refer(&mut screen, "b.pdf", 200.0);
        let doc = |screen: &Screen, name| screen.workspace.viewers[&screen.id(name)].doc;
        let reload = |screen: &mut Screen, doc| {
            let sizes = Ok(vec![A4; 10]);
            let opened = Event::Opened { doc, sizes };
            screen.workspace.handle(&screen.ctx, opened);
            screen.frame(Vec::new(), Modifiers::NONE);
        };
        // ほかのPDFの読み直しでは消えない。
        let other = doc(&screen, "a.pdf");
        reload(&mut screen, other);
        assert!(tied(&screen).is_some());
        let own = doc(&screen, "b.pdf");
        reload(&mut screen, own);
        assert!(tied(&screen).is_none());

        refer(&mut screen, "b.pdf", 200.0);
        assert!(tied(&screen).is_some());
        show_outline(&mut screen, &["見出し"]);
        screen.frame(
            vec![egui::Event::PointerMoved(heading(0))],
            Modifiers::COMMAND,
        );
        let primary = egui::PointerButton::Primary;
        screen.button(heading(0), primary, true, Modifiers::COMMAND);
        screen.button(heading(0), primary, false, Modifiers::COMMAND);
        screen.frame(Vec::new(), Modifiers::NONE);
        assert!(screen.workspace.reference.is_some() && tied(&screen).is_none());
    }

    #[test]
    fn 参照用区画は記録しない() {
        let mut screen = Screen::new(&["a.pdf"]);
        let path = std::path::absolute("a.pdf").unwrap();
        screen.workspace.history.opened(&path);
        // 開く前から見ていた場所も、改めて記録させる。
        for document in screen.workspace.documents.values_mut() {
            document.place = None;
        }
        refer(&mut screen, "a.pdf", 200.0);
        // 参照用区画を使っていても、覚えるのは本文の場所。
        screen.click(Pos2::new(800.0, 500.0), egui::PointerButton::Primary);
        assert_eq!(screen.workspace.active(), screen.workspace.reference_tab());
        let place = screen.workspace.history.place(&path).unwrap();
        assert_eq!(place.top.page, 0);
        let mut screen = screen.restart();
        screen.workspace.load_shown();
        screen.load();
        assert_eq!(screen.names(), ["*a.pdf"]);
    }

    #[test]
    fn 絞り込みの欄のescでは参照用区画を閉じない() {
        let mut screen = Screen::new(&["a.pdf"]);
        refer(&mut screen, "a.pdf", 200.0);
        screen.workspace.toggle_sidebar();
        screen.frame(Vec::new(), Modifiers::NONE);
        let filter = Pos2::new(120.0, (SWITCH_HEIGHT + LIST_TOP) / 2.0);
        screen.click(filter, egui::PointerButton::Primary);
        screen.frame(vec![egui::Event::Text("x".to_owned())], Modifiers::NONE);
        escape(&mut screen);
        assert!(screen.workspace.reference.is_some());
        escape(&mut screen);
        assert!(screen.workspace.reference.is_none());
    }

    /// 1ページ目の「図2」を、`Ctrl`を押しながらクリックする。3、5、7ページ目から参照されている。
    fn trace(screen: &mut Screen) -> (TabId, TabId) {
        let body = screen.workspace.active().unwrap();
        let glyph = |(index, char)| Glyph {
            char,
            area: Area {
                left: 100.0 + index as f32 * 20.0,
                top: 100.0,
                right: 120.0 + index as f32 * 20.0,
                bottom: 120.0,
            },
            generated: false,
        };
        let text = PageText::new("図2".chars().enumerate().map(glyph));
        let label = text.labels()[0].area;
        let viewer = screen.workspace.viewers.get_mut(&body).unwrap();
        viewer.read(0, text);
        let to = Destination {
            page: 0,
            x: None,
            y: Some(740.0),
        };
        for page in 0..10 {
            let link = Link {
                area: origin(page),
                target: crate::target::Target::Place(to),
                color: None,
            };
            let links = [2, 4, 6].contains(&page).then_some(link);
            viewer.linked(page, links.into_iter().collect());
        }
        let pos = viewer.on_screen(0, label, 1.0).unwrap().center();
        let moved = || vec![egui::Event::PointerMoved(pos)];
        for _ in 0..3 {
            screen.frame(moved(), Modifiers::NONE);
        }
        let viewer = screen.workspace.viewers.get_mut(&body).unwrap();
        let own = Found {
            area: label,
            title: None,
        };
        viewer.reached(to, Some(own));
        let ctrl = Modifiers::COMMAND;
        screen.frame(moved(), ctrl);
        screen.button(pos, egui::PointerButton::Primary, true, ctrl);
        screen.button(pos, egui::PointerButton::Primary, false, ctrl);
        screen.frame(Vec::new(), Modifiers::NONE);
        (body, screen.workspace.reference_tab().unwrap())
    }

    fn origin(page: usize) -> Area {
        Area {
            left: 100.0,
            top: 300.0 + page as f32,
            right: 110.0,
            bottom: 310.0 + page as f32,
        }
    }

    /// 描画スレッドの代わりに、参照している所を答える。
    fn answer(screen: &mut Screen, tab: TabId, page: usize) {
        let area = origin(page);
        let found = Event::Found {
            tab,
            goal: Goal::From(page, area),
            spotlight: Spotlight {
                page,
                area,
                title: None,
                band: false,
                gap: area.top,
                lane: None,
                margin: None,
            },
            reference: screen.workspace.reference_request,
        };
        screen.workspace.handle(&screen.ctx, found);
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
    }

    #[test]
    fn 番号の参照を横に出して順に送る() {
        let mut screen = Screen::new(&["a.pdf"]);
        let (body, reference) = trace(&mut screen);
        assert_eq!(screen.workspace.active(), Some(body));
        answer(&mut screen, reference, 2);
        let (label, _) = tied(&screen).unwrap();
        // 次へ2回、もう1回押しても最後で止まり、前へ1回。
        let steps = [(false, 4), (false, 6), (false, 6), (true, 4)];
        let mut last = 2;
        for (back, page) in steps {
            let modifiers = if back {
                Modifiers::SHIFT
            } else {
                Modifiers::NONE
            };
            let enter = egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            screen.frame(vec![enter], modifiers);
            let trail = screen.workspace.viewers[&reference].trail.as_ref().unwrap();
            assert_eq!(trail.goal(), Goal::From(page, origin(page)));
            if page != last {
                answer(&mut screen, reference, page);
            }
            last = page;
            // 線は番号につながったまま、新しい参照へつなぎ直す。
            let tie = screen.workspace.tie.as_ref().unwrap();
            assert_eq!(tie.spotlight.unwrap().page, page);
            assert_eq!(tied(&screen).unwrap().0.mark, label.mark);
            assert_eq!(screen.workspace.active(), Some(body));
        }
        // ふつうのリンクを横に出すと、欄は消える。
        refer(&mut screen, "a.pdf", 200.0);
        assert!(screen.workspace.viewers[&reference].trail.is_none());
        escape(&mut screen);
        assert_eq!(screen.names(), ["*a.pdf"]);
    }

    #[test]
    fn 普通の区画にすると参照の欄と線が消え検索と場所と倍率は残る() {
        let prepare = || {
            let mut screen = Screen::new(&["a.pdf"]);
            let (_, reference) = trace(&mut screen);
            answer(&mut screen, reference, 2);
            assert!(screen.workspace.viewers[&reference].trail.is_some());
            assert!(tied(&screen).is_some());
            screen.click(Pos2::new(800.0, 400.0), egui::PointerButton::Primary);
            let viewer = screen.workspace.viewers.get_mut(&reference).unwrap();
            viewer.set_zoom(1.5);
            viewer.open_search();
            screen.frame(Vec::new(), Modifiers::NONE);
            let place = screen.workspace.viewers[&reference].place.unwrap();
            assert!(place.top.page == 2 && place.width.is_some());
            (screen, reference, place)
        };

        // ピンの印で残したとき。
        let (mut screen, reference, place) = prepare();
        let id = Id::unique(("tab", reference)).with("pin");
        let pin = screen.ctx.read_response(id).unwrap().rect.center();
        screen.click(pin, egui::PointerButton::Primary);
        assert!(screen.workspace.reference.is_none());
        assert!(tied(&screen).is_none());
        let viewer = &screen.workspace.viewers[&reference];
        assert!(viewer.trail.is_none());
        assert!(viewer.is_searching());
        assert_eq!(viewer.place, Some(place));

        // タブをドラッグして動かしたとき（同じ帯と、別の区画の端）。
        for to in [Pos2::new(900.0, 15.0), Pos2::new(250.0, 590.0)] {
            let (mut screen, reference, place) = prepare();
            let id = Id::unique(("tab", reference));
            let from = screen.ctx.read_response(id).unwrap().rect.center() - Vec2::new(10.0, 0.0);
            screen.drag(from, to, Modifiers::NONE);
            assert!(screen.workspace.reference.is_none());
            assert!(tied(&screen).is_none());
            let viewer = &screen.workspace.viewers[&reference];
            assert!(viewer.trail.is_none(), "{to:?}");
            assert!(viewer.is_searching());
            assert_eq!(viewer.place.unwrap().top.page, place.top.page);
            assert_eq!(viewer.place.unwrap().width, place.width);
        }
    }

    #[test]
    fn タブを切り替えると裏のタブは画像を減らし表に戻すと状態を保って鮮明表示へ復帰する() {
        let mut screen = Screen::new(&["a.pdf", "b.pdf"]);
        let a = screen.id("a.pdf");
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);

        // a.pdfで倍率・スクロール位置・検索欄・文字選択を設定する。
        {
            let viewer = screen.workspace.viewers.get_mut(&a).unwrap();
            viewer.set_zoom(1.4);
            viewer.scroll_to_part(0.35, 1.0);
        }
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);

        let top_anchor = screen.workspace.viewers[&a].place.unwrap().top;
        let page = top_anchor.page;
        assert!(page >= 2);
        let y = top_anchor.part * A4.height + 100.0;
        let glyph = |(index, char)| Glyph {
            char,
            area: Area {
                left: 100.0 + index as f32 * 14.0,
                top: y,
                right: 114.0 + index as f32 * 14.0,
                bottom: y + 16.0,
            },
            generated: false,
        };
        let text = PageText::new("target word".chars().enumerate().map(glyph));
        screen
            .workspace
            .handle(&screen.ctx, Event::Text { tab: a, page, text });
        let word_pos = screen.workspace.viewers[&a]
            .on_screen(
                page,
                Area {
                    left: 102.0,
                    top: y + 2.0,
                    right: 180.0,
                    bottom: y + 14.0,
                },
                1.0,
            )
            .unwrap()
            .center();
        screen.drag(
            word_pos - Vec2::new(30.0, 0.0),
            word_pos + Vec2::new(30.0, 0.0),
            Modifiers::NONE,
        );
        assert!(screen.workspace.viewers[&a].has_selection());

        screen.key(Key::F);
        screen.frame(
            vec![egui::Event::Text("target".to_owned())],
            Modifiers::NONE,
        );
        assert_eq!(screen.workspace.viewers[&a].search_query(), Some("target"));

        // 頼まれた低解像度版と高解像度版を届けて、鮮明表示になったことを確認する。
        for job in screen.workspace.renderer.requested() {
            if job.tab == a {
                screen.workspace.handle(
                    &screen.ctx,
                    Event::Rendered {
                        job,
                        strips: vec![egui::ColorImage::filled([8, 8], Color32::WHITE)],
                    },
                );
            }
        }
        screen.frame(Vec::new(), Modifiers::NONE);
        screen.frame(Vec::new(), Modifiers::NONE);
        let place_before = screen.workspace.viewers[&a].place;
        assert!(screen.workspace.viewers[&a].coverage.full > 0);
        assert_eq!(screen.workspace.viewers[&a].coverage.blank, 0);
        let (previews_before, sharp_before) = screen.workspace.viewers[&a].kept_pictures();
        assert!(previews_before.len() > 2);
        assert!(!sharp_before.is_empty());

        // b.pdfに切り替えてa.pdfを裏へ回す。
        screen.click(screen.tab("b.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        let (previews_hidden, sharp_hidden) = screen.workspace.viewers[&a].kept_pictures();
        assert!(
            sharp_hidden.is_empty(),
            "裏タブに高解像度画像が残っている: {sharp_hidden:?}"
        );
        assert!(
            previews_hidden.len() <= 2 && previews_hidden.contains(&page),
            "裏タブに表示範囲外の低解像度画像が残っている: {previews_hidden:?}"
        );
        assert_eq!(screen.workspace.viewers[&a].place, place_before);
        assert_eq!(screen.workspace.viewers[&a].search_query(), Some("target"));
        assert!(screen.workspace.viewers[&a].has_selection());

        // a.pdfを表に戻すと、白紙にならずに鮮明画像の再描画が頼まれ、届くと鮮明表示へ復帰する。
        screen.click(screen.tab("a.pdf"), egui::PointerButton::Primary);
        screen.frame(Vec::new(), Modifiers::NONE);
        let viewer_a = &screen.workspace.viewers[&a];
        assert!(viewer_a.coverage.preview > 0);
        assert_eq!(viewer_a.coverage.blank, 0);
        assert_eq!(viewer_a.place, place_before);
        assert_eq!(viewer_a.search_query(), Some("target"));
        assert!(viewer_a.has_selection());

        let jobs: Vec<_> = screen
            .workspace
            .renderer
            .requested()
            .into_iter()
            .filter(|job| job.tab == a && job.width > 300)
            .collect();
        assert!(
            !jobs.is_empty(),
            "表に戻したタブの鮮明画像の再描画依頼がない"
        );
        for job in jobs {
            screen.workspace.handle(
                &screen.ctx,
                Event::Rendered {
                    job,
                    strips: vec![egui::ColorImage::filled([8, 8], Color32::WHITE)],
                },
            );
        }
        screen.frame(Vec::new(), Modifiers::NONE);
        let viewer_a = &screen.workspace.viewers[&a];
        assert!(viewer_a.coverage.full > 0);
        assert_eq!(viewer_a.coverage.preview, 0);
        assert_eq!(viewer_a.coverage.blank, 0);
    }
}
