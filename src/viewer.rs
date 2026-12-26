//! タブ1枚分の表示。PDFを1つ、縦に連続して出す。

use std::{collections::VecDeque, ops::Range, sync::Arc};

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, ScrollArea, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    history::Spot,
    layout::{Layout, Region, Span, page_height},
    panes::TabId,
    pdfium::PageSize,
    renderer::{DocId, Job},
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

/// 描く依頼と、急ぐ順（小さいほど先）。
pub type Wanted = Vec<(u8, Job)>;

pub struct Viewer {
    tab: TabId,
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
    /// 開いたら最初に出す場所。
    restore: Option<Spot>,
    /// 今見えている場所。開き終わるまでは、最初に出す場所。
    pub place: Option<Spot>,
    /// 最後に描いた位置の上端（ポイント）。
    pub drawn: f32,
    error: Option<String>,
    pub coverage: Coverage,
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

    /// 裏に回ったら、戻ったときにすぐ出す分だけを残して画像を捨てる。
    pub fn hide(&mut self, scale: f32) {
        if !std::mem::replace(&mut self.shown, false) {
            return;
        }
        self.uploads.clear();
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
        if width == self.layout.width && !reloaded {
            return;
        }
        let layout = Layout::new(&self.sizes, width);
        let old = std::mem::replace(&mut self.layout, layout);
        let left = |width: usize, pane: Vec2| margin(width, pane.x * scale);
        let (across, anchor) = if old.width == 0 {
            let Some(place) = self.restore.take() else {
                return;
            };
            (place.left, place.top)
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
        self.resized_at = now;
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
        let now = ui.input(|input| input.time);
        self.relayout(ui.max_rect().size(), scale, now);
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
