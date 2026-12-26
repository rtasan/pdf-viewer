//! PDFを1つ、縦に連続して表示する。

use std::{collections::VecDeque, ops::Range};

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, ScrollArea, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    layout::Layout,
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
/// GPUへ送る順番を待てるページ数。溜まったら、減るまで新しく描かない。
const MAX_UPLOADS: usize = 3;

/// 1ページ分の画像。横帯を上から順に並べたもの。
struct Picture {
    width: usize,
    strips: Vec<TextureHandle>,
}

#[derive(Default)]
struct Page {
    preview: Option<Picture>,
    full: Option<Picture>,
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
    offset: f32,
    backward: bool,
    /// ページをめくるより速く動いている。本来の解像度は間に合わないので後回しにする。
    fast: bool,
    /// 次のフレームで動かしたい位置（ポイント）。
    pub scroll_to: Option<f32>,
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
            offset: 0.0,
            backward: false,
            fast: false,
            scroll_to: None,
            error: None,
            coverage: Coverage::default(),
        }
    }

    /// 一番下までスクロールしたときの位置（ポイント）。
    pub fn max_offset(&self, ui: &egui::Ui) -> f32 {
        let content = self.layout.total_height() as f32 / ui.pixels_per_point();
        (content - ui.max_rect().height()).max(0.0)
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
        let width = (ui.available_width() * scale).floor() as usize;
        if width > 0 && width != self.layout.width {
            let old = self.layout.total_height();
            self.layout = Layout::new(&self.sizes, width);
            if old > 0 {
                let ratio = self.layout.total_height() as f32 / old as f32;
                self.scroll_to = Some(self.offset * ratio);
            }
        }

        let mut area = ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO);
        if let Some(offset) = self.scroll_to.take() {
            area = area.vertical_scroll_offset(offset);
        }
        let output = area.show_viewport(ui, |ui, view| {
            let height = self.layout.total_height() as f32 / scale;
            ui.set_height(height);
            // ピクセルの境目に合わせないと、文字がにじむ。
            let origin = ui.max_rect().left_top() * scale;
            let origin = Pos2::new(origin.x.round(), origin.y.round());
            let view = (view.min.y * scale).max(0.0) as usize..(view.max.y * scale).ceil() as usize;
            self.paint(ui, origin, scale, view.clone());
            view
        });
        let offset = output.state.clamped_offset().y;
        if offset != self.offset {
            self.backward = offset < self.offset;
        }
        self.fast = (offset - self.offset).abs() > output.inner_rect.height() * 0.5;
        self.offset = offset;

        let visible = self.layout.visible(output.inner);
        self.evict(&visible);
        let mut wanted = self.wanted(&visible);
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
                    strips: upload.done,
                });
                if upload.job.width == PREVIEW_WIDTH {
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

    fn paint(&mut self, ui: &egui::Ui, origin: Pos2, scale: f32, view: Range<usize>) {
        let painter = ui.painter();
        let to_points = |rect: Rect| rect / scale;
        let mut coverage = Coverage::default();
        for index in self.layout.visible(view.clone()) {
            let span = self.layout.page(index);
            let rect = Rect::from_min_size(
                origin + Vec2::new(0.0, span.start as f32),
                Vec2::new(self.layout.width as f32, span.len() as f32),
            );
            painter.rect_filled(to_points(rect), 0.0, Color32::WHITE);

            let page = &self.pages[index];
            let shown = span.end.min(view.end) - span.start.max(view.start);
            match (&page.full, &page.preview) {
                (Some(full), _) if full.width == self.layout.width => coverage.full += shown,
                (Some(_), _) | (None, Some(_)) => coverage.preview += shown,
                (None, None) => coverage.blank += shown,
            }
            let Some(picture) = page.full.as_ref().or(page.preview.as_ref()) else {
                continue;
            };
            // 幅を変えた直後と低解像度版は、引き伸ばして出す。
            let zoom = self.layout.width as f32 / picture.width as f32;
            let mut top = rect.top();
            for strip in &picture.strips {
                let size = strip.resolution_vec2() * zoom;
                let strip_rect = Rect::from_min_size(Pos2::new(rect.left(), top), size);
                top += size.y;
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                let strip_rect = strip_rect.intersect(rect);
                painter.image(strip.id(), to_points(strip_rect), uv, Color32::WHITE);
            }
        }
        self.coverage = coverage;
    }

    /// 急ぐ順に、まだ描いていないページを並べる。
    fn wanted(&self, visible: &Range<usize>) -> Vec<Job> {
        let uploading = |job: &Job| self.uploads.iter().any(|upload| upload.job == *job);
        let previews = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let missing = self.pages[page].preview.is_none() && self.pages[page].full.is_none();
                missing.then_some(Job {
                    page,
                    width: PREVIEW_WIDTH,
                })
            })
        };
        let fulls = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let width = self.layout.width;
                let full = self.pages[page].full.as_ref();
                (full.is_none_or(|full| full.width != width)).then_some(Job { page, width })
            })
        };
        let count = self.layout.len();
        let full_ahead = if self.fast { 0 } else { FULL_AHEAD };
        let ahead = |distance| nearby(visible, count, distance, self.backward);
        let shown = || visible.clone().collect();
        previews(shown())
            .chain(fulls(if self.fast { Vec::new() } else { shown() }))
            .chain(fulls(ahead(full_ahead)))
            .chain(previews(ahead(PREVIEW_AHEAD)))
            .filter(|job| !uploading(job))
            .collect()
    }

    /// 離れたページの画像を捨て、メモリが増え続けないようにする。
    fn evict(&mut self, visible: &Range<usize>) {
        for (index, page) in self.pages.iter_mut().enumerate() {
            let near = |distance: usize| {
                index + distance >= visible.start && index < visible.end + distance
            };
            if !near(FULL_AHEAD + 1) {
                page.full = None;
            }
            if !near(PREVIEW_AHEAD + 5) {
                page.preview = None;
            }
        }
        // 通り過ぎたページを送り続けると、今見えているページが後回しになる。
        self.uploads.retain(|upload| {
            let distance = if upload.job.width == PREVIEW_WIDTH {
                PREVIEW_AHEAD
            } else {
                0
            };
            let page = upload.job.page;
            page + distance >= visible.start && page < visible.end + distance.max(FULL_AHEAD)
        });
    }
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
    fn 端では存在するページだけを並べる() {
        assert_eq!(nearby(&(0..1), 3, 5, false), [1, 2]);
        assert_eq!(nearby(&(2..3), 3, 5, false), [1, 0]);
    }
}
