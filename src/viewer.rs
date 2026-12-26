//! タブ1枚分の表示。PDFを1つ、縦に連続して出す。

use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::Arc,
};

use eframe::egui::{
    self, Color32, ColorImage, CursorIcon, Key, Modifiers, PointerButton, Pos2, Rect, ScrollArea,
    Sense, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    history::Spot,
    layout::{Layout, Region, Span, page_height},
    panes::TabId,
    pdfium::PageSize,
    renderer::{Ask, DocId, Job},
    target::{Destination, Link, Spotlight, Target},
    web,
};

/// 描画が間に合わないときに出す、低解像度版の幅。
const PREVIEW_WIDTH: usize = 240;
/// 見えている範囲から何ページ先まで、低解像度版と本来の解像度を用意するか。
const PREVIEW_AHEAD: usize = 30;
const FULL_AHEAD: usize = 2;
/// 1フレームでGPUに送るピクセル数の目安。全部の区画の合計。多いとフレームが遅れる。
pub const UPLOAD_PIXELS_PER_FRAME: usize = 2_000_000;
/// ページの幅の範囲（物理ピクセル）。下限は低解像度版より大きくする。
const MIN_WIDTH: usize = 300;
const MAX_WIDTH: usize = 16_000;
/// ページ全体を1枚で持つときの上限。これより大きく拡大したら、見えている部分だけを鮮明に描く。
const MAX_PAGE_PIXELS: usize = 12_000_000;
/// ページがこれより大きいときは、先に用意するページ数を減らす。
const LARGE_PAGE_PIXELS: usize = 6_000_000;
/// 見えている部分の外側を、どれだけ余分に描くか。残りが`DETAIL_SPARE`を切ったら描き直す。
const DETAIL_MARGIN: usize = 512;
const DETAIL_SPARE: usize = 128;
/// 大きさが変わり続けている間は描き直さず、この秒数だけ落ち着くのを待つ。
const SETTLE_SECONDS: f64 = 0.1;
/// `Ctrl++`と`Ctrl+-`の1回分。
const ZOOM_STEP: f32 = 1.2;
/// GPUへ送る順番を待てるページ数。溜まったら、減るまで新しく描かない。
const MAX_UPLOADS: usize = 3;
/// 飛び先を光らせる秒数と、そのうち消えていく分。
const LIGHT_SECONDS: f64 = 1.2;
const LIGHT_FADE: f64 = 0.4;
const LIGHT_COLOR: Color32 = Color32::from_rgb(0xFF, 0xC8, 0x00);
/// 飛んだ先を、区画の上からどれだけ下に出すか（区画の高さに対する割合）。
const JUMP_PART: f32 = 0.25;

/// 1ページ分の画像。横帯を上から順に並べたもの。
#[derive(Clone)]
pub struct Picture {
    /// ページ全体の幅。
    width: usize,
    /// ページの一部だけの画像なら、その範囲。
    region: Option<Region>,
    /// 書き換えられる前のPDFの画像か。描き直すまでのつなぎに出す。
    stale: bool,
    strips: Vec<TextureHandle>,
}

#[derive(Clone, Default)]
struct Page {
    preview: Option<Picture>,
    full: Option<Picture>,
    /// 大きく拡大したときの、見えている部分だけの画像。
    detail: Option<Picture>,
}

impl Page {
    fn pictures_mut(&mut self) -> impl Iterator<Item = &mut Picture> {
        let pictures = [&mut self.preview, &mut self.full, &mut self.detail];
        pictures.into_iter().flatten()
    }

    /// 今の幅で、`region`をにじまずに出せるか。
    fn sharp(&self, width: usize, region: Region) -> bool {
        let whole = self.full.as_ref().is_some_and(|full| full.is_fresh(width));
        whole
            || self
                .detail
                .as_ref()
                .is_some_and(|detail| detail.covers(width, region))
    }
}

impl Picture {
    fn is_fresh(&self, width: usize) -> bool {
        self.width == width && !self.stale
    }

    fn covers(&self, width: usize, region: Region) -> bool {
        self.is_fresh(width) && self.region.is_some_and(|own| own.contains(region))
    }
}

/// GPUへ少しずつ送っている途中の画像。
struct Upload {
    job: Job,
    waiting: VecDeque<ColorImage>,
    done: Vec<TextureHandle>,
}

/// 画面に出ている面積（縦のピクセル数）の内訳。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Coverage {
    pub full: usize,
    pub preview: usize,
    pub blank: usize,
}

/// 光らせている飛び先。
struct Light {
    spotlight: Spotlight,
    /// 光り始めた時刻（秒）。ページの画像が出るまでは`None`。
    since: Option<f64>,
}

/// 描く依頼と、急ぐ順（小さいほど先）。
pub type Wanted = Vec<(u8, Job)>;

pub struct Viewer {
    pub tab: TabId,
    pub doc: DocId,
    /// 表に出ているか。裏にある間は描かず、画像も減らす。
    shown: bool,
    sizes: Arc<[PageSize]>,
    layout: Layout,
    pages: Vec<Page>,
    uploads: VecDeque<Upload>,
    /// 送り終えたばかりの、ページ全体の画像。同じPDFを出しているほかのタブに渡す。
    finished: Vec<(usize, Picture)>,
    /// 左上に見えている位置（ポイント）。
    offset: Vec2,
    /// 区画の大きさ（ポイント）。
    pane: Vec2,
    /// ページの幅（ポイント）。`None`なら区画の幅に合わせる。
    page_width: Option<f32>,
    /// 大きさを変えるときに動かさない、区画の中の点（ポイント）。
    focus: Vec2,
    /// 最後に大きさが変わった時刻（秒）。
    resized_at: f64,
    settled: bool,
    /// 読み直したので、同じ幅でも並べ直す。
    reloaded: bool,
    backward: bool,
    /// ページをめくるより速く動いている。本来の解像度は間に合わないので後回しにする。
    fast: bool,
    /// 次のフレームで動かしたい位置（ポイント）。
    scroll_to: Option<Vec2>,
    /// 次のフレームで出す場所と倍率。開いたときと、戻るときに使う。
    restore: Option<Spot>,
    /// 今見えている場所。開き終わるまでは、最初に出す場所。
    pub place: Option<Spot>,
    /// 最後に描いた位置の上端（ポイント）。
    pub drawn: f32,
    error: Option<String>,
    pub coverage: Coverage,
    /// 読み終えたページのリンク。頼んだだけのページは空にしておく。
    links: HashMap<usize, Vec<Link>>,
    /// 前のフレームで位置が変わらなかったか。動いている間はリンクを読まない。
    still: bool,
    /// 描画スレッドに読んでほしいもの。
    pub asks: Vec<Ask>,
    /// クリックされたURL。
    pub url: Option<String>,
    /// `Ctrl`を押しながらクリックされた参照先。横の参照用区画に出す。
    pub aside: Option<Destination>,
    /// 次のフレームで飛ぶ先。
    jump: Option<Spotlight>,
    light: Option<Light>,
    /// 飛ぶ前に見ていた場所と、戻る前に見ていた場所。新しいものほど後ろ。
    back: Vec<Spot>,
    forward: Vec<Spot>,
}

impl Viewer {
    pub fn new(tab: TabId, doc: DocId) -> Self {
        Self {
            tab,
            doc,
            shown: true,
            sizes: Arc::default(),
            layout: Layout::default(),
            pages: Vec::new(),
            uploads: VecDeque::new(),
            finished: Vec::new(),
            offset: Vec2::ZERO,
            pane: Vec2::ZERO,
            page_width: None,
            focus: Vec2::ZERO,
            resized_at: f64::NEG_INFINITY,
            settled: true,
            reloaded: false,
            backward: false,
            fast: false,
            scroll_to: None,
            restore: None,
            place: None,
            drawn: 0.0,
            error: None,
            coverage: Coverage::default(),
            links: HashMap::new(),
            still: false,
            asks: Vec::new(),
            url: None,
            aside: None,
            jump: None,
            light: None,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    /// 同じPDFの同じ場所を、別のタブとして開く。画像は共有する。
    pub fn duplicate(&self, tab: TabId) -> Self {
        Self {
            tab,
            doc: self.doc,
            shown: true,
            sizes: Arc::clone(&self.sizes),
            layout: Layout::new(&self.sizes, self.layout.width),
            pages: self.pages.clone(),
            uploads: VecDeque::new(),
            finished: Vec::new(),
            offset: self.offset,
            pane: self.pane,
            page_width: self.page_width,
            focus: Vec2::ZERO,
            resized_at: f64::NEG_INFINITY,
            settled: true,
            reloaded: false,
            backward: false,
            fast: false,
            scroll_to: Some(self.offset),
            restore: self.restore,
            place: self.place,
            drawn: 0.0,
            error: self.error.clone(),
            coverage: Coverage::default(),
            links: HashMap::new(),
            still: false,
            asks: Vec::new(),
            url: None,
            aside: None,
            jump: None,
            light: None,
            back: self.back.clone(),
            forward: self.forward.clone(),
        }
    }

    /// 前に見ていた場所と倍率で始める。
    pub fn restore(&mut self, place: Spot) {
        self.page_width = place.width;
        self.restore = Some(place);
        self.place = Some(place);
    }

    /// 開いたか、読み直した。読み直しなら、位置と倍率はそのままにする。
    pub fn opened(&mut self, sizes: Result<Arc<[PageSize]>, String>) {
        match sizes {
            Ok(sizes) => {
                // 描き直すまで前の画像を出し続け、白くちらつかないようにする。
                let pictures = self.pages.iter_mut().flat_map(Page::pictures_mut);
                pictures.for_each(|picture| picture.stale = true);
                self.pages.resize(sizes.len(), Page::default());
                self.uploads.clear();
                self.finished.clear();
                self.sizes = sizes;
                self.links.clear();
                self.light = None;
                self.reloaded = true;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn rendered(&mut self, job: Job, strips: Vec<ColorImage>) {
        if self.shown {
            self.uploads.push_back(Upload {
                job,
                waiting: strips.into(),
                done: Vec::new(),
            });
        }
    }

    pub fn take_finished(&mut self) -> Vec<(usize, Picture)> {
        std::mem::take(&mut self.finished)
    }

    /// 同じPDFを出しているほかのタブが描いた画像を、使えるなら使う。
    pub fn adopt(&mut self, index: usize, picture: &Picture) {
        let Some(page) = self.pages.get_mut(index).filter(|_| self.shown) else {
            return;
        };
        if picture.width == PREVIEW_WIDTH {
            page.preview = Some(picture.clone());
        } else if picture.width == full_width(self.sizes[index], self.layout.width) {
            page.full = Some(picture.clone());
        }
    }

    /// GPUに送っている途中の画像。
    pub fn uploading(&self) -> impl Iterator<Item = Job> {
        self.uploads.iter().map(|upload| upload.job)
    }

    /// 参照用区画として使い始める。幅に合わせ、元のタブの履歴は引き継がない。
    pub fn begin_reference(&mut self) {
        self.page_width = None;
        self.back.clear();
        self.forward.clear();
    }

    pub fn linked(&mut self, page: usize, links: Vec<Link>) {
        self.links.insert(page, links);
    }

    /// 飛び先の範囲が分かった。次のフレームで飛ぶ。
    pub fn found(&mut self, spotlight: Spotlight) {
        self.jump = Some(spotlight);
    }

    /// `Alt+←`と`Alt+→`、マウスの戻る・進むボタンで、飛ぶ前と後の場所を行き来する。
    fn travel(&mut self, ui: &egui::Ui) {
        // 文字の欄では、`Alt+←`は語の移動に使う。
        let typing = ui.ctx().text_edit_focused();
        let pressed = |key, button| {
            ui.input_mut(|input| {
                let key = !typing && input.consume_key(Modifiers::ALT, key);
                key || input.pointer.button_pressed(button)
            })
        };
        let back = pressed(Key::ArrowLeft, PointerButton::Extra1);
        let forward = pressed(Key::ArrowRight, PointerButton::Extra2);
        let (from, to) = match (back, forward) {
            (true, false) => (&mut self.back, &mut self.forward),
            (false, true) => (&mut self.forward, &mut self.back),
            _ => return,
        };
        if let Some(here) = self.place
            && let Some(place) = from.pop()
        {
            to.push(here);
            self.light = None;
            self.scroll_to = None;
            self.restore(place);
        }
    }

    /// 飛び先が見える位置を決めて、元の場所を覚える。
    fn jump(&mut self, scale: f32) {
        let Some(spotlight) = self.jump.take() else {
            return;
        };
        // 頼んだ後に読み直して、ページが減っていることがある。
        let Some(size) = self.sizes.get(spotlight.page) else {
            return;
        };
        let pane = self.pane * scale;
        let width = self.layout.width as f32;
        let unit = width / size.width;
        let area = spotlight.area;

        let page = self.layout.page(spotlight.page);
        let top = page.start as f32 + area.top * unit;
        // 大きい図は、下端が切れないように上へ寄せる。
        let spare = (pane.y * 0.95 - area.height() * unit).max(0.0);
        let y = top - (pane.y * JUMP_PART).min(spare);

        // 横は、飛び先がはみ出すときだけ動かす。
        let mut x = self.offset.x * scale;
        let left = margin(self.layout.width, pane.x) + area.left * unit;
        let across = area.width() * unit;
        if !spotlight.band && (left < x || left + across > x + pane.x) {
            x = left - ((pane.x - across) / 2.0).max(0.0);
        }
        let content = Vec2::new(width, self.layout.total_height() as f32);
        let limit = (content - pane).max(Vec2::ZERO);
        let target = Vec2::new(x, y).clamp(Vec2::ZERO, limit) / scale;
        if (target - self.offset).length() >= 1.0
            && let Some(here) = self.place
        {
            self.back.push(here);
            self.forward.clear();
        }
        self.scroll_to = Some(target);
        self.light = Some(Light {
            spotlight,
            since: None,
        });
    }

    /// ポインターの下のリンク。`origin`は、1ページ目の左上（物理ピクセル）。
    fn link_at(&mut self, pointer: Pos2, origin: Pos2, scale: f32) -> Option<&Link> {
        let at = pointer * scale - origin.to_vec2();
        let row = at.y.max(0.0) as usize;
        let index = self.layout.visible(row..row + 1).next()?;
        if self.still && !self.links.contains_key(&index) {
            self.links.insert(index, Vec::new());
            self.asks.push(Ask::Links(index));
        }
        let unit = self.layout.width as f32 / self.sizes[index].width;
        let top = self.layout.page(index).start as f32;
        let (x, y) = (at.x / unit, (at.y - top) / unit);
        let usable = |link: &&Link| match &link.target {
            Target::Place(_) => true,
            Target::Url(url) => web::is_safe(url),
        };
        let mut links = self.links.get(&index)?.iter().filter(usable);
        links.find(|link| link.area.contains(x, y))
    }

    /// リンクの上でカーソルを変え、クリックされたら行き先を頼む。
    fn follow(&mut self, ui: &egui::Ui, origin: Pos2, scale: f32) {
        let id = egui::Id::unique(("page", self.tab));
        let response = ui.interact(ui.clip_rect(), id, Sense::click());
        let pointer = response.hover_pos().or(response.interact_pointer_pos());
        let Some(link) = pointer.and_then(|pointer| self.link_at(pointer, origin, scale)) else {
            return;
        };
        let target = link.target.clone();
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        let clicked = response.clicked();
        let aside = ui.input(|input| input.modifiers.command);
        match target {
            Target::Place(to) if clicked && aside => self.aside = Some(to),
            Target::Place(to) if clicked => self.asks.push(Ask::Spotlight(to)),
            Target::Url(url) if clicked => self.url = Some(url),
            Target::Url(url) => {
                response.on_hover_text_at_pointer(url);
            }
            Target::Place(_) => {}
        }
    }

    /// 飛び先を光らせる色。光り終わったら`None`。
    fn light_color(&mut self, ui: &egui::Ui) -> Option<Color32> {
        let light = self.light.as_mut()?;
        let now = ui.input(|input| input.time);
        let page = &self.pages[light.spotlight.page];
        if light.since.is_none() && (page.full.is_some() || page.preview.is_some()) {
            light.since = Some(now);
        }
        let left = LIGHT_SECONDS - light.since.map_or(0.0, |since| now - since);
        if left <= 0.0 {
            self.light = None;
            return None;
        }
        if light.since.is_some() {
            ui.ctx().request_repaint();
        }
        let strength = (left / LIGHT_FADE).min(1.0) as f32;
        Some(LIGHT_COLOR.gamma_multiply(0.4 * strength))
    }

    /// 裏に回ったら、戻ったときにすぐ出す分だけを残して画像を捨てる。
    pub fn hide(&mut self, scale: f32) {
        if !std::mem::replace(&mut self.shown, false) {
            return;
        }
        self.uploads.clear();
        self.light = None;
        self.coverage = Coverage::default();
        self.scroll_to = Some(self.offset);
        let top = (self.offset.y * scale) as usize;
        let visible = self
            .layout
            .visible(top..top + (self.pane.y * scale) as usize);
        for (index, page) in self.pages.iter_mut().enumerate() {
            page.detail = None;
            if !visible.contains(&index) {
                page.full = None;
            }
        }
    }

    /// 上端を0、下端を1として、縦の位置を決める。
    pub fn scroll_to_part(&mut self, part: f32, scale: f32) {
        let bottom = self.layout.total_height() as f32 / scale - self.pane.y;
        self.scroll_to = Some(Vec2::new(self.offset.x, part * bottom.max(0.0)));
    }

    /// 区画の幅に合わせた大きさを1として、倍率を決める。区画の中央は動かさない。
    pub fn set_zoom(&mut self, zoom: f32) {
        self.page_width = Some(self.pane.x * zoom);
        self.focus = self.pane / 2.0;
    }

    /// 拡大と縮小の操作を受け取る。
    fn zoom_input(&mut self, ui: &egui::Ui, scale: f32, focused: bool) {
        let command = egui::Modifiers::COMMAND;
        let (pinch, pointer, keys, fit) = ui.input_mut(|input| {
            // 日本語配列では、`Ctrl++`をShiftなしで押すと`;`になる。
            let bigger = [egui::Key::Plus, egui::Key::Equals, egui::Key::Semicolon]
                .into_iter()
                .filter(|key| focused && input.consume_key(command, *key))
                .count() as i32;
            let smaller = i32::from(focused && input.consume_key(command, egui::Key::Minus));
            (
                input.zoom_delta(),
                input.pointer.hover_pos(),
                ZOOM_STEP.powi(bigger - smaller),
                focused && input.consume_key(command, egui::Key::Num0),
            )
        });
        let mut factor = keys;
        let mut focus = self.pane / 2.0;
        if pinch != 1.0
            && let Some(pointer) = pointer.filter(|_| ui.rect_contains_pointer(ui.max_rect()))
        {
            factor *= pinch;
            focus = pointer - ui.max_rect().min;
        }
        if factor != 1.0 {
            let old = self.page_width.unwrap_or(self.layout.width as f32 / scale);
            let limit = MIN_WIDTH as f32 / scale..=MAX_WIDTH as f32 / scale;
            self.page_width = Some((old * factor).clamp(*limit.start(), *limit.end()));
            self.focus = focus;
        }
        if fit {
            self.page_width = None;
            self.focus = self.pane / 2.0;
        }
    }

    /// 幅が変わったら並べ直し、`focus`の下に同じ場所が来るようにする。
    fn relayout(&mut self, pane: Vec2, scale: f32, now: f64) {
        let width = self.page_width.unwrap_or(pane.x) * scale;
        // 0.1未満の誤差で1ピクセル狭くならないようにする。
        let width = ((width + 0.1).floor() as usize).clamp(MIN_WIDTH, MAX_WIDTH);
        let old_pane = std::mem::replace(&mut self.pane, pane);
        let focus = std::mem::take(&mut self.focus) * scale;
        let reloaded = std::mem::take(&mut self.reloaded);
        let place = self.restore.take();
        let resized = width != self.layout.width || reloaded;
        if !resized && place.is_none() {
            return;
        }
        let layout = Layout::new(&self.sizes, width);
        let old = std::mem::replace(&mut self.layout, layout);
        let left = |width: usize, pane: Vec2| margin(width, pane.x * scale);
        let focus = if place.is_some() { Vec2::ZERO } else { focus };
        let (across, anchor) = if let Some(place) = place {
            (place.left, place.top)
        } else if old.width == 0 {
            return;
        } else {
            let offset = self.scroll_to.unwrap_or(self.offset) * scale;
            let across = (offset.x + focus.x - left(old.width, old_pane)) / old.width as f32;
            (across, old.anchor(offset.y + focus.y))
        };
        let target = Vec2::new(
            across * width as f32 + left(width, pane) - focus.x,
            self.layout.position(anchor) - focus.y,
        );
        let content = Vec2::new(width as f32, self.layout.total_height() as f32);
        let limit = (content - pane * scale).max(Vec2::ZERO);
        self.scroll_to = Some(target.clamp(Vec2::ZERO, limit) / scale);
        if resized {
            self.resized_at = now;
        }
    }

    /// ホイールの動きを、描く前に反映した位置を返す。
    ///
    /// `ScrollArea`に任せると、中身を描いた後に反映するので、見えるのが1フレーム遅れる。
    fn roll(&self, ui: &egui::Ui, scale: f32) -> Option<Vec2> {
        // 位置を指定し直している間は、次のフレームに任せる。
        if self.scroll_to.is_some() || !ui.rect_contains_pointer(ui.max_rect()) {
            return None;
        }
        let delta = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta));
        if delta == Vec2::ZERO {
            return None;
        }
        let content = Vec2::new(self.layout.width as f32, self.layout.total_height() as f32);
        let limit = (content / scale - self.pane).max(Vec2::ZERO);
        Some((self.offset - delta).clamp(Vec2::ZERO, limit))
    }

    /// 表示して、描いてほしいページを返す。`budget`は、このフレームでGPUに送れる残り。
    pub fn show(&mut self, ui: &mut egui::Ui, focused: bool, budget: &mut usize) -> Wanted {
        self.shown = true;
        self.upload(ui.ctx(), budget);
        if let Some(error) = &self.error {
            let text = egui::RichText::new(error).size(16.0).color(Color32::WHITE);
            ui.centered_and_justified(|ui| ui.label(text));
            return Wanted::new();
        }
        if self.sizes.is_empty() {
            return Wanted::new();
        }

        let scale = ui.pixels_per_point();
        self.zoom_input(ui, scale, focused);
        if focused {
            self.travel(ui);
        }
        let now = ui.input(|input| input.time);
        self.relayout(ui.max_rect().size(), scale, now);
        self.jump(scale);
        self.settled = now - self.resized_at >= SETTLE_SECONDS;
        if !self.settled {
            ui.ctx().request_repaint();
        }

        // 端での跳ね返りは、拡大した直後に位置をずらすので切る。
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut area = ScrollArea::both()
            .id_salt(self.tab)
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        let rolled = self.roll(ui, scale);
        let asked = self.scroll_to.take();
        if let Some(offset) = asked.or(rolled) {
            area = area.scroll_offset(offset);
        }
        let output = area.show_viewport(ui, |ui, view| {
            self.drawn = view.min.y;
            let content = Vec2::new(self.layout.width as f32, self.layout.total_height() as f32);
            // 幅に合わせたときに、端数で横スクロールが出ないようにする。
            let width = content.x / scale;
            ui.set_width(if width <= self.pane.x + 0.5 {
                self.pane.x
            } else {
                width
            });
            ui.set_height(content.y / scale);
            // ピクセルの境目に合わせないと、文字がにじむ。
            let origin = ui.max_rect().left_top() * scale;
            let left = margin(self.layout.width, self.pane.x * scale);
            let origin = Pos2::new((origin.x + left).round(), origin.y.round());
            let span = |min: f32, max: f32| Span {
                start: (min * scale).max(0.0) as usize,
                end: (max * scale).max(0.0).ceil() as usize,
            };
            let view = Region {
                x: span(view.min.x - left / scale, view.max.x - left / scale),
                y: span(view.min.y, view.max.y),
            };
            self.paint(ui, origin, scale, view);
            self.follow(ui, origin, scale);
            view
        });
        let mut offset = output.state.clamped_offset();
        if let Some(asked) = asked.filter(|_| self.resized_at == now) {
            // eguiは前のフレームの大きさで位置を切り詰めるので、次のフレームでもう一度指定する。
            offset = asked;
            self.scroll_to = Some(asked);
        }
        if offset.y != self.offset.y {
            self.backward = offset.y < self.offset.y;
        }
        self.still = offset == self.offset;
        if !self.still {
            // 止まった後に、ポインターの下のリンクを確かめる。
            ui.ctx().request_repaint();
        }
        self.fast = (offset.y - self.offset.y).abs() > output.inner_rect.height() * 0.5;
        self.offset = offset;
        let left = margin(self.layout.width, self.pane.x * scale);
        self.place = Some(Spot {
            top: self.layout.anchor(offset.y * scale),
            left: (offset.x * scale - left) / self.layout.width as f32,
            width: self.page_width,
        });

        let view = output.inner;
        let visible = self.layout.visible(view.y.start..view.y.end);
        self.evict(&visible, view);
        if self.uploads.len() >= MAX_UPLOADS {
            return Wanted::new();
        }
        self.wanted(&visible, view)
    }

    /// 上限まで画像をGPUに送る。ページ全体を送り終えてから表示を切り替える。
    fn upload(&mut self, ctx: &egui::Context, budget: &mut usize) {
        if *budget == 0 && !self.uploads.is_empty() {
            ctx.request_repaint();
            return;
        }
        while let Some(upload) = self.uploads.front_mut() {
            while let Some(strip) = upload.waiting.pop_front() {
                *budget = budget.saturating_sub(strip.pixels().len());
                let name = format!("page {}", upload.job.page);
                upload
                    .done
                    .push(ctx.load_texture(name, strip, TextureOptions::LINEAR));
                if *budget == 0 {
                    break;
                }
            }
            if upload.waiting.is_empty() {
                let upload = self.uploads.pop_front().expect("先頭がある");
                let page = &mut self.pages[upload.job.page];
                let picture = Picture {
                    width: upload.job.width,
                    region: upload.job.region,
                    stale: false,
                    strips: upload.done,
                };
                if upload.job.region.is_some() {
                    page.detail = Some(picture);
                } else {
                    self.finished.push((upload.job.page, picture.clone()));
                    if upload.job.width == PREVIEW_WIDTH {
                        page.preview = Some(picture);
                    } else {
                        page.full = Some(picture);
                    }
                }
            }
            if *budget == 0 {
                ctx.request_repaint();
                return;
            }
        }
    }

    fn paint(&mut self, ui: &egui::Ui, origin: Pos2, scale: f32, view: Region) {
        let painter = ui.painter();
        let to_points = |rect: Rect| rect / scale;
        let light = self.light_color(ui);
        let mut coverage = Coverage::default();
        for index in self.layout.visible(view.y.start..view.y.end) {
            let span = self.layout.page(index);
            let rect = Rect::from_min_size(
                origin + Vec2::new(0.0, span.start as f32),
                Vec2::new(self.layout.width as f32, span.len() as f32),
            );
            painter.rect_filled(to_points(rect), 0.0, Color32::WHITE);

            let page = &self.pages[index];
            let region = self.shown(index, view);
            let base = page.full.as_ref().or(page.preview.as_ref());
            if page.sharp(self.layout.width, region) {
                coverage.full += region.y.len();
            } else if base.is_some() {
                coverage.preview += region.y.len();
            } else {
                coverage.blank += region.y.len();
            }
            for picture in base.into_iter().chain(&page.detail) {
                // 幅を変えた直後と低解像度版は、引き伸ばして出す。
                let zoom = self.layout.width as f32 / picture.width as f32;
                let start = picture.region.map_or(Vec2::ZERO, |region| {
                    Vec2::new(region.x.start as f32, region.y.start as f32)
                });
                let mut corner = rect.min + start * zoom;
                for strip in &picture.strips {
                    let size = strip.resolution_vec2() * zoom;
                    let strip_rect = Rect::from_min_size(corner, size).intersect(rect);
                    corner.y += size.y;
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    painter.image(strip.id(), to_points(strip_rect), uv, Color32::WHITE);
                }
            }
            if let (Some(color), Some(light)) = (light, &self.light)
                && light.spotlight.page == index
            {
                let unit = self.layout.width as f32 / self.sizes[index].width;
                let area = light.spotlight.area;
                let corner = |x: f32, y: f32| rect.min + Vec2::new(x, y) * unit;
                let lit = Rect::from_min_max(
                    corner(area.left, area.top),
                    corner(area.right, area.bottom),
                );
                let lit = to_points(lit.intersect(rect)).expand(3.0);
                painter.rect_filled(lit, 3.0, color);
            }
        }
        self.coverage = coverage;
    }

    /// ページの中で見えている範囲。
    fn shown(&self, page: usize, view: Region) -> Region {
        let span = self.layout.page(page);
        let inside = |view: Span, start: usize, length: usize| {
            let end = view.end.saturating_sub(start).min(length);
            Span {
                start: view.start.saturating_sub(start).min(end),
                end,
            }
        };
        Region {
            x: inside(view.x, 0, self.layout.width),
            y: inside(view.y, span.start, span.len()),
        }
    }

    /// 見えているページの前後何ページまで、本来の解像度で用意するか。
    fn full_ahead(&self, visible: &Range<usize>) -> usize {
        let page = visible.start.min(self.layout.len() - 1);
        if self.layout.page(page).len() * self.layout.width > LARGE_PAGE_PIXELS {
            1
        } else {
            FULL_AHEAD
        }
    }

    /// 見えている部分だけを描く必要があれば、その依頼を返す。
    fn detail(&self, page: usize, view: Region) -> Option<Job> {
        let width = self.layout.width;
        if full_width(self.sizes[page], width) == width {
            return None;
        }
        let height = self.layout.page(page).len();
        let shown = self.shown(page, view);
        let needed = shown.grow(DETAIL_SPARE, width, height);
        let covers = |own: Option<Region>| own.is_some_and(|own| own.contains(needed));
        let ready = self.pages[page].detail.as_ref();
        let ready = ready.is_some_and(|own| own.covers(width, needed));
        let uploading = self.uploads.iter().any(|upload| {
            upload.job.page == page && upload.job.width == width && covers(upload.job.region)
        });
        (!ready && !uploading)
            .then(|| self.job(page, width, Some(shown.grow(DETAIL_MARGIN, width, height))))
    }

    fn job(&self, page: usize, width: usize, region: Option<Region>) -> Job {
        Job {
            doc: self.doc,
            tab: self.tab,
            page,
            width,
            region,
        }
    }

    /// 急ぐ順に、まだ描いていないページを並べる。
    fn wanted(&self, visible: &Range<usize>, view: Region) -> Wanted {
        let uploading = |job: &Job| self.uploads.iter().any(|upload| upload.job == *job);
        let previews = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let page_state = &self.pages[page];
                let pictures = page_state.preview.iter().chain(&page_state.full);
                let missing = pictures.filter(|picture| !picture.stale).count() == 0;
                missing.then(|| self.job(page, PREVIEW_WIDTH, None))
            })
        };
        let fulls = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let width = full_width(self.sizes[page], self.layout.width);
                let full = self.pages[page].full.as_ref();
                (!full.is_some_and(|full| full.is_fresh(width)))
                    .then(|| self.job(page, width, None))
            })
        };
        let count = self.layout.len();
        // 最初の1枚は待たずに描く。引き伸ばして出せるものがあるときだけ待つ。
        let stretched = visible.clone().all(|page| self.pages[page].full.is_some());
        let later = self.fast || (!self.settled && stretched);
        let full_ahead = if later { 0 } else { self.full_ahead(visible) };
        let sharpen = if later { 0..0 } else { visible.clone() };
        let details = sharpen.clone().filter_map(|page| self.detail(page, view));
        let ahead = |distance| nearby(visible, count, distance, self.backward);
        let shown = || visible.clone().collect();
        let ranked = |rank: u8| move |job: Job| (rank, job);
        previews(shown())
            .map(ranked(0))
            .chain(details.map(ranked(1)))
            .chain(fulls(sharpen.collect()).map(ranked(2)))
            .chain(fulls(ahead(full_ahead)).map(ranked(3)))
            .chain(previews(ahead(PREVIEW_AHEAD)).map(ranked(4)))
            .filter(|(_, job)| !uploading(job))
            .collect()
    }

    /// 離れたページの画像を捨て、メモリが増え続けないようにする。
    fn evict(&mut self, visible: &Range<usize>, view: Region) {
        let full_ahead = self.full_ahead(visible);
        for (index, page) in self.pages.iter_mut().enumerate() {
            let near = |distance: usize| {
                index + distance >= visible.start && index < visible.end + distance
            };
            if !near(0) {
                page.detail = None;
            }
            if !near(full_ahead + 1) {
                page.full = None;
            }
            if !near(PREVIEW_AHEAD + 5) {
                page.preview = None;
            }
        }
        // 通り過ぎたページを送り続けると、今見えているページが後回しになる。
        let mut uploads = std::mem::take(&mut self.uploads);
        uploads.retain(|upload| {
            let job = upload.job;
            if let Some(region) = job.region {
                return visible.contains(&job.page)
                    && job.width == self.layout.width
                    && region.contains(self.shown(job.page, view));
            }
            if job.width != PREVIEW_WIDTH
                && job.width != full_width(self.sizes[job.page], self.layout.width)
            {
                return false;
            }
            let distance = if upload.job.width == PREVIEW_WIDTH {
                PREVIEW_AHEAD
            } else {
                0
            };
            let page = upload.job.page;
            page + distance >= visible.start && page < visible.end + distance.max(FULL_AHEAD)
        });
        self.uploads = uploads;
    }
}

/// ページ全体を1枚で持つときの幅。大きすぎるページは`MAX_PAGE_PIXELS`に収まるように縮める。
fn full_width(size: PageSize, width: usize) -> usize {
    if width * page_height(size, width) <= MAX_PAGE_PIXELS {
        return width;
    }
    let limit = (MAX_PAGE_PIXELS as f32 * size.width / size.height).sqrt();
    (limit as usize).clamp(MIN_WIDTH, width)
}

/// 区画より狭いページを中央に置くための、左の余白（物理ピクセル）。
fn margin(width: usize, pane: f32) -> f32 {
    ((pane - width as f32) / 2.0).max(0.0).floor()
}

/// 見えている範囲の外側を、近い順に並べる。同じ近さなら、進んでいる方向を先にする。
fn nearby(visible: &Range<usize>, count: usize, distance: usize, backward: bool) -> Vec<usize> {
    let mut pages = Vec::new();
    for step in 1..=distance {
        let after = Some(visible.end + step - 1).filter(|page| *page < count);
        let before = visible.start.checked_sub(step);
        let order = if backward {
            [before, after]
        } else {
            [after, before]
        };
        pages.extend(order.into_iter().flatten());
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::Area;

    #[test]
    fn 進む方向を先に近い順で並べる() {
        assert_eq!(nearby(&(3..5), 10, 2, false), [5, 2, 6, 1]);
        assert_eq!(nearby(&(3..5), 10, 2, true), [2, 5, 1, 6]);
    }

    #[test]
    fn 大きく拡大しても1枚の大きさは上限に収まる() {
        let a4 = PageSize {
            width: 595.0,
            height: 842.0,
        };
        assert_eq!(full_width(a4, 1920), 1920);
        let width = full_width(a4, MAX_WIDTH);
        let pixels = width * page_height(a4, width);
        assert!((MAX_PAGE_PIXELS * 9 / 10..=MAX_PAGE_PIXELS * 101 / 100).contains(&pixels));
    }

    /// 10ページのPDFを800×600の区画に出し、`frames`の操作を1フレームずつ渡す。
    fn operate(frames: Vec<Vec<egui::Event>>) -> (Viewer, Wanted) {
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        let mut viewer = Viewer::new(1, 2);
        viewer.opened(Ok(vec![size; 10].into()));
        let mut wanted = Wanted::new();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        // 最後に、動きが落ち着くまで待つ。
        let frames = frames.into_iter().chain(vec![Vec::new(); 60]);
        for (index, events) in frames.enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                time: Some(index as f64 / 60.0),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| wanted = viewer.show(ui, true, &mut 0));
            });
            output.textures_delta.clear();
        }
        (viewer, wanted)
    }

    fn wheel(delta: f32, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(Pos2::new(600.0, 450.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, delta),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            },
        ]
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]
    }

    /// ポインターの下にある、ページ番号と、ページの中の横と縦の位置。
    fn under_pointer(viewer: &Viewer) -> (usize, f32, f32) {
        let anchor = viewer.layout.anchor(viewer.offset.y + 450.0);
        let left = margin(viewer.layout.width, 800.0);
        let across = (viewer.offset.x + 600.0 - left) / viewer.layout.width as f32;
        (anchor.page, across, anchor.part)
    }

    #[test]
    fn ホイールで拡大してもポインターの下は動かない() {
        for distance in [2500.0, 100_000.0] {
            zoom_keeps_place(distance);
        }
    }

    /// `distance`だけ下へ動かしてから拡大する。大きい値なら文書の末尾になる。
    fn zoom_keeps_place(distance: f32) {
        let none = egui::Modifiers::NONE;
        let start = || vec![Vec::new(), wheel(-distance, none)];
        let settle = || vec![Vec::new(); 60];
        let before = operate(start()).0;
        let frames = [
            start(),
            settle(),
            vec![wheel(200.0, egui::Modifiers::COMMAND)],
        ];
        let after = operate(frames.concat()).0;

        assert!(after.layout.width > before.layout.width * 3 / 2);
        let (before, after) = (under_pointer(&before), under_pointer(&after));
        assert!(before.0 > 0);
        assert_eq!(before.0, after.0);
        assert!((before.1 - after.1).abs() < 0.005, "{before:?} {after:?}");
        assert!((before.2 - after.2).abs() < 0.005, "{before:?} {after:?}");
    }

    #[test]
    fn キーで拡大縮小し幅に合わせて戻せる() {
        let start = vec![Vec::new()];
        let zoom = |keys: &[egui::Key]| {
            let keys = keys.iter().map(|k| key(*k)).collect();
            operate([start.clone(), keys].concat()).0.layout.width
        };
        use egui::Key::{Minus, Num0, Plus, Semicolon};
        assert_eq!(zoom(&[Plus]), 960);
        assert_eq!(zoom(&[Semicolon]), 960);
        assert_eq!(zoom(&[Minus]), 666);
        assert_eq!(zoom(&[Plus, Plus, Num0]), 800);
    }

    #[test]
    fn ホイールの動きは同じフレームで描かれる() {
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        let mut viewer = Viewer::new(1, 2);
        viewer.opened(Ok(vec![size; 10].into()));
        let ctx = egui::Context::default();
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                viewer.show(ui, true, &mut 0);
            });
            output.textures_delta.clear();
            viewer.drawn
        };
        frame(wheel(0.0, egui::Modifiers::NONE));
        frame(Vec::new());
        // 小さい動きは、eguiもならさない。
        assert_eq!(frame(wheel(-5.0, egui::Modifiers::NONE)), 5.0);
        assert_eq!(frame(wheel(-5.0, egui::Modifiers::NONE)), 10.0);
        // 上の端より先へは行かない。
        assert_eq!(
            frame(
                [
                    wheel(7.0, egui::Modifiers::NONE),
                    wheel(7.0, egui::Modifiers::NONE)
                ]
                .concat()
            ),
            0.0
        );
    }

    #[test]
    fn 読み直しても位置と倍率が変わらない() {
        let size = |height| PageSize {
            width: 595.0,
            height,
        };
        let start = || {
            let zoom = vec![key(egui::Key::Plus)];
            let scroll = vec![wheel(-2500.0, egui::Modifiers::NONE)];
            operate([vec![Vec::new()], zoom, scroll].concat()).0
        };
        let run = |viewer: &mut Viewer| {
            let ctx = egui::Context::default();
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    viewer.show(ui, true, &mut 0);
                });
                output.textures_delta.clear();
            }
        };

        // 前にページが増えない限り、同じ場所のまま。
        let mut viewer = start();
        let (width, offset) = (viewer.layout.width, viewer.offset);
        assert!(offset.y > 0.0 && width == 960);
        viewer.opened(Ok(vec![size(842.0); 14].into()));
        run(&mut viewer);
        assert_eq!(viewer.layout.width, width);
        assert_eq!(viewer.layout.len(), 14);
        assert!(
            (viewer.offset - offset).length() < 1.0,
            "{:?}",
            viewer.offset
        );

        // ページが減ったら末尾に収まる。
        viewer.opened(Ok(vec![size(842.0); 1].into()));
        run(&mut viewer);
        let bottom = viewer.layout.total_height() as f32 - 600.0;
        assert!((viewer.offset.y - bottom).abs() < 1.0);
    }

    /// 800×600の区画に、落ち着くまで表示する。
    fn settle(viewer: &mut Viewer) {
        let ctx = egui::Context::default();
        for index in 0..20 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                time: Some(f64::from(index) / 60.0),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| viewer.show(ui, true, &mut 0));
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn 開き直すと同じ位置と倍率になる() {
        use egui::Key::{Minus, Plus};
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        // 幅に合わせたまま、縮小、拡大、文書の末尾。
        let cases: [(&[egui::Key], f32); 4] = [
            (&[], 2500.0),
            (&[Minus], 2500.0),
            (&[Plus, Plus, Plus], 2500.0),
            (&[Plus], 100_000.0),
        ];
        for (keys, distance) in cases {
            let keys: Vec<_> = keys.iter().map(|k| key(*k)).collect();
            let scroll = vec![wheel(-distance, egui::Modifiers::NONE)];
            let before = operate([vec![Vec::new()], keys, scroll].concat()).0;
            assert!(before.offset.y > 0.0);

            let mut after = Viewer::new(3, 4);
            after.restore(before.place.unwrap());
            assert_eq!(after.place, before.place);
            after.opened(Ok(vec![size; 10].into()));
            settle(&mut after);
            assert_eq!(after.layout.width, before.layout.width);
            assert_eq!(after.page_width, before.page_width);
            let moved = (after.offset - before.offset).length();
            assert!(moved < 0.5, "{:?} {:?}", before.offset, after.offset);
        }
    }

    #[test]
    fn 短くなったpdfや壊れた値でも末尾までに収まる() {
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        let top = crate::layout::Anchor {
            page: 500,
            part: 1e30,
            gap: -5.0,
        };
        let mut viewer = Viewer::new(1, 2);
        viewer.restore(Spot {
            top,
            left: 1e30,
            width: Some(-3.0),
        });
        viewer.opened(Ok(vec![size; 3].into()));
        settle(&mut viewer);
        let bottom = viewer.layout.total_height() as f32 - 600.0;
        assert_eq!(viewer.layout.width, MIN_WIDTH);
        assert!((viewer.offset.y - bottom).abs() < 1.0);
    }

    /// 800×600の区画に、1フレームずつ操作を渡す。
    struct Pane {
        ctx: egui::Context,
        viewer: Viewer,
        time: f64,
    }

    impl Pane {
        fn new() -> Self {
            let size = PageSize {
                width: 595.0,
                height: 842.0,
            };
            let mut viewer = Viewer::new(1, 2);
            viewer.opened(Ok(vec![size; 10].into()));
            let ctx = egui::Context::default();
            ctx.options_mut(|options| options.zoom_with_keyboard = false);
            let time = 0.0;
            let mut pane = Self { ctx, viewer, time };
            pane.settle();
            pane
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let viewer = &mut self.viewer;
            let mut output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| viewer.show(ui, true, &mut 0));
            });
            output.textures_delta.clear();
        }

        fn settle(&mut self) {
            (0..20).for_each(|_| self.frame(Vec::new()));
        }

        fn click(&mut self, pos: Pos2) {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(Vec::new());
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }

        fn alt(&mut self, key: Key) {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::ALT,
            }]);
            self.settle();
        }

        fn jump(&mut self, page: usize, area: Area) {
            let band = false;
            self.viewer.found(Spotlight { page, area, band });
            self.settle();
        }
    }

    const FIGURE: Area = Area {
        left: 100.0,
        top: 400.0,
        right: 300.0,
        bottom: 500.0,
    };

    #[test]
    fn リンクをクリックすると行き先を頼む() {
        let mut pane = Pane::new();
        // ページは幅800なので、1ポイントは約1.34ピクセル。
        let unit = 800.0 / 595.0;
        let inside = Pos2::new(110.0 * unit, 105.0 * unit);
        pane.click(inside);
        // リンクは、ポインターが載ったページの分だけ、1回だけ頼む。
        assert_eq!(pane.viewer.asks, [Ask::Links(0)]);
        pane.viewer.asks.clear();

        let link = |left: f32, target| Link {
            area: Area {
                left,
                top: 100.0,
                right: left + 20.0,
                bottom: 110.0,
            },
            target,
        };
        let to = Destination {
            page: 3,
            x: None,
            y: Some(400.0),
        };
        let links = vec![
            link(100.0, Target::Place(to)),
            link(200.0, Target::Url("https://example.com".to_owned())),
            link(300.0, Target::Url("file:///C:/a.exe".to_owned())),
        ];
        pane.viewer.linked(0, links);
        pane.click(inside);
        assert_eq!(pane.viewer.asks, [Ask::Spotlight(to)]);
        pane.viewer.asks.clear();

        pane.click(Pos2::new(210.0 * unit, 105.0 * unit));
        assert_eq!(pane.viewer.url.take().unwrap(), "https://example.com");
        // 開かせないURLと、リンクのない所。
        pane.click(Pos2::new(310.0 * unit, 105.0 * unit));
        pane.click(Pos2::new(110.0 * unit, 200.0 * unit));
        assert!(pane.viewer.asks.is_empty() && pane.viewer.url.is_none());
    }

    #[test]
    fn 飛んだ先が見えて元の位置と倍率に戻れる() {
        let mut pane = Pane::new();
        pane.frame(key(Key::Plus));
        pane.settle();
        pane.frame(wheel(-700.0, Modifiers::NONE));
        pane.settle();
        let (width, start) = (pane.viewer.layout.width, pane.viewer.offset);
        assert!(start.y > 0.0);

        pane.jump(5, FIGURE);
        let unit = width as f32 / 595.0;
        let top = pane.viewer.layout.page(5).start as f32 + 400.0 * unit;
        assert!((pane.viewer.offset.y - (top - 150.0)).abs() < 1.0);

        // 飛んだ先で倍率を変えても、戻ると元の倍率になる。
        pane.frame(key(Key::Num0));
        pane.settle();
        let there = pane.viewer.offset;
        pane.alt(Key::ArrowLeft);
        assert_eq!(pane.viewer.layout.width, width);
        assert!((pane.viewer.offset - start).length() < 0.5);
        // それより前はない。
        pane.alt(Key::ArrowLeft);
        assert!((pane.viewer.offset - start).length() < 0.5);
        pane.alt(Key::ArrowRight);
        assert_eq!(pane.viewer.layout.width, 800);
        assert!((pane.viewer.offset - there).length() < 0.5);

        // 戻ってから別の所へ飛ぶと、進む先は消える。
        pane.alt(Key::ArrowLeft);
        pane.jump(7, FIGURE);
        let other = pane.viewer.offset;
        pane.alt(Key::ArrowRight);
        assert_eq!(pane.viewer.offset, other);
    }

    #[test]
    fn 大きい図は全体が見えるように飛ぶ() {
        let mut pane = Pane::new();
        let tall = Area {
            top: 200.0,
            bottom: 600.0,
            ..FIGURE
        };
        pane.jump(2, tall);
        let unit = 800.0 / 595.0;
        let start = pane.viewer.layout.page(2).start as f32;
        let (top, bottom) = (start + 200.0 * unit, start + 600.0 * unit);
        let view = pane.viewer.offset.y..=pane.viewer.offset.y + 600.0;
        assert!(view.contains(&top) && view.contains(&bottom), "{view:?}");
    }

    #[test]
    fn 拡大していて横にはみ出す飛び先は見える所まで動かす() {
        let mut pane = Pane::new();
        (0..6).for_each(|_| pane.frame(key(Key::Plus)));
        pane.settle();
        let right = Area {
            left: 450.0,
            right: 550.0,
            ..FIGURE
        };
        pane.jump(1, right);
        let unit = pane.viewer.layout.width as f32 / 595.0;
        let view = pane.viewer.offset.x..=pane.viewer.offset.x + 800.0;
        assert!(view.contains(&(450.0 * unit)) && view.contains(&(550.0 * unit)));
    }

    #[test]
    fn 読み直してなくなったページには飛ばない() {
        let mut pane = Pane::new();
        pane.jump(500, FIGURE);
        assert_eq!(pane.viewer.offset, Vec2::ZERO);
        assert!(pane.viewer.back.is_empty());
    }

    #[test]
    fn 大きく拡大したら見えている部分だけを頼む() {
        let keys = [vec![Vec::new()], vec![key(egui::Key::Plus); 12]].concat();
        let (viewer, jobs) = operate(keys);
        let width = viewer.layout.width;
        let jobs: Vec<_> = jobs.into_iter().map(|(_, job)| job).collect();
        let job = jobs.iter().find(|job| job.region.is_some());
        let job = job.expect("部分の依頼がある");
        let region = job.region.unwrap();
        assert_eq!(job.width, width);
        assert!(region.x.len() <= 800 + 2 * DETAIL_MARGIN + 1);
        assert!(region.y.len() <= 600 + 2 * DETAIL_MARGIN + 1);
        let whole = |job: &&Job| job.region.is_none() && job.width != PREVIEW_WIDTH;
        assert!(jobs.iter().filter(whole).all(|job| job.width < width));
    }

    #[test]
    fn 端では存在するページだけを並べる() {
        assert_eq!(nearby(&(0..1), 3, 5, false), [1, 2]);
        assert_eq!(nearby(&(2..3), 3, 5, false), [1, 0]);
    }
}
