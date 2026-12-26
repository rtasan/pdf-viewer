//! PDFを1つ、縦に連続して表示する。

use std::{collections::VecDeque, ops::Range};

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, ScrollArea, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    layout::{Layout, Region, Span, page_height},
    pdfium::PageSize,
    renderer::{Event, Job, Renderer},
};

/// 描画が間に合わないときに出す、低解像度版の幅。
const PREVIEW_WIDTH: usize = 240;
/// 見えている範囲から何ページ先まで、低解像度版と本来の解像度を用意するか。
const PREVIEW_AHEAD: usize = 30;
const FULL_AHEAD: usize = 2;
/// 1フレームでGPUに送るピクセル数の目安。多いとフレームが遅れる。
const UPLOAD_PIXELS_PER_FRAME: usize = 2_000_000;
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
struct Picture {
    /// ページ全体の幅。
    width: usize,
    /// ページの一部だけの画像なら、その範囲。
    region: Option<Region>,
    strips: Vec<TextureHandle>,
}

#[derive(Default)]
struct Page {
    preview: Option<Picture>,
    full: Option<Picture>,
    /// 大きく拡大したときの、見えている部分だけの画像。
    detail: Option<Picture>,
}

impl Page {
    /// 今の幅で、`region`をにじまずに出せるか。
    fn sharp(&self, width: usize, region: Region) -> bool {
        let whole = self.full.as_ref().is_some_and(|full| full.width == width);
        whole
            || self
                .detail
                .as_ref()
                .is_some_and(|detail| detail.covers(width, region))
    }
}

impl Picture {
    fn covers(&self, width: usize, region: Region) -> bool {
        self.width == width && self.region.is_some_and(|own| own.contains(region))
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

pub struct Viewer {
    renderer: Renderer,
    sizes: Vec<PageSize>,
    layout: Layout,
    pages: Vec<Page>,
    uploads: VecDeque<Upload>,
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
    backward: bool,
    /// ページをめくるより速く動いている。本来の解像度は間に合わないので後回しにする。
    fast: bool,
    /// 次のフレームで動かしたい位置（ポイント）。
    scroll_to: Option<Vec2>,
    error: Option<String>,
    pub coverage: Coverage,
}

impl Viewer {
    pub fn new(renderer: Renderer) -> Self {
        Self {
            renderer,
            sizes: Vec::new(),
            layout: Layout::default(),
            pages: Vec::new(),
            uploads: VecDeque::new(),
            offset: Vec2::ZERO,
            pane: Vec2::ZERO,
            page_width: None,
            focus: Vec2::ZERO,
            resized_at: f64::NEG_INFINITY,
            settled: true,
            backward: false,
            fast: false,
            scroll_to: None,
            error: None,
            coverage: Coverage::default(),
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
    fn zoom_input(&mut self, ui: &egui::Ui, scale: f32) {
        let command = egui::Modifiers::COMMAND;
        let (pinch, pointer, keys, fit) = ui.input_mut(|input| {
            // 日本語配列では、`Ctrl++`をShiftなしで押すと`;`になる。
            let bigger = [egui::Key::Plus, egui::Key::Equals, egui::Key::Semicolon]
                .into_iter()
                .filter(|key| input.consume_key(command, *key))
                .count() as i32;
            let smaller = i32::from(input.consume_key(command, egui::Key::Minus));
            (
                input.zoom_delta(),
                input.pointer.hover_pos(),
                ZOOM_STEP.powi(bigger - smaller),
                input.consume_key(command, egui::Key::Num0),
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
        if width == self.layout.width {
            return;
        }
        let layout = Layout::new(&self.sizes, width);
        let old = std::mem::replace(&mut self.layout, layout);
        if old.width == 0 {
            return;
        }
        let offset = self.scroll_to.unwrap_or(self.offset) * scale;
        let left = |width: usize, pane: Vec2| margin(width, pane.x * scale);
        let across = (offset.x + focus.x - left(old.width, old_pane)) / old.width as f32;
        let anchor = old.anchor(offset.y + focus.y);
        let target = Vec2::new(
            across * width as f32 + left(width, pane) - focus.x,
            self.layout.position(anchor) - focus.y,
        );
        let content = Vec2::new(width as f32, self.layout.total_height() as f32);
        let limit = (content - pane * scale).max(Vec2::ZERO);
        self.scroll_to = Some(target.clamp(Vec2::ZERO, limit) / scale);
        self.resized_at = now;
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive();
        self.upload(ui.ctx());
        if let Some(error) = &self.error {
            let text = egui::RichText::new(error).size(16.0).color(Color32::WHITE);
            ui.centered_and_justified(|ui| ui.label(text));
            return;
        }
        if self.sizes.is_empty() {
            return;
        }

        let scale = ui.pixels_per_point();
        self.zoom_input(ui, scale);
        let now = ui.input(|input| input.time);
        self.relayout(ui.max_rect().size(), scale, now);
        self.settled = now - self.resized_at >= SETTLE_SECONDS;
        if !self.settled {
            ui.ctx().request_repaint();
        }

        // 端での跳ね返りは、拡大した直後に位置をずらすので切る。
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut area = ScrollArea::both()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        let asked = self.scroll_to.take();
        if let Some(offset) = asked {
            area = area.scroll_offset(offset);
        }
        let output = area.show_viewport(ui, |ui, view| {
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

        let view = output.inner;
        let visible = self.layout.visible(view.y.start..view.y.end);
        self.evict(&visible, view);
        let mut wanted = self.wanted(&visible, view);
        if self.uploads.len() >= MAX_UPLOADS {
            wanted.clear();
        }
        self.renderer.request(wanted);
    }

    fn receive(&mut self) {
        while let Some(event) = self.renderer.try_next() {
            match event {
                Event::Opened(Ok(sizes)) => {
                    self.pages = sizes.iter().map(|_| Page::default()).collect();
                    self.sizes = sizes;
                }
                Event::Opened(Err(error)) => self.error = Some(error),
                Event::Rendered { job, strips } => self.uploads.push_back(Upload {
                    job,
                    waiting: strips.into(),
                    done: Vec::new(),
                }),
            }
        }
    }

    /// 上限まで画像をGPUに送る。ページ全体を送り終えてから表示を切り替える。
    fn upload(&mut self, ctx: &egui::Context) {
        let mut budget = UPLOAD_PIXELS_PER_FRAME;
        while let Some(upload) = self.uploads.front_mut() {
            while let Some(strip) = upload.waiting.pop_front() {
                budget = budget.saturating_sub(strip.pixels().len());
                let name = format!("page {}", upload.job.page);
                upload
                    .done
                    .push(ctx.load_texture(name, strip, TextureOptions::LINEAR));
                if budget == 0 {
                    break;
                }
            }
            if upload.waiting.is_empty() {
                let upload = self.uploads.pop_front().expect("先頭がある");
                let page = &mut self.pages[upload.job.page];
                let picture = Some(Picture {
                    width: upload.job.width,
                    region: upload.job.region,
                    strips: upload.done,
                });
                if upload.job.region.is_some() {
                    page.detail = picture;
                } else if upload.job.width == PREVIEW_WIDTH {
                    page.preview = picture;
                } else {
                    page.full = picture;
                }
            }
            if budget == 0 {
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
        (!ready && !uploading).then(|| Job {
            page,
            width,
            region: Some(shown.grow(DETAIL_MARGIN, width, height)),
        })
    }

    /// 急ぐ順に、まだ描いていないページを並べる。
    fn wanted(&self, visible: &Range<usize>, view: Region) -> Vec<Job> {
        let uploading = |job: &Job| self.uploads.iter().any(|upload| upload.job == *job);
        let previews = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let missing = self.pages[page].preview.is_none() && self.pages[page].full.is_none();
                missing.then_some(Job {
                    page,
                    width: PREVIEW_WIDTH,
                    region: None,
                })
            })
        };
        let fulls = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let width = full_width(self.sizes[page], self.layout.width);
                let full = self.pages[page].full.as_ref();
                (full.is_none_or(|full| full.width != width)).then_some(Job {
                    page,
                    width,
                    region: None,
                })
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
        previews(shown())
            .chain(details)
            .chain(fulls(sharpen.collect()))
            .chain(fulls(ahead(full_ahead)))
            .chain(previews(ahead(PREVIEW_AHEAD)))
            .filter(|job| !uploading(job))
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
    fn operate(frames: Vec<Vec<egui::Event>>) -> Viewer {
        let size = PageSize {
            width: 595.0,
            height: 842.0,
        };
        let mut viewer = Viewer::new(Renderer::fake(vec![size; 10]));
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
                    .show(ui, |ui| viewer.show(ui));
            });
            output.textures_delta.clear();
        }
        viewer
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
        let before = operate(start());
        let frames = [
            start(),
            settle(),
            vec![wheel(200.0, egui::Modifiers::COMMAND)],
        ];
        let after = operate(frames.concat());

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
            operate([start.clone(), keys].concat()).layout.width
        };
        use egui::Key::{Minus, Num0, Plus, Semicolon};
        assert_eq!(zoom(&[Plus]), 960);
        assert_eq!(zoom(&[Semicolon]), 960);
        assert_eq!(zoom(&[Minus]), 666);
        assert_eq!(zoom(&[Plus, Plus, Num0]), 800);
    }

    #[test]
    fn 大きく拡大したら見えている部分だけを頼む() {
        let keys = [vec![Vec::new()], vec![key(egui::Key::Plus); 12]].concat();
        let viewer = operate(keys);
        let width = viewer.layout.width;
        let jobs = viewer.renderer.requested();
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
