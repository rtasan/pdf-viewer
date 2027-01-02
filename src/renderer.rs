//! 描画スレッド。PDFの読み込みと描画をすべてここで行い、画面を待たせない。

use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{ColorImage, Context};

use crate::{
    layout::{Region, Span, page_height},
    outline::Heading,
    panes::TabId,
    pdfium::{Document, PageSize, Raster, Trouble},
    peek::{Goal, LEAST, Limit, Shot, around, shoot},
    target::{Destination, Found, Link, Spotlight},
    text::PageText,
    watch::{self, Watch},
};

/// 1フレームで送る量を小さくするため、ページをこの高さの横帯に切る。
const STRIP_HEIGHT: usize = 256;
/// 頼まれることがなくなってから、開いたままのページを閉じるまでの時間。
const REST: Duration = Duration::from_secs(5);

/// 描くものがあるときに、1つ描くごとにリンクを読むページの数。スクロールを待たせないため、少なくする。
const LINKS_PER_JOB: usize = 4;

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
    /// 開いた。書き換えられて読み直したときも、もう一度届く。
    Opened {
        doc: DocId,
        sizes: Result<Vec<PageSize>, Trouble>,
    },
    Rendered {
        job: Job,
        strips: Vec<ColorImage>,
    },
    /// ページにあるリンク。
    Links {
        tab: TabId,
        page: usize,
        links: Vec<Link>,
    },
    /// ページの文字。
    Text {
        tab: TabId,
        page: usize,
        text: PageText,
    },
    /// 各ページに印刷された番号。先頭から数えた番号と同じなら空。
    Labels {
        tab: TabId,
        labels: Vec<String>,
    },
    /// 検索で比べる形に直した、ページの文章。
    Read {
        tab: TabId,
        page: usize,
        text: String,
    },
    Outline {
        doc: DocId,
        headings: Vec<Heading>,
    },
    Peeked {
        tab: TabId,
        goal: Goal,
        image: ColorImage,
        shot: Shot,
    },
    /// 飛び先の範囲。推定できなければ`None`。
    Reached {
        tab: TabId,
        to: Destination,
        found: Option<Found>,
    },
    /// 光らせる範囲。
    Found {
        tab: TabId,
        goal: Goal,
        spotlight: Spotlight,
        reference: Option<ReferenceRequest>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceRequest(pub u64);

/// ページを描くこと以外で、PDFから読んでほしいもの。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// ページにあるリンク。
    Links(usize),
    /// ページの文字。
    Text(usize),
    /// 各ページに印刷された番号。
    Labels,
    /// 参照先か、参照している所で光らせる範囲。
    Spotlight(Goal),
    /// 飛び先の範囲。飛ばずに、何を指しているかを調べる。
    Reach(Destination),
    /// 目次。
    Outline,
    /// 目次の見出しで光らせる範囲。
    Heading(usize),
    /// 参照先か、参照している所の周りの、小窓に出す画像。
    Peek(Goal, Limit),
}

#[derive(Debug)]
enum Command {
    Open(DocId, PathBuf),
    /// パスワードを渡して、もう一度開く。
    Unlock(DocId, String),
    Close(DocId),
    Ask(DocId, TabId, Ask, Option<ReferenceRequest>),
}

/// 描画スレッドへの頼みごと。
#[derive(Default)]
struct Inbox {
    commands: VecDeque<Command>,
    /// 描いてほしいページ。先頭ほど急ぐ。
    jobs: Vec<Job>,
    /// 検索のために文章を読むページ。描くものがないときに進める。
    reads: VecDeque<(DocId, TabId, usize)>,
    /// リンクを読むページ。番号に触れて待っているので、先の準備を描く合間に進める。
    links: VecDeque<(DocId, TabId, usize)>,
    /// 続けてリンクを読んだページの数。
    run: usize,
    /// 今どれかの区画で表に出ているPDF。
    shown: Option<Vec<DocId>>,
    /// 裏だけのPDFの展開済みキャッシュを閉じるか。
    sleep_hidden: bool,
}

/// 次にすること。
#[derive(Debug)]
enum Work {
    Command(Command),
    Draw(Job),
    Read(DocId, TabId, usize),
    Links(DocId, TabId, usize),
    SleepHidden(Vec<DocId>),
}

impl Inbox {
    fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.jobs.is_empty()
            && self.links.is_empty()
            && self.reads.is_empty()
            && !self.sleep_hidden
    }

    fn note_used(&mut self, doc: DocId) {
        if self
            .shown
            .as_ref()
            .is_some_and(|shown| !shown.contains(&doc))
        {
            self.sleep_hidden = true;
        }
    }

    /// 操作への返事、見える画像、検索の準備の順に取り出す。リンクは、画像と交互に読む。
    fn take(&mut self) -> Option<Work> {
        if let Some(command) = self.commands.pop_front() {
            match &command {
                Command::Open(doc, _) | Command::Unlock(doc, _) | Command::Ask(doc, ..) => {
                    self.note_used(*doc);
                }
                Command::Close(_) => {}
            }
            return Some(Work::Command(command));
        }
        if (self.jobs.is_empty() || self.run < LINKS_PER_JOB)
            && let Some((doc, tab, page)) = self.links.pop_front()
        {
            self.run += 1;
            self.note_used(doc);
            return Some(Work::Links(doc, tab, page));
        }
        self.run = 0;
        if !self.jobs.is_empty() {
            let job = self.jobs.remove(0);
            self.note_used(job.doc);
            return Some(Work::Draw(job));
        }
        if let Some((doc, tab, page)) = self.reads.pop_front() {
            self.note_used(doc);
            return Some(Work::Read(doc, tab, page));
        }
        if self.sleep_hidden {
            self.sleep_hidden = false;
            if let Some(shown) = self.shown.clone() {
                return Some(Work::SleepHidden(shown));
            }
        }
        None
    }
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

    pub fn unlock(&self, doc: DocId, password: String) {
        self.tell(|inbox| inbox.commands.push_back(Command::Unlock(doc, password)));
    }

    pub fn close(&self, doc: DocId) {
        self.tell(|inbox| inbox.commands.push_back(Command::Close(doc)));
    }

    /// 操作への返事を待たせないように、ページを描くより先に読む。
    pub fn ask(&self, doc: DocId, tab: TabId, ask: Ask) {
        self.tell(|inbox| inbox.commands.push_back(Command::Ask(doc, tab, ask, None)));
    }

    pub fn ask_reference(&self, doc: DocId, tab: TabId, ask: Ask, request: ReferenceRequest) {
        self.tell(|inbox| {
            inbox
                .commands
                .push_back(Command::Ask(doc, tab, ask, Some(request)))
        });
    }

    /// 一覧を丸ごと置き換える。通り過ぎたページの依頼は、これで消える。
    ///
    /// 描いている最中のページがもう一度入ることがあるが、無駄な描画が1回増えるだけなので許す。
    pub fn request(&self, wanted: Vec<Job>) {
        self.tell(|inbox| inbox.jobs = wanted);
    }

    /// 今どれかの区画で表に出ているPDFを知らせる。裏だけのPDFは、描画が落ち着いた後に休止する。
    pub fn set_shown(&self, docs: Vec<DocId>) {
        self.tell(|inbox| {
            inbox.shown = Some(docs);
            inbox.sleep_hidden = true;
        });
    }

    /// ページの文章を、この順に読む。そのタブが前に頼んだ分は取り消す。
    pub fn read(&self, doc: DocId, tab: TabId, pages: Vec<usize>) {
        self.tell(|inbox| {
            inbox.reads.retain(|read| read.1 != tab);
            let reads = pages.into_iter().map(|page| (doc, tab, page));
            inbox.reads.extend(reads);
        });
    }

    /// ページのリンクを、描く合間に読む。
    pub fn read_links(&self, doc: DocId, tab: TabId, pages: Vec<usize>) {
        let pages = pages.into_iter().map(|page| (doc, tab, page));
        self.tell(|inbox| inbox.links.extend(pages));
    }

    /// 閉じたタブの、まだ読み始めていない文章とリンクを取り消す。
    pub fn cancel_reads(&self, tab: TabId) {
        self.tell(|inbox| {
            inbox.reads.retain(|read| read.1 != tab);
            inbox.links.retain(|read| read.1 != tab);
            inbox.commands.retain(
                |command| !matches!(command, Command::Ask(_, id, Ask::Links(_), _) if *id == tab),
            );
        });
    }

    fn tell(&self, change: impl FnOnce(&mut Inbox)) {
        let (inbox, changed) = &*self.inbox;
        change(&mut inbox.lock().expect("描画スレッドが異常終了した"));
        changed.notify_one();
    }

    /// 描くこと以外で頼まれたもの。取り出したら空にする。
    #[cfg(test)]
    pub fn asked(&self) -> Vec<(TabId, Ask)> {
        let commands = std::mem::take(&mut self.inbox.0.lock().unwrap().commands);
        let ask = |command| match command {
            Command::Ask(_, tab, ask, _) => Some((tab, ask)),
            _ => None,
        };
        commands.into_iter().filter_map(ask).collect()
    }

    #[cfg(test)]
    pub fn requested(&self) -> Vec<Job> {
        self.inbox.0.lock().unwrap().jobs.clone()
    }

    #[cfg(test)]
    pub fn pending_link_reads(&self) -> Vec<(DocId, TabId, usize)> {
        let inbox = self.inbox.0.lock().unwrap();
        inbox
            .commands
            .iter()
            .filter_map(|command| match *command {
                Command::Ask(doc, tab, Ask::Links(page), _) => Some((doc, tab, page)),
                _ => None,
            })
            .chain(inbox.links.iter().copied())
            .collect()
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

/// 描画スレッドが持つ、開いているPDF。
struct Entry {
    path: PathBuf,
    /// 一度も開けていなければ`None`。
    document: Option<Document>,
    watch: Watch,
    /// 読み直すときのために、開いている間だけ持つ。ファイルには書かない。
    password: Option<String>,
}

impl Entry {
    /// 読み込む。`stable`は、ファイルの変化が止まってからの時間。初めて開くときは`None`。
    ///
    /// 失敗したら、前に開いたものをそのまま残す。
    fn load(&mut self, stable: Option<Duration>) -> Result<Vec<PageSize>, Trouble> {
        let stamp = watch::stamp(&self.path);
        // Windowsの`fs::read`は、ほかのアプリの書き込みと削除を許す共有モードで開き、すぐ閉じる。
        let data =
            fs::read(&self.path).map_err(|e| format!("{}を読めない: {e}", self.path.display()))?;
        if stable.is_some_and(|stable| !watch::is_complete(&data, stable)) {
            return Err("書きかけ".to_owned().into());
        }
        let document = Document::open(data, self.password.as_deref());
        if matches!(document, Err(Trouble::Locked)) {
            // パスワードを入れるまでは、何度読んでも同じ。
            self.watch.loaded(stamp);
        }
        let document = document?;
        let sizes = document.sizes().to_vec();
        self.document = Some(document);
        self.watch.loaded(stamp);
        Ok(sizes)
    }
}

/// 書き換えられたPDFを読み直し、読めたものだけを知らせる。
fn reload(entries: &mut HashMap<DocId, Entry>) -> Vec<Event> {
    let mut events = Vec::new();
    for (doc, entry) in entries {
        let stamp = watch::stamp(&entry.path);
        if let Some(stable) = entry.watch.poll(stamp, Instant::now())
            && let sizes = entry.load(Some(stable))
            && matches!(sizes, Ok(_) | Err(Trouble::Locked))
        {
            events.push(Event::Opened { doc: *doc, sizes });
        }
    }
    events
}

fn work(inbox: &Shared, send: impl Fn(Event) -> bool) {
    let (inbox, changed) = &**inbox;
    let mut entries: HashMap<DocId, Entry> = HashMap::new();
    let mut checked = Instant::now();
    let mut used = Instant::now();
    loop {
        if checked.elapsed() >= watch::INTERVAL {
            let reloaded = reload(&mut entries);
            if !reloaded.is_empty() {
                let mut inbox = inbox.lock().expect("画面側が異常終了した");
                if inbox.shown.is_some() {
                    inbox.sleep_hidden = true;
                }
            }
            for event in reloaded {
                if !send(event) {
                    return;
                }
            }
            checked = Instant::now();
        }
        let work = {
            let inbox = inbox.lock().expect("画面側が異常終了した");
            let (mut inbox, _) = changed
                .wait_timeout_while(inbox, watch::INTERVAL, |inbox| inbox.is_empty())
                .expect("画面側が異常終了した");
            inbox.take()
        };
        if work.is_some() {
            used = Instant::now();
        } else if used.elapsed() >= REST {
            let documents = entries.values().filter_map(|e| e.document.as_ref());
            documents.for_each(Document::rest);
        }
        let open = |doc| entries.get(&doc).and_then(|e| e.document.as_ref());
        let event = match work {
            Some(Work::Command(Command::Open(doc, path))) => {
                let mut entry = Entry {
                    path,
                    document: None,
                    watch: Watch::default(),
                    password: None,
                };
                let sizes = entry.load(None);
                entries.insert(doc, entry);
                Some(Event::Opened { doc, sizes })
            }
            Some(Work::Command(Command::Unlock(doc, password))) => {
                entries.get_mut(&doc).map(|entry| {
                    entry.password = Some(password);
                    let sizes = entry.load(None);
                    Event::Opened { doc, sizes }
                })
            }
            Some(Work::Command(Command::Close(doc))) => {
                entries.remove(&doc);
                None
            }
            Some(Work::Command(Command::Ask(doc, tab, ask, reference))) => {
                open(doc).and_then(|document| answer(document, doc, tab, ask, reference))
            }
            // 読み直してページが減ると、なくなったページの依頼が残っていることがある。
            Some(Work::Draw(job)) => open(job.doc)
                .filter(|document| job.page < document.sizes().len())
                .map(|document| Event::Rendered {
                    job,
                    strips: draw(document, job),
                }),
            Some(Work::Read(doc, tab, page)) => open(doc).map(|document| Event::Read {
                tab,
                page,
                text: document.text(page).plain().text,
            }),
            Some(Work::Links(doc, tab, page)) => open(doc).map(|document| Event::Links {
                tab,
                page,
                links: document.links_aside(page),
            }),
            Some(Work::SleepHidden(shown)) => {
                for (doc, entry) in &entries {
                    if !shown.contains(doc)
                        && let Some(document) = &entry.document
                    {
                        document.sleep();
                    }
                }
                None
            }
            None => None,
        };
        let Some(event) = event else {
            continue;
        };
        if !send(event) {
            return;
        }
    }
}

fn answer(
    document: &Document,
    doc: DocId,
    tab: TabId,
    ask: Ask,
    reference: Option<ReferenceRequest>,
) -> Option<Event> {
    match ask {
        Ask::Links(page) => {
            let links = document.links(page);
            Some(Event::Links { tab, page, links })
        }
        Ask::Text(page) => {
            let text = document.text(page);
            Some(Event::Text { tab, page, text })
        }
        Ask::Labels => {
            let labels = document.labels();
            Some(Event::Labels { tab, labels })
        }
        Ask::Spotlight(goal) => {
            let spotlight = match goal {
                Goal::To(to) => document.spotlight(to)?,
                Goal::From(page, area) => document.origin(page, area)?,
            };
            Some(Event::Found {
                tab,
                goal,
                spotlight,
                reference,
            })
        }
        Ask::Reach(to) => {
            let spotlight = document.spotlight(to).filter(|own| !own.band);
            let found = spotlight.map(|own| Found {
                area: own.area,
                title: own.title,
            });
            Some(Event::Reached { tab, to, found })
        }
        Ask::Peek(goal, limit) => {
            let page = goal.page();
            let size = *document.sizes().get(page)?;
            let shot = match goal {
                Goal::To(to) => {
                    let area = document.spotlight(to)?.area;
                    let column = document.column(page, area, LEAST.y);
                    shoot(area, column, size, limit)
                }
                Goal::From(_, own) => {
                    let area = around(own, size);
                    let column = document.column(page, area, area.height());
                    let shot = shoot(area, column, size, limit);
                    Shot {
                        mark: Some(own),
                        ..shot
                    }
                }
            };
            let height = page_height(size, shot.width);
            let raster = document.render(page, shot.width, height, shot.region);
            let size = [shot.region.x.len(), shot.region.y.len()];
            let image = peek_image(&raster, size)?;
            Some(Event::Peeked {
                tab,
                goal,
                image,
                shot,
            })
        }
        Ask::Outline => {
            let headings = document.outline();
            Some(Event::Outline { doc, headings })
        }
        Ask::Heading(index) => {
            let to = document.heading(index)?;
            let spotlight = document.spotlight(to)?;
            Some(Event::Found {
                tab,
                goal: Goal::To(to),
                spotlight,
                reference,
            })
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

fn peek_image(raster: &Raster, size: [usize; 2]) -> Option<ColorImage> {
    let expected = size[0].checked_mul(size[1]).and_then(|n| n.checked_mul(4));
    if raster.width == 0 || size[0] == 0 || size[1] == 0 || expected != Some(raster.rgba.len()) {
        return None;
    }
    Some(ColorImage::from_rgba_premultiplied(size, &raster.rgba))
}

fn cut(raster: &Raster) -> Vec<ColorImage> {
    if raster.width == 0 || raster.rgba.is_empty() {
        return Vec::new();
    }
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
    fn 空のラスタでも落ちない() {
        let empty = Raster {
            width: 0,
            rgba: Vec::new(),
        };
        assert!(cut(&empty).is_empty());
    }

    #[test]
    fn 小窓用の空ラスタや大きさ違いで落ちない() {
        let empty = Raster {
            width: 0,
            rgba: Vec::new(),
        };
        assert!(peek_image(&empty, [10, 10]).is_none());
        let short = Raster {
            width: 10,
            rgba: vec![0xFF; 8],
        };
        assert!(peek_image(&short, [10, 10]).is_none());
        let overflow = Raster {
            width: 1,
            rgba: vec![0xFF; 4],
        };
        assert!(peek_image(&overflow, [usize::MAX, 2]).is_none());
        let ok = Raster {
            width: 2,
            rgba: vec![0xFF; 2 * 3 * 4],
        };
        let image = peek_image(&ok, [2, 3]).unwrap();
        assert_eq!(image.resolution(), [2, 3]);
    }

    #[test]
    fn 検索の準備は描画の後に回し同じタブの分は入れ替える() {
        let renderer = Renderer::fake();
        let job = Job {
            doc: 1,
            tab: 2,
            page: 0,
            width: 100,
            region: None,
        };
        renderer.read(1, 2, vec![5, 6]);
        renderer.read(1, 3, vec![7]);
        renderer.read(1, 2, vec![8]);
        renderer.request(vec![job]);
        renderer.ask(1, 2, Ask::Text(4));
        let mut inbox = renderer.inbox.0.lock().unwrap();
        let mut take = || format!("{:?}", inbox.take());
        assert_eq!(take(), "Some(Command(Ask(1, 2, Text(4), None)))");
        assert!(take().starts_with("Some(Draw("));
        assert_eq!(take(), "Some(Read(1, 3, 7))");
        assert_eq!(take(), "Some(Read(1, 2, 8))");
        assert_eq!(take(), "None");
    }

    #[test]
    fn 番号のリンクは描画と交互に読む() {
        let renderer = Renderer::fake();
        let job = |page| Job {
            doc: 1,
            tab: 2,
            page,
            width: 100,
            region: None,
        };
        renderer.read(1, 2, vec![0]);
        renderer.read_links(1, 2, (0..6).collect());
        renderer.request(vec![job(0), job(1), job(2)]);
        let mut inbox = renderer.inbox.0.lock().unwrap();
        let order = std::iter::from_fn(|| inbox.take()).map(|work| match work {
            Work::Links(..) => 'L',
            Work::Draw(_) => 'D',
            Work::Read(..) => 'R',
            Work::Command(_) => 'C',
            Work::SleepHidden(_) => 'S',
        });
        assert_eq!(order.collect::<String>(), "LLLLDLLDDR");
    }

    #[test]
    fn 裏に回った文書の休止は描画と検索準備の後に行い必要ならまた休める() {
        let renderer = Renderer::fake();
        renderer.set_shown(vec![1]);
        renderer.request(vec![Job {
            doc: 1,
            tab: 10,
            page: 0,
            width: 800,
            region: None,
        }]);
        renderer.read(2, 20, vec![0]);
        let mut inbox = renderer.inbox.0.lock().unwrap();
        assert!(matches!(inbox.take(), Some(Work::Draw(_))));
        assert!(matches!(inbox.take(), Some(Work::Read(2, 20, 0))));
        assert!(matches!(inbox.take(), Some(Work::SleepHidden(ref docs)) if docs == &[1]));
        assert!(inbox.take().is_none());
        assert!(inbox.is_empty());

        // 裏の文書への問い合わせが走った後も、最後にまた休止する。
        drop(inbox);
        renderer.ask(2, 20, Ask::Labels);
        let mut inbox = renderer.inbox.0.lock().unwrap();
        assert!(matches!(
            inbox.take(),
            Some(Work::Command(Command::Ask(2, 20, Ask::Labels, None)))
        ));
        assert!(matches!(inbox.take(), Some(Work::SleepHidden(ref docs)) if docs == &[1]));
        assert!(inbox.take().is_none());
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
