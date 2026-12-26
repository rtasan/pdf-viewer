//! 描画スレッド。PDFの読み込みと描画をすべてここで行い、画面を待たせない。

use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
};

use eframe::egui::{ColorImage, Context};

use crate::{
    layout::{Region, Span, page_height},
    panes::TabId,
    pdfium::{Document, PageSize, Raster},
};

/// 1フレームで送る量を小さくするため、ページをこの高さの横帯に切る。
const STRIP_HEIGHT: usize = 256;

pub type DocId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub doc: DocId,
    /// 頼んだタブ。同じPDFでも、タブごとに位置と大きさが違う。
    pub tab: TabId,
    pub page: usize,
    /// ページ全体の幅。
    pub width: usize,
    /// 描く部分。なければページ全体。
    pub region: Option<Region>,
}

impl Job {
    /// 頼んだタブが違うだけで、描くものは同じか。
    pub fn same_picture(&self, other: &Self) -> bool {
        Self { tab: 0, ..*self } == Self { tab: 0, ..*other }
    }
}

pub enum Event {
    Opened {
        doc: DocId,
        sizes: Result<Vec<PageSize>, String>,
    },
    Rendered {
        job: Job,
        strips: Vec<ColorImage>,
    },
}

enum Command {
    Open(DocId, PathBuf),
    Close(DocId),
}

/// 描画スレッドへの頼みごと。
#[derive(Default)]
struct Inbox {
    commands: VecDeque<Command>,
    /// 描いてほしいページ。先頭ほど急ぐ。
    jobs: Vec<Job>,
}

type Shared = Arc<(Mutex<Inbox>, Condvar)>;

pub struct Renderer {
    inbox: Shared,
    events: Receiver<Event>,
}

impl Renderer {
    /// PDFiumは同時に1つの処理しかできないので、すべてのPDFを1本のスレッドで扱う。
    pub fn new(repaint: impl Fn() + Send + 'static) -> Self {
        let inbox = Shared::default();
        let (sender, events) = mpsc::channel();
        let worker_inbox = Arc::clone(&inbox);
        thread::spawn(move || {
            let send = |event| {
                let sent = sender.send(event).is_ok();
                repaint();
                sent
            };
            work(&worker_inbox, send);
        });
        Self { inbox, events }
    }

    /// 何も描かない。画面側のテストに使う。
    #[cfg(test)]
    pub fn fake() -> Self {
        Self {
            inbox: Shared::default(),
            events: mpsc::channel().1,
        }
    }

    pub fn open(&self, doc: DocId, path: PathBuf) {
        self.tell(|inbox| inbox.commands.push_back(Command::Open(doc, path)));
    }

    pub fn close(&self, doc: DocId) {
        self.tell(|inbox| inbox.commands.push_back(Command::Close(doc)));
    }

    /// 一覧を丸ごと置き換える。通り過ぎたページの依頼は、これで消える。
    ///
    /// 描いている最中のページがもう一度入ることがあるが、無駄な描画が1回増えるだけなので許す。
    pub fn request(&self, wanted: Vec<Job>) {
        self.tell(|inbox| inbox.jobs = wanted);
    }

    fn tell(&self, change: impl FnOnce(&mut Inbox)) {
        let (inbox, changed) = &*self.inbox;
        change(&mut inbox.lock().expect("描画スレッドが異常終了した"));
        changed.notify_one();
    }

    #[cfg(test)]
    pub fn requested(&self) -> Vec<Job> {
        self.inbox.0.lock().unwrap().jobs.clone()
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

fn read(path: &Path) -> Result<Document, String> {
    // Windowsの`fs::read`は、ほかのアプリの書き込みと削除を許す共有モードで開き、すぐ閉じる。
    fs::read(path)
        .map_err(|e| format!("{}を読めない: {e}", path.display()))
        .and_then(Document::open)
}

fn work(inbox: &Shared, send: impl Fn(Event) -> bool) {
    let (inbox, changed) = &**inbox;
    let mut documents = HashMap::new();
    loop {
        let (command, job) = {
            let inbox = inbox.lock().expect("画面側が異常終了した");
            let mut inbox = changed
                .wait_while(inbox, |inbox| {
                    inbox.commands.is_empty() && inbox.jobs.is_empty()
                })
                .expect("画面側が異常終了した");
            match inbox.commands.pop_front() {
                Some(command) => (Some(command), None),
                None => (None, Some(inbox.jobs.remove(0))),
            }
        };
        let event = match (command, job) {
            (Some(Command::Open(doc, path)), _) => {
                let sizes = read(&path).map(|document| {
                    let sizes = document.sizes().to_vec();
                    documents.insert(doc, document);
                    sizes
                });
                Event::Opened { doc, sizes }
            }
            (Some(Command::Close(doc)), _) => {
                documents.remove(&doc);
                continue;
            }
            (None, Some(job)) => match documents.get(&job.doc) {
                Some(document) => Event::Rendered {
                    job,
                    strips: draw(document, job),
                },
                None => continue,
            },
            (None, None) => continue,
        };
        if !send(event) {
            return;
        }
    }
}

fn draw(document: &Document, job: Job) -> Vec<ColorImage> {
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
    cut(&document.render(job.page, job.width, height, region))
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
        let renderer = Renderer::new(|| {});
        renderer.open(7, PathBuf::from("ない.pdf"));
        let event = renderer.events.recv().unwrap();
        assert!(matches!(
            event,
            Event::Opened {
                doc: 7,
                sizes: Err(_)
            }
        ));
    }
}
