//! 描画スレッド。PDFの読み込みと描画をすべてここで行い、画面を待たせない。

use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
};

use eframe::egui::{ColorImage, Context};

use crate::{
    layout::{Region, Span, page_height},
    pdfium::{Document, PageSize, Raster},
};

/// 1フレームで送る量を小さくするため、ページをこの高さの横帯に切る。
const STRIP_HEIGHT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub page: usize,
    /// ページ全体の幅。
    pub width: usize,
    /// 描く部分。なければページ全体。
    pub region: Option<Region>,
}

pub enum Event {
    Opened(Result<Vec<PageSize>, String>),
    Rendered { job: Job, strips: Vec<ColorImage> },
}

/// 描いてほしいページの一覧。先頭ほど急ぐ。
type Jobs = Arc<(Mutex<Vec<Job>>, Condvar)>;

pub struct Renderer {
    jobs: Jobs,
    events: Receiver<Event>,
}

impl Renderer {
    pub fn open(path: PathBuf, repaint: impl Fn() + Send + 'static) -> Self {
        let jobs = Jobs::default();
        let (sender, events) = mpsc::channel();
        let worker_jobs = Arc::clone(&jobs);
        thread::spawn(move || {
            let send = |event| {
                let sent = sender.send(event).is_ok();
                repaint();
                sent
            };
            work(path, &worker_jobs, send);
        });
        Self { jobs, events }
    }

    /// 描かずに、大きさだけを知らせる。画面側のテストに使う。
    #[cfg(test)]
    pub fn fake(sizes: Vec<PageSize>) -> Self {
        let (sender, events) = mpsc::channel();
        sender.send(Event::Opened(Ok(sizes))).unwrap();
        let jobs = Jobs::default();
        Self { jobs, events }
    }

    #[cfg(test)]
    pub fn requested(&self) -> Vec<Job> {
        self.jobs.0.lock().unwrap().clone()
    }

    /// 一覧を丸ごと置き換える。通り過ぎたページの依頼は、これで消える。
    ///
    /// 描いている最中のページがもう一度入ることがあるが、無駄な描画が1回増えるだけなので許す。
    pub fn request(&self, wanted: Vec<Job>) {
        let (jobs, changed) = &*self.jobs;
        *jobs.lock().expect("描画スレッドが異常終了した") = wanted;
        changed.notify_one();
    }

    pub fn try_next(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

/// 画面ができる前からPDFを読み始められるように、再描画の依頼先は後から渡す。
#[derive(Clone, Default)]
pub struct Repaint(Arc<Mutex<Option<Context>>>);

impl Repaint {
    pub fn attach(&self, ctx: Context) {
        *self.0.lock().expect("ロック中に異常終了した") = Some(ctx);
        // 取り付ける前に届いた分を取りこぼさない。
        self.request();
    }

    pub fn request(&self) {
        if let Some(ctx) = &*self.0.lock().expect("ロック中に異常終了した") {
            ctx.request_repaint();
        }
    }
}

fn work(path: PathBuf, jobs: &Jobs, send: impl Fn(Event) -> bool) {
    // Windowsの`fs::read`は、ほかのアプリの書き込みと削除を許す共有モードで開き、すぐ閉じる。
    let document = fs::read(&path)
        .map_err(|e| format!("{}を読めない: {e}", path.display()))
        .and_then(Document::open);
    let document = match document {
        Ok(document) => document,
        Err(error) => {
            send(Event::Opened(Err(error)));
            return;
        }
    };
    if !send(Event::Opened(Ok(document.sizes().to_vec()))) {
        return;
    }

    let (jobs, changed) = &**jobs;
    loop {
        let job = {
            let jobs = jobs.lock().expect("画面側が異常終了した");
            let mut jobs = changed
                .wait_while(jobs, |jobs| jobs.is_empty())
                .expect("画面側が異常終了した");
            jobs.remove(0)
        };
        let height = page_height(document.sizes()[job.page], job.width);
        let whole = Region {
            x: Span {
                start: 0,
                end: job.width,
            },
            y: Span {
                start: 0,
                end: height,
            },
        };
        let region = job.region.unwrap_or(whole);
        let strips = cut(&document.render(job.page, job.width, height, region));
        if !send(Event::Rendered { job, strips }) {
            return;
        }
    }
}

fn cut(raster: &Raster) -> Vec<ColorImage> {
    raster
        .rgba
        .chunks(raster.width * STRIP_HEIGHT * 4)
        .map(|strip| {
            let size = [raster.width, strip.len() / 4 / raster.width];
            ColorImage::from_rgba_premultiplied(size, strip)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 横帯に切っても全部の行が残る() {
        let (width, height) = (3, STRIP_HEIGHT + 10);
        let raster = Raster {
            width,
            rgba: (0..height).flat_map(|y| [(y % 251) as u8; 12]).collect(),
        };
        let strips = cut(&raster);
        let sizes: Vec<_> = strips.iter().map(|strip| strip.resolution()).collect();
        assert_eq!(sizes, [[3, STRIP_HEIGHT], [3, 10]]);
        assert_eq!(strips[1].pixels()[0].r(), (STRIP_HEIGHT % 251) as u8);
    }

    #[test]
    fn 開けないファイルはエラーを知らせる() {
        let renderer = Renderer::open(PathBuf::from("ない.pdf"), || {});
        let event = renderer.events.recv().unwrap();
        assert!(matches!(event, Event::Opened(Err(_))));
    }
}
