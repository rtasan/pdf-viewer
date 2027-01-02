//! タブ1枚分の表示。PDFを1つ、縦に連続して出す。

use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    ops::{Range, RangeInclusive},
    sync::Arc,
    time::Duration,
};

use eframe::egui::{
    self, Color32, ColorImage, CursorIcon, Key, Modifiers, PointerButton, Pos2, Rect, ScrollArea,
    Sense, TextureHandle, TextureOptions, Vec2,
};

use crate::{
    autoscroll::{self, Autoscroll},
    history::{Fit, Spot},
    layout::{Anchor, Layout, Region, Span, aspect_ratio, page_height},
    menu,
    origins::{Label, Origin, Origins},
    overview::{self, Move, Overview, Pointer, Track},
    pager::{Pager, Scene},
    panes::TabId,
    pdfium::{PageSize, Trouble},
    peek::{Goal, Peek, Shot},
    renderer::{Ask, DocId, Job},
    search::{self, CURRENT_COLOR, FOUND_COLOR, Search},
    slides::{self, Rolled, Swipe},
    target::{Area, Destination, Found, Link, Spotlight, Target},
    text::PageText,
    tie::Way,
    trail::Trail,
    unlock::Unlock,
    web,
    wheel::{self, Motion},
    zoom::{self, Choice, Gauge},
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
/// GPUへの転送待ちがこの数に達したら、本文に見えているページの描画だけを頼む。
const MAX_UPLOADS: usize = 3;
/// 飛び先を光らせる秒数と、そのうち消えていく分。
const LIGHT_SECONDS: f64 = 1.2;
const LIGHT_FADE: f64 = 0.4;
/// 色が書かれていないリンクの枠。文書の中の参照と、URL。
const PLACE_COLOR: Color32 = Color32::from_rgb(0xE0, 0x20, 0x20);
const URL_COLOR: Color32 = Color32::from_rgb(0x20, 0x60, 0xE0);
/// 参照している本文をたどれる番号の枠の色。リンクによく使われる赤、緑、青、水色と区別する。
const ORIGIN_COLOR: Color32 = Color32::from_rgb(0x8A, 0x3C, 0xC8);
const LIGHT_COLOR: Color32 = Color32::from_rgb(0xFF, 0xC8, 0x00);
/// 飛んだ先を、区画の上からどれだけ下に出すか（区画の高さに対する割合）。
const JUMP_PART: f32 = 0.25;

/// 選んだ文字の上に重ねる色。
const SELECTION_COLOR: Color32 = Color32::from_rgb(0x1E, 0x90, 0xFF);
/// 続けて押したとみなす間隔（秒）と、動いてよい距離（ポイント）。
const PRESS_SECONDS: f64 = 0.4;
const PRESS_REACH: f32 = 6.0;
/// 選んでいる間、区画の端からこの距離に入ったら、その方向へ動かす。
const EDGE: f32 = 16.0;
/// 端に入った距離1ポイントあたりの、1秒に動く量と、その上限。
const EDGE_SPEED: f32 = 40.0;
const EDGE_MAX: f32 = 3000.0;
/// 文字を覚えておくページ数の目安。超えたら、見えている所からこれだけ離れたページを忘れる。
const MAX_TEXTS: usize = 64;
const KEPT_TEXTS: usize = 16;
/// 選んだ文字を検索の言葉にするときの、長さの上限。
const MAX_QUERY: usize = 100;
/// 1フレームで、検索の件数を数える時間。残りは次のフレームに回す。
const COUNT_TIME: Duration = Duration::from_millis(3);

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

/// `Ctrl`を押しながらクリックして、横の参照用区画に出すもの。
pub struct Aside {
    /// クリックしたリンクか番号の、ページと範囲。
    pub page: usize,
    pub area: Area,
    pub goals: Vec<Goal>,
    /// `goals`のうち、最初に出すもの。
    pub at: usize,
    /// 番号の文字。リンクなら空。
    pub name: String,
}

/// 光らせている飛び先。
struct Light {
    spotlight: Spotlight,
    /// 光り始めた時刻（秒）。ページの画像が出るまでは`None`。
    since: Option<f64>,
}

/// ページの中の点（ポイント）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    page: usize,
    x: f32,
    y: f32,
}

/// 選ぶ単位。続けて押すと、単語、行に変わる。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// 選んでいる範囲。倍率を変えても、文字を読み終える前でも使えるように、点で持つ。
#[derive(Clone, Copy, Debug)]
struct Selection {
    from: Point,
    to: Point,
    unit: Unit,
}

/// 最後に押した時刻と位置と、続けて押した回数。
struct Press {
    time: f64,
    pos: Pos2,
    count: usize,
}

/// 描く依頼と、急ぐ順（小さいほど先）。
pub type Wanted = Vec<(u8, Job)>;

/// 小窓の中身の番号は、出しているタブの番号にこの印を付けたもの。
const INSET: TabId = 1 << 63;

/// 描いた画像を渡す相手のタブ。小窓の分は、出しているタブに渡す。
pub fn owner(tab: TabId) -> TabId {
    tab & !INSET
}

/// 選んだ文字の写し方。
#[derive(Clone, Copy, Debug, PartialEq)]
enum CopyStyle {
    Plain,
    /// どのPDFの何ページかを付ける。
    Cited,
}

/// コピーする文章。
pub struct Copied {
    pub text: String,
    /// 場所を付けるなら、選んだページ。
    pub pages: Option<RangeInclusive<usize>>,
}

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
    /// ページの幅（ポイント）。`None`なら`fit`のとおりに合わせる。
    page_width: Option<f32>,
    /// 倍率を決めていないときの合わせ方。`None`なら、普通は幅、スライド表示では1枚の全体。
    fit: Option<Fit>,
    /// スライド表示か。1枚の全体を区画に入れ、1枚ずつ送る。
    slides: bool,
    /// スライド表示にするかを、本人が決めたもの。`None`なら、ページの形で決める。
    slides_choice: Option<bool>,
    /// 右クリックで、今選んだもの。
    pub slides_chosen: Option<bool>,
    /// 1枚ずつ送っているか。拡大してはみ出している間は、スライド表示でも普通に動かす。
    turning: bool,
    swipe: Swipe,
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
    error: Option<Trouble>,
    /// パスワードを入れる欄。
    unlock: Unlock,
    /// 入力されたパスワード。
    pub password: Option<String>,
    pub coverage: Coverage,
    /// 読み終えたページのリンク。頼んだだけのページは`None`。
    links: HashMap<usize, Option<Vec<Link>>>,
    /// 描画スレッドに、合間にリンクを読んでほしいページ。
    pub link_reads: Option<Vec<usize>>,
    /// 文字を読み終えたページにある、図や式の番号。
    numbers: HashMap<usize, Vec<Label>>,
    origins: Origins,
    /// 読み終えたページの文字。頼んだだけのページは`None`。
    texts: HashMap<usize, Option<PageText>>,
    selection: Option<Selection>,
    /// キーで動いている途中の、残りの動き。
    motion: Motion,
    /// 中ボタンで始めたスクロール。
    autoscroll: Option<Autoscroll>,
    /// ボタンを押したまま選んでいる途中か。
    selecting: bool,
    press: Option<Press>,
    /// 頼まれたコピー。まだ読んでいないページがあれば、読み終えるまで待つ。
    copying: Option<CopyStyle>,
    pub copied: Option<Copied>,
    search: Option<Search>,
    /// 最後に検索した言葉。次に欄を出したときに入れておく。
    last_query: String,
    pager: Pager,
    gauge: Gauge,
    /// 各ページに印刷された番号。先頭から数えた番号と同じなら空。
    pub labels: Vec<String>,
    /// 検索のために、描画スレッドに文章を読んでほしいページ。空なら、前に頼んだ分を取り消す。
    pub reads: Option<Vec<usize>>,
    /// 今読んでいる場所。
    reading: Option<Anchor>,
    /// 前のフレームで位置が変わらなかったか。動いている間はリンクを読まない。
    still: bool,
    /// 描画スレッドに読んでほしいもの。
    pub asks: Vec<Ask>,
    /// クリックされたURL。
    pub url: Option<String>,
    /// `Ctrl`を押しながらクリックされたリンク（ページと範囲）と、参照先。横の参照用区画に出す。
    pub aside: Option<Aside>,
    /// 参照用区画で順に見ている、1つの番号の参照。
    pub trail: Option<Trail>,
    /// 参照を送る操作で次に出したい場所。
    pub trail_jump: Option<Goal>,
    /// 最後に描いたときの、1ページ目の左上（物理ピクセル）。
    corner: Pos2,
    /// リンクに触れたら、参照先を小窓に出すか。
    pub peeks: bool,
    /// リンクを枠で囲むか。
    pub frames: bool,
    /// スクロールバーに乗せたら、ページの縮小版を出すか。
    pub overviews: bool,
    /// 縮小版の列の幅。左端のドラッグで変わる。
    pub overview_width: f32,
    overview: Overview,
    /// 縮小版の列に出ているページ。
    miniature: Range<usize>,
    peek: Option<Peek>,
    /// 小窓を出してから、まだ動かしていないか。その間は、出した画像だけで足りる。
    untouched: bool,
    /// 次のフレームで飛ぶ先と、横に出す参照かどうか。
    jump: Option<(Spotlight, bool)>,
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
            fit: None,
            slides: false,
            slides_choice: None,
            slides_chosen: None,
            turning: false,
            swipe: Swipe::default(),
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
            unlock: Unlock::default(),
            password: None,
            coverage: Coverage::default(),
            links: HashMap::new(),
            link_reads: None,
            numbers: HashMap::new(),
            origins: Origins::default(),
            texts: HashMap::new(),
            selection: None,
            motion: Motion::default(),
            autoscroll: None,
            selecting: false,
            press: None,
            copying: None,
            copied: None,
            search: None,
            last_query: String::new(),
            pager: Pager::default(),
            gauge: Gauge::default(),
            labels: Vec::new(),
            reads: None,
            reading: None,
            still: false,
            asks: Vec::new(),
            url: None,
            aside: None,
            trail: None,
            trail_jump: None,
            corner: Pos2::ZERO,
            peeks: false,
            frames: false,
            overviews: false,
            overview_width: overview::WIDTH,
            overview: Overview::default(),
            miniature: 0..0,
            peek: None,
            untouched: false,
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
            layout: self.layout.clone(),
            pages: self.pages.clone(),
            uploads: VecDeque::new(),
            finished: Vec::new(),
            offset: self.offset,
            pane: self.pane,
            page_width: self.page_width,
            fit: self.fit,
            slides: self.slides,
            slides_choice: self.slides_choice,
            slides_chosen: None,
            turning: self.turning,
            swipe: Swipe::default(),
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
            unlock: Unlock::default(),
            password: None,
            coverage: Coverage::default(),
            links: HashMap::new(),
            link_reads: None,
            numbers: HashMap::new(),
            origins: Origins::default(),
            texts: HashMap::new(),
            selection: None,
            motion: Motion::default(),
            autoscroll: None,
            selecting: false,
            press: None,
            copying: None,
            copied: None,
            search: None,
            last_query: String::new(),
            pager: Pager::default(),
            gauge: Gauge::default(),
            labels: self.labels.clone(),
            reads: None,
            reading: None,
            still: false,
            asks: Vec::new(),
            url: None,
            aside: None,
            trail: None,
            trail_jump: None,
            corner: Pos2::ZERO,
            peeks: false,
            frames: false,
            overviews: false,
            overview_width: overview::WIDTH,
            overview: Overview::default(),
            miniature: 0..0,
            peek: None,
            untouched: false,
            jump: None,
            light: None,
            back: self.back.clone(),
            forward: self.forward.clone(),
        }
    }

    /// 前に見ていた場所と倍率で始める。
    pub fn restore(&mut self, place: Spot) {
        self.page_width = place.width;
        self.fit = place.fit;
        self.restore = Some(place);
        self.place = Some(place);
    }

    /// 開いたか、読み直した。読み直しなら、位置と倍率はそのままにする。
    pub fn opened(&mut self, sizes: Result<Arc<[PageSize]>, Trouble>) {
        self.dismiss();
        self.trail = None;
        self.selection = None;
        match sizes {
            Ok(sizes) => {
                // 描き直すまで前の画像を出し続け、白くちらつかないようにする。
                let pictures = self.pages.iter_mut().flat_map(Page::pictures_mut);
                pictures.for_each(|picture| picture.stale = true);
                self.pages.resize(sizes.len(), Page::default());
                self.finished.clear();
                self.sizes = sizes;
                self.decide_slides();
                self.links.clear();
                self.origins.clear();
                self.numbers.clear();
                self.texts.clear();
                self.labels.truncate(self.sizes.len());
                self.asks.push(Ask::Labels);
                if let Some(mut search) = self.search.take() {
                    search.reload(self.sizes.len(), self.top());
                    self.reads = Some(search.order());
                    self.search = Some(search);
                }
                self.reloaded = true;
                self.error = None;
                self.unlock = Unlock::default();
            }
            Err(error) => {
                self.unlock.refused();
                self.error = Some(error);
            }
        }
    }

    /// 一時的に出している小窓や操作を消す。検索の欄、見ている場所、倍率は残す。
    fn dismiss(&mut self) {
        self.uploads.clear();
        self.finished.clear();
        self.peek = None;
        self.autoscroll = None;
        self.light = None;
        self.pager.hide();
        self.gauge = Gauge::default();
        self.overview = Overview::default();
        self.miniature = 0..0;
        self.motion.stop();
        self.swipe = Swipe::default();
        self.selecting = false;
        self.press = None;
        self.copying = None;
        self.coverage = Coverage::default();
    }

    /// スライド表示にするかを決める。`None`なら、ページの形で決める。
    pub fn choose_slides(&mut self, choice: Option<bool>) {
        self.slides_choice = choice;
        self.decide_slides();
    }

    #[cfg(test)]
    pub fn is_slides(&self) -> bool {
        self.slides
    }

    fn decide_slides(&mut self) {
        let deck = || slides::is_deck(&self.sizes);
        let slides = self.slides_choice.unwrap_or_else(deck);
        if std::mem::replace(&mut self.slides, slides) != slides && self.layout.width > 0 {
            self.page_width = None;
            self.fit = None;
            self.focus = self.pane / 2.0;
            // 幅が同じでも、余白が変わる。
            self.reloaded = true;
        }
    }

    pub fn rendered(&mut self, job: Job, strips: Vec<ColorImage>) {
        if job.tab != self.tab {
            if let Some(inset) = self.inset() {
                inset.rendered(job, strips);
            }
        } else if self.shown {
            self.uploads.push_back(Upload {
                job,
                waiting: strips.into(),
                done: Vec::new(),
            });
        }
    }

    pub fn take_finished(&mut self) -> Vec<(usize, Picture)> {
        let mut finished = std::mem::take(&mut self.finished);
        if let Some(inset) = self.inset() {
            finished.append(&mut inset.finished);
        }
        finished
    }

    /// 出ている小窓の中身。
    fn inset(&mut self) -> Option<&mut Self> {
        self.peek.as_mut()?.viewer_mut()
    }

    fn is_inset(&self) -> bool {
        self.tab & INSET != 0
    }

    /// 同じPDFを出しているどこかで描いた画像を、使えるなら使う。
    pub fn adopt(&mut self, index: usize, picture: &Picture) {
        if let Some(inset) = self.inset() {
            inset.adopt(index, picture);
        }
        let Some(page) = self.pages.get_mut(index).filter(|_| self.shown) else {
            return;
        };
        let size = self.sizes[index];
        if picture.width == preview_width(size) {
            page.preview = Some(picture.clone());
        }
        if picture.width == full_width(size, self.layout.width) {
            page.full = Some(picture.clone());
        }
    }

    /// GPUに送っている途中の画像。
    pub fn uploading(&self) -> impl Iterator<Item = Job> {
        let inset = self.peek.as_ref().and_then(Peek::viewer);
        let inset = inset.into_iter().flat_map(|own| &own.uploads);
        self.uploads.iter().chain(inset).map(|upload| upload.job)
    }

    /// 参照用区画として使い始める。幅に合わせ、元のタブの履歴は引き継がない。
    pub fn begin_reference(&mut self) {
        self.page_width = None;
        self.fit = None;
        self.back.clear();
        self.forward.clear();
    }

    pub fn linked(&mut self, page: usize, links: Vec<Link>) {
        self.links.insert(page, Some(links));
    }

    /// 番号の近くを指す飛び先の、範囲が分かった。
    pub fn reached(&mut self, to: Destination, found: Option<Found>) {
        self.origins.reached(to, found);
    }

    pub fn read(&mut self, page: usize, text: PageText) {
        self.numbers.insert(page, text.labels());
        self.texts.insert(page, Some(text));
    }

    /// 小窓に出す画像が描けた。
    pub fn peeked(&mut self, ctx: &egui::Context, goal: Goal, image: ColorImage, shot: Shot) {
        if self.peek.as_ref().is_none_or(|peek| peek.goal() != goal) {
            return;
        }
        let scale = ctx.pixels_per_point();
        let size = Vec2::new(image.width() as f32, image.height() as f32) / scale;
        let page = goal.page();
        let mut inset = self.duplicate(self.tab | INSET);
        inset.untouched = true;
        inset.slides = false;
        inset.layout = Layout::new(&self.sizes, self.layout.width);
        let height = page_height(self.sizes[page], shot.width) as f32;
        inset.restore(Spot {
            top: Anchor {
                page,
                part: shot.region.y.start as f32 / height,
                gap: 0.0,
            },
            left: shot.region.x.start as f32 / shot.width as f32,
            width: Some(shot.width as f32 / scale),
            fit: None,
        });
        inset.pages[page].detail = Some(Picture {
            width: shot.width,
            region: Some(shot.region),
            stale: false,
            strips: vec![ctx.load_texture("peek", image, TextureOptions::LINEAR)],
        });
        if let Some(peek) = &mut self.peek {
            peek.drawn(inset, size, shot.mark);
        }
    }

    /// 飛び先の範囲が分かった。次のフレームで飛ぶ。
    pub fn found(&mut self, spotlight: Spotlight) {
        self.jump = Some((spotlight, false));
    }

    pub fn found_reference(&mut self, spotlight: Spotlight) {
        self.jump = Some((spotlight, true));
    }

    pub fn cancel_reference_jump(&mut self) {
        if matches!(self.jump, Some((_, true))) {
            self.jump = None;
        }
    }

    pub fn end_reference(&mut self) {
        self.trail = None;
        self.trail_jump = None;
        self.cancel_reference_jump();
    }

    /// `Alt+←`と`Alt+→`、マウスの戻る・進むボタンで、飛ぶ前と後の場所を行き来する。
    fn travel(&mut self, ui: &egui::Ui) {
        // 文字の欄では、`Alt+←`は語の移動に使う。検索の欄では、見つけた所から戻れる方を選ぶ。
        let searching = self.search.as_ref().is_some_and(Search::is_typing);
        let typing = ui.ctx().text_edit_focused() && !searching;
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
            if let Some(search) = &mut self.search {
                search.left = false;
            }
        }
    }

    /// 飛び先が見える位置を決めて、元の場所を覚える。
    fn jump(&mut self, scale: f32) {
        let Some((spotlight, _)) = self.jump.take() else {
            return;
        };
        // 頼んだ後に読み直して、ページが減っていることがある。
        if spotlight.page >= self.sizes.len() {
            return;
        }
        let target = self.target(spotlight.page, spotlight.area, !spotlight.band, scale);
        if (target - self.offset).length() >= 1.0 {
            self.leave();
        }
        self.scroll_to = Some(target);
        self.light = Some(Light {
            spotlight,
            since: None,
        });
    }

    /// 今の場所を、戻れるように覚える。
    fn leave(&mut self) {
        if let Some(here) = self.place {
            self.back.push(here);
            self.forward.clear();
        }
    }

    /// `area`を見やすい高さに出す位置。`across`なら、横も見える所まで動かす。
    fn target(&self, page: usize, area: Area, across: bool, scale: f32) -> Vec2 {
        if self.turning {
            return self.center(page, scale);
        }
        let pane = self.pane * scale;
        let place = self.place_of(page, area, scale);
        // 大きい図は、下端が切れないように上へ寄せる。
        let spare = (pane.y * 0.95 - place.height()).max(0.0);
        let y = place.min.y - (pane.y * JUMP_PART).min(spare);

        // 横は、飛び先がはみ出すときだけ動かす。
        let mut x = self.offset.x * scale;
        if across && (place.min.x < x || place.max.x > x + pane.x) {
            x = place.min.x - ((pane.x - place.width()) / 2.0).max(0.0);
        }
        let content = Vec2::new(self.layout.width as f32, self.layout.total_height() as f32);
        let limit = (content - pane).max(Vec2::ZERO);
        Vec2::new(x, y).clamp(Vec2::ZERO, limit) / scale
    }

    /// ページの中の範囲が、文書全体のどこにあるか（物理ピクセル）。
    fn place_of(&self, page: usize, area: Area, scale: f32) -> Rect {
        let left = margin(self.layout.width, self.pane.x * scale);
        self.in_pages(page, area).translate(Vec2::new(left, 0.0))
    }

    /// ページの中の範囲を、1ページ目の左上からの位置（物理ピクセル）に直す。
    fn in_pages(&self, page: usize, area: Area) -> Rect {
        let unit = self.layout.width as f32 / self.sizes[page].width;
        let corner = Pos2::new(0.0, self.layout.page(page).start as f32);
        Rect::from_min_max(
            corner + Vec2::new(area.left, area.top) * unit,
            corner + Vec2::new(area.right, area.bottom) * unit,
        )
    }

    /// ページの中の範囲が、最後に描いた画面のどこにあるか。
    pub fn on_screen(&self, page: usize, area: Area, scale: f32) -> Option<Rect> {
        let inside = page < self.layout.len();
        inside.then(|| self.in_pages(page, area).translate(self.corner.to_vec2()) / scale)
    }

    /// リンクから右へ進む線の道の、最後に描いた画面での位置。
    pub fn way(&self, page: usize, link: Area, scale: f32) -> Option<Way> {
        let text = self.text(page)?;
        let track = text.track(link, true)?;
        let side = text.sides().map(|(_, right)| right);
        self.way_at(page, (track.y, track.lane, side), scale)
    }

    /// 参照先に左から着く線の道の、最後に描いた画面での位置。
    pub fn way_to(&self, to: Spotlight, scale: f32) -> Option<Way> {
        self.way_at(to.page, (to.gap, to.lane, to.margin), scale)
    }

    fn way_at(
        &self,
        page: usize,
        (y, lane, side): (f32, Option<(f32, f32)>, Option<f32>),
        scale: f32,
    ) -> Option<Way> {
        let on_screen = |x: f32, y: f32| {
            let spot = Area {
                left: x,
                top: y,
                right: x,
                bottom: y,
            };
            Some(self.on_screen(page, spot, scale)?.min)
        };
        Some(Way {
            y: on_screen(0.0, y)?.y,
            lane: lane.and_then(|(x, y)| on_screen(x, y)),
            side: side.and_then(|x| Some(on_screen(x, y)?.x)),
        })
    }

    /// 見えている範囲の上端の、ページと、その中の高さ（ポイント）。
    fn top(&self) -> (usize, f32) {
        self.place
            .map_or((0, 0.0), |place| self.place_in(place.top))
    }

    fn place_in(&self, anchor: Anchor) -> (usize, f32) {
        let size = self.sizes.get(anchor.page);
        size.map_or((0, 0.0), |size| (anchor.page, anchor.part * size.height))
    }

    /// 今読んでいるページと、その中の高さ（ポイント）。飛び先を出す高さより、少し下とみなす。
    pub fn reading(&self) -> (usize, f32) {
        self.reading.map_or((0, 0.0), |own| self.place_in(own))
    }

    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// 検索の欄を出す。文字を選んでいれば、その言葉を探す。
    pub fn open_search(&mut self) {
        let chosen = self.chosen();
        if let Some(search) = &mut self.search {
            search.focus(chosen);
            return;
        }
        let (typed, start) = chosen.unwrap_or_else(|| (self.last_query.clone(), self.top()));
        let search = Search::new(self.sizes.len(), start, typed);
        self.reads = Some(search.order());
        self.search = Some(search);
    }

    pub fn close_search(&mut self) {
        if let Some(search) = self.search.take() {
            search.typed().clone_into(&mut self.last_query);
            self.reads = Some(Vec::new());
        }
    }

    /// ページ番号の入力欄を出す。
    pub fn open_pager(&mut self) {
        self.pager.open();
    }

    /// 選んでいる短い言葉と、その場所。
    fn chosen(&self) -> Option<(String, (usize, f32))> {
        let [start, end] = self.selected()?;
        let text = self.text(start.0).filter(|_| start.0 == end.0)?;
        let chosen = text.copy(start.1..end.1).trim().to_owned();
        let short = !chosen.is_empty() && chosen.chars().count() <= MAX_QUERY;
        let top = text.areas(start.1..end.1).next()?.top;
        (short && !chosen.contains('\n')).then_some((chosen, (start.0, top)))
    }

    /// 検索のために読んだ、ページの文章。
    pub fn read_plain(&mut self, page: usize, text: String) {
        if let Some(search) = &mut self.search {
            search.read(page, text);
        }
    }

    /// 検索を進め、次の所が決まったら見える位置に出す。
    fn find(&mut self, ui: &egui::Ui, scale: f32) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        if search.count(COUNT_TIME) {
            ui.ctx().request_repaint();
        }
        let mut wanted = None;
        let found = search.settle(
            |page| self.texts.get(&page)?.as_ref(),
            |page| wanted = Some(page),
        );
        if let Some(page) = wanted {
            self.want_text(page);
        }
        if let Some((page, area)) = found {
            // 上は、検索の欄に隠れる分を除く。
            let hidden = search::HEIGHT + search::MARGIN * 2.0;
            let mut view = Rect::from_min_size(self.offset.to_pos2(), self.pane) * scale;
            view.min.y += hidden * scale;
            let target = self.target(page, area, true, scale);
            let far = (target - self.offset).length() >= 1.0;
            if far && !view.contains_rect(self.place_of(page, area, scale)) {
                // 何か所見て回っても、1回で元の場所に戻れるようにする。
                if !std::mem::replace(&mut search.left, true) {
                    self.leave();
                }
                self.scroll_to = Some(target);
            }
        }
        self.search = Some(search);
    }

    /// 検索の欄を出し、操作を受け取る。
    fn show_search(&mut self, ui: &mut egui::Ui, visible: &Range<usize>, focused: bool) {
        let top = self.top();
        let Some(search) = &mut self.search else {
            return;
        };
        let id = egui::Id::unique(("search", self.tab));
        let answer = search.show(ui, id, focused);
        if answer.typed {
            // 前に探した所から離れていたら、今見ている所から探し直す。
            let page = search.current_page().unwrap_or(search.start().0);
            let start = search.start();
            search.restart(if visible.contains(&page) { start } else { top });
        }
        if answer != search::Answer::default() {
            ui.ctx().request_repaint();
        }
        if answer.closed {
            self.close_search();
        }
    }

    /// 参照を送る欄を出す。検索の欄が出ていれば、その下にする。
    fn show_trail(&mut self, ui: &egui::Ui) {
        let Some(trail) = &self.trail else {
            return;
        };
        let lower = if self.search.is_some() {
            search::HEIGHT + search::MARGIN
        } else {
            0.0
        };
        let step = trail.show(ui, egui::Id::unique(("trail", self.tab)), lower);
        self.step_trail(ui.ctx(), step);
    }

    /// 参照用区画で、`step`だけ先の参照を見せる。
    pub fn step_trail(&mut self, ctx: &egui::Context, step: i32) {
        if let Some(goal) = self.trail.as_mut().and_then(|trail| trail.go(step)) {
            self.cancel_reference_jump();
            self.trail_jump = Some(goal);
            ctx.request_repaint();
        }
    }

    /// ページ番号を出す。番号を入れたら、そのページの上端を見せる。
    fn show_pager(&mut self, ui: &mut egui::Ui, pane: Rect, view: Span, scale: f32) {
        let pages = if self.turning {
            let page = self.nearest(self.offset.y, scale);
            page..page + 1
        } else {
            self.layout.main(view.start..view.end)
        };
        let id = egui::Id::unique(("pager", self.tab));
        let count = self.layout.len();
        // 小窓の中では、番号を見せるだけにする。
        let near = !self.is_inset() && self.pager.is_near(ui, pane, self.gauge.is_used());
        let links = if near {
            self.links_on(self.layout.visible(view.start..view.end), scale)
        } else {
            None
        };
        let scene = Scene {
            pages,
            count,
            labels: &self.labels,
            links: links.as_deref(),
            hold: self.overview.is_wide() || self.gauge.is_used(),
        };
        if let Some(page) = self.pager.show(ui, id, scene) {
            let top = self.layout.page(page).start as f32 / scale;
            self.go_to(if self.turning {
                self.center(page, scale)
            } else {
                Vec2::new(self.offset.x, top.min(self.limit(scale).y))
            });
        }
        if !self.is_inset() {
            self.show_gauge(ui, links.as_deref(), scale);
        }
    }

    /// 倍率を、ページ番号の左に出す。選ばれたら、そのとおりに変える。
    fn show_gauge(&mut self, ui: &egui::Ui, links: Option<&[Rect]>, scale: f32) {
        /// ページ番号との間。
        const GAP: f32 = 6.0;
        let paper = self.sizes[self.nearest(self.offset.y, scale)].width;
        let percent = |pixels: f32| zoom::percent(pixels / scale, paper);
        let state = zoom::State {
            percent: percent(self.layout.width as f32),
            fit: self.fitting(),
            limit: percent(MIN_WIDTH as f32)..=percent(MAX_WIDTH as f32),
        };
        let bottom = ui.max_rect().max.y - search::MARGIN - search::SCROLL_BAR;
        let corner = Pos2::new(self.pager.left() - GAP, bottom);
        let id = egui::Id::unique(("gauge", self.tab));
        let hold = self.pager.is_touched();
        let (chosen, area) = self.gauge.show(ui, id, corner, &state, links, hold);
        self.pager
            .set_beside(area.map_or(0.0, |area| area.width() + GAP));
        if let Some(choice) = chosen {
            self.choose_zoom(choice, scale);
            self.zoomed(ui);
        }
    }

    /// 今の合わせ方。倍率を決めていれば`None`。
    fn fitting(&self) -> Option<Fit> {
        let fit = self.fit.unwrap_or(self.usual_fit());
        self.page_width.is_none().then_some(fit)
    }

    /// `Ctrl+0`での合わせ方。
    fn usual_fit(&self) -> Fit {
        if self.slides { Fit::Page } else { Fit::Width }
    }

    /// 選ばれた倍率にする。区画の中央は動かさない。
    fn choose_zoom(&mut self, choice: Choice, scale: f32) {
        self.untouched = false;
        self.focus = self.pane / 2.0;
        let page = self.nearest(self.offset.y, scale);
        match choice {
            Choice::Step(step) => self.zoom_by(ZOOM_STEP.powi(step), scale),
            Choice::Percent(percent) => {
                self.page_width = Some(zoom::width(percent, self.sizes[page].width));
            }
            Choice::Fit(fit) => {
                self.page_width = None;
                self.fit = Some(fit).filter(|fit| *fit != self.usual_fit());
                if fit == Fit::Page && !self.slides {
                    // 見ていたページの全体が見えるように、上端をそろえる。
                    self.restore = Some(Spot {
                        top: Anchor {
                            page,
                            part: 0.0,
                            gap: 0.0,
                        },
                        left: 0.0,
                        width: None,
                        fit: self.fit,
                    });
                }
            }
        }
    }

    /// 今の倍率に`factor`を掛ける。
    fn zoom_by(&mut self, factor: f32, scale: f32) {
        let old = self.page_width.unwrap_or(self.layout.width as f32 / scale);
        let limit = MIN_WIDTH as f32 / scale..=MAX_WIDTH as f32 / scale;
        self.page_width = Some((old * factor).clamp(*limit.start(), *limit.end()));
    }

    /// 倍率を変えたので、しばらく出す。並びを崩さないように、ページ番号も出す。
    fn zoomed(&mut self, ui: &egui::Ui) {
        let now = ui.input(|input| input.time);
        self.gauge.moved(now);
        self.pager.moved(now);
        ui.ctx().request_repaint();
    }

    /// 離れた位置へ移る。今の場所には、`Alt+←`で戻れる。
    fn go_to(&mut self, to: Vec2) {
        if (to - self.offset).length() >= 1.0 {
            self.leave();
        }
        self.scroll_to = Some(to);
    }

    /// ポインターの下のページと、その中の位置。`origin`は、1ページ目の左上（物理ピクセル）。
    fn point_at(&self, pointer: Pos2, origin: Pos2, scale: f32) -> Option<Point> {
        let at = pointer * scale - origin.to_vec2();
        let row = (at.y.max(0.0) as usize).min(self.layout.total_height().saturating_sub(1));
        let page = self.layout.visible(row..row + 1).next()?;
        let unit = self.layout.width as f32 / self.sizes[page].width;
        let top = self.layout.page(page).start as f32;
        Some(Point {
            page,
            x: at.x / unit,
            y: (at.y - top) / unit,
        })
    }

    /// 点の下のリンク。
    fn link_at(&mut self, at: Point) -> Option<&Link> {
        if self.still {
            self.want_links(at.page);
        }
        let mut links = self.usable_links(at.page);
        links.find(|link| link.area.contains(at.x, at.y))
    }

    /// ページのリンクを、まだなら頼む。
    fn want_links(&mut self, page: usize) {
        if let Entry::Vacant(links) = self.links.entry(page) {
            links.insert(None);
            self.asks.push(Ask::Links(page));
        }
    }

    /// `pages`にある押せるリンクの、画面での範囲。まだ読めていないページがあれば`None`。
    fn links_on(&mut self, pages: Range<usize>, scale: f32) -> Option<Vec<Rect>> {
        if self.still {
            pages.clone().for_each(|page| self.want_links(page));
        }
        let known = |page| matches!(self.links.get(&page), Some(Some(_)));
        if !pages.clone().all(known) {
            return None;
        }
        let own = &*self;
        let on_page = |page| {
            let links = own.usable_links(page);
            links.filter_map(move |link| own.on_screen(page, link.area, scale))
        };
        Some(pages.flat_map(on_page).collect())
    }

    /// ページのリンクのうち、押せるもの。
    fn usable_links(&self, page: usize) -> impl Iterator<Item = &Link> {
        let usable = |link: &&Link| match &link.target {
            Target::Place(_) => true,
            Target::Url(url) => web::is_safe(url),
        };
        let links = self.links.get(&page).into_iter().flatten().flatten();
        links.filter(usable)
    }

    /// 番号に触れていれば、番号と、それを参照している所を返す。
    fn origins_at(&mut self, at: Point) -> Option<(Label, Vec<Goal>)> {
        // 動いている間と、小窓を出さない設定では、全ページのリンクを読まない。
        if !self.peeks || !self.still {
            return None;
        }
        let labels = self.numbers.get(&at.page)?.iter();
        let label = *labels.clone().find(|own| own.area.contains(at.x, at.y))?;
        if !self.read_all_links() {
            return None;
        }
        let origins = self.origins_of(at.page, label)?;
        let goals = origins.iter().map(|(page, area)| Goal::From(*page, *area));
        let goals: Vec<_> = goals.collect();
        (!goals.is_empty()).then_some((label, goals))
    }

    /// 全ページのリンクを、まだなら頼む。読み終えていれば`true`を返す。
    fn read_all_links(&mut self) -> bool {
        let pages = 0..self.sizes.len();
        let unread = pages.clone().filter(|page| !self.links.contains_key(page));
        let unread: Vec<_> = unread.collect();
        if !unread.is_empty() {
            self.links.extend(unread.iter().map(|page| (*page, None)));
            self.link_reads = Some(unread);
        }
        let read = |page| self.links.get(&page).is_some_and(Option::is_some);
        pages.clone().all(read)
    }

    /// 番号を参照している所。`read_all_links`の後に使う。まだ分からなければ`None`。
    fn origins_of(&mut self, page: usize, label: Label) -> Option<&[Origin]> {
        let on = |page| {
            let links = self.links.get(&page).into_iter().flatten().flatten();
            links.map(move |own| (page, own))
        };
        let links = (0..self.sizes.len()).flat_map(on);
        let ask = |to| self.asks.push(Ask::Reach(to));
        let (labels, height) = (self.numbers.get(&page)?, self.sizes[page].height);
        self.origins.of(page, label, labels, height, links, ask)
    }

    /// 枠を付けるために、`pages`の中の番号が参照されているかを調べる。
    fn mark_numbers(&mut self, pages: Range<usize>) {
        pages.clone().for_each(|page| self.want_text(page));
        // 開くときやスクロールしている間は、描く方を先にする。
        let drawn = self.coverage.preview == 0 && self.coverage.blank == 0;
        if !self.still || !drawn || !self.read_all_links() {
            return;
        }
        for page in pages {
            for label in self.numbers.get(&page).cloned().unwrap_or_default() {
                self.origins_of(page, label);
            }
        }
    }

    /// ページの文字を、まだなら頼む。
    fn want_text(&mut self, page: usize) {
        if self.texts.contains_key(&page) {
            return;
        }
        self.texts.insert(page, None);
        self.asks.push(Ask::Text(page));
    }

    fn text(&self, page: usize) -> Option<&PageText> {
        self.texts.get(&page)?.as_ref()
    }

    /// 選んでいる文字の、始まりと終わり（ページと、その中の番号）。何も選んでいなければ`None`。
    fn selected(&self) -> Option<[(usize, usize); 2]> {
        let selection = self.selection?;
        let ends = |at: Point| {
            let text = self.text(at.page)?;
            let range = match selection.unit {
                Unit::Char => {
                    let caret = text.caret(at.x, at.y);
                    caret..caret
                }
                Unit::Word => text.word(at.x, at.y),
                Unit::Line => text.line(at.x, at.y),
            };
            Some([(at.page, range.start), (at.page, range.end)])
        };
        let (a, b) = (ends(selection.from)?, ends(selection.to)?);
        let (start, end) = (a[0].min(b[0]), a[1].max(b[1]));
        (start < end).then_some([start, end])
    }

    /// 選んでいる範囲のうち、このページの分。
    fn selected_in(&self, page: usize, [start, end]: [(usize, usize); 2]) -> Option<Range<usize>> {
        let from = if page == start.0 { start.1 } else { 0 };
        let to = if page == end.0 { end.1 } else { usize::MAX };
        (start.0..=end.0).contains(&page).then_some(from..to)
    }

    /// ドラッグとダブルクリックで文字を選ぶ。選んでいる途中なら`true`を返す。
    fn select(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        origin: Pos2,
        scale: f32,
    ) -> bool {
        let (now, pointer, pressed, down, dragging) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                input.time,
                pointer.interact_pos(),
                pointer.primary_pressed(),
                pointer.primary_down(),
                pointer.is_decidedly_dragging(),
            )
        });
        let Some(pointer) = pointer else {
            return false;
        };
        if pressed && response.is_pointer_button_down_on() {
            let near = |press: &&Press| {
                now - press.time < PRESS_SECONDS && press.pos.distance(pointer) < PRESS_REACH
            };
            let count = self
                .press
                .as_ref()
                .filter(near)
                .map_or(0, |press| press.count)
                + 1;
            self.press = Some(Press {
                time: now,
                pos: pointer,
                count,
            });
            let unit = [Unit::Char, Unit::Word, Unit::Line][(count - 1) % 3];
            let at = self.point_at(pointer, origin, scale);
            self.selection = at.map(|at| Selection {
                from: at,
                to: at,
                unit,
            });
            self.selecting = self.selection.is_some();
            self.copying = None;
        }
        self.selecting &= down;
        if !self.selecting || !dragging {
            return false;
        }
        let at = self.point_at(pointer, origin, scale);
        if let (Some(selection), Some(at)) = (&mut self.selection, at) {
            selection.to = at;
        }
        self.scroll_at_edge(ui, pointer, scale);
        true
    }

    /// 選んでいる間、ポインターが区画の端にあれば、その先が見えるように動かす。
    fn scroll_at_edge(&mut self, ui: &egui::Ui, pointer: Pos2, scale: f32) {
        // 全体が見えているので、端の文字を選ぶだけで動いてしまわないようにする。
        if self.turning {
            return;
        }
        let pane = ui.clip_rect().shrink(EDGE);
        let speed = (pointer - pane.clamp(pointer)) * EDGE_SPEED;
        let speed = speed.clamp(Vec2::splat(-EDGE_MAX), Vec2::splat(EDGE_MAX));
        let limit = self.limit(scale);
        let time = ui.input(|input| input.stable_dt).min(0.05);
        let target = (self.offset + speed * time).clamp(Vec2::ZERO, limit);
        if target != self.offset {
            self.scroll_to = Some(target);
            ui.ctx().request_repaint();
        }
    }

    /// 右クリックで、スライド表示を切り替える。文字を選んでいれば、コピーの仕方も選べる。
    fn show_menu(&mut self, response: &egui::Response) {
        response.context_menu(|ui| {
            if self.selected().is_some() {
                if menu::item(ui, "コピー", "Ctrl+C") {
                    self.copying = Some(CopyStyle::Plain);
                }
                if menu::item(ui, "場所を付けてコピー", "Ctrl+Shift+C") {
                    self.copying = Some(CopyStyle::Cited);
                }
                ui.separator();
            }
            let text = if self.slides {
                "スライド表示をやめる"
            } else {
                "スライド表示にする"
            };
            if menu::item(ui, text, "") {
                self.slides_chosen = Some(!self.slides);
            }
            if menu::item(ui, "ページ番号で移る", "Ctrl+G") {
                self.pager.open();
            }
            ui.separator();
            if let Some(fit) = zoom::fit_items(ui, self.fitting()) {
                self.choose_zoom(Choice::Fit(fit), ui.pixels_per_point());
                self.zoomed(ui);
            }
        });
    }

    /// `Ctrl+C`で、選んだ文字をコピーする。`Shift`も押すと、場所を付ける。
    fn copy(&mut self, ui: &egui::Ui, focused: bool) {
        if let Some(Selection { from, to, .. }) = self.selection {
            for page in from.page.min(to.page)..=from.page.max(to.page) {
                self.want_text(page);
            }
        }
        // 文字の欄で選んだものがあれば、そちらのコピーに任せる。
        if focused && !ui.ctx().text_edit_focused() {
            let cited = Modifiers::COMMAND | Modifiers::SHIFT;
            if ui.input_mut(|input| input.consume_key(cited, Key::C)) {
                self.copying = Some(CopyStyle::Cited);
            } else if ui.input(|input| input.events.contains(&egui::Event::Copy)) {
                self.copying = Some(CopyStyle::Plain);
            }
        }
        let Some(style) = self.copying else {
            return;
        };
        let Some([start, end]) = self.selected() else {
            // 端のページを読み終えていて何も選んでいないなら、待っても変わらない。
            let ends = self.selection.map(|own| [own.from.page, own.to.page]);
            if !ends.is_some_and(|ends| ends.iter().any(|page| self.text(*page).is_none())) {
                self.copying = None;
            }
            return;
        };
        let part = |page| {
            let range = self.selected_in(page, [start, end])?;
            Some(self.text(page)?.copy(range))
        };
        let parts: Option<Vec<_>> = (start.0..=end.0).map(part).collect();
        if let Some(mut parts) = parts {
            parts.retain(|part| !part.is_empty());
            let text = parts.join("\n");
            let pages = (style == CopyStyle::Cited).then_some(start.0..=end.0);
            self.copied = (!text.is_empty()).then_some(Copied { text, pages });
            self.copying = None;
        }
    }

    /// リンクと文字の上でカーソルを変え、リンクがクリックされたら行き先を頼む。
    fn follow(&mut self, ui: &egui::Ui, origin: Pos2, scale: f32) {
        let touched = self.touch(ui, origin, scale);
        let touched = touched.filter(|_| self.peeks && self.still);
        let mut old = self.peek.take().filter(|_| self.peeks && self.still);
        if let Some(peek) = &mut old {
            let same = matches!(&touched, Some((page, area, _)) if (*page, *area) == (peek.page, peek.area));
            if peek.stays(ui.ctx(), same, touched.is_some() && !same) {
                self.peek = old;
                return;
            }
        }
        let now = ui.input(|input| input.time);
        self.peek = touched.map(|(page, area, goals)| Peek::new(page, area, goals, now));
    }

    /// 触れているリンクか番号の、ページと範囲と、小窓に出すものを返す。押した瞬間は返さない。
    fn touch(
        &mut self,
        ui: &egui::Ui,
        origin: Pos2,
        scale: f32,
    ) -> Option<(usize, Area, Vec<Goal>)> {
        let id = egui::Id::unique(("page", self.tab));
        let response = ui.interact(ui.clip_rect(), id, Sense::click_and_drag());
        if self.autoscroll.is_some() {
            return None;
        }
        self.show_menu(&response);
        if self.select(ui, &response, origin, scale) {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
            return None;
        }
        let pointer = response.hover_pos().or(response.interact_pointer_pos());
        let at = pointer.and_then(|pointer| self.point_at(pointer, origin, scale))?;
        if self.still {
            self.want_text(at.page);
        }
        let Some(link) = self.link_at(at) else {
            if self
                .text(at.page)
                .is_some_and(|text| text.covers(at.x, at.y))
            {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
            let (label, goals) = self.origins_at(at)?;
            let (page, area) = (at.page, label.area);
            if ui.input(|input| input.modifiers.command) {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                if response.clicked() {
                    // 小窓で送っていたら、見ていた参照を出す。
                    let peek = self.peek.as_ref();
                    let at = peek.and_then(|peek| peek.at(page, area)).unwrap_or(0);
                    let name = self.text(page)?.copy(label.glyphs.0..label.glyphs.1);
                    self.aside = Some(Aside {
                        page,
                        area,
                        goals,
                        at,
                        name,
                    });
                    return None;
                }
            }
            return Some((page, area, goals));
        };
        let (area, target) = (link.area, link.target.clone());
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        let clicked = response.clicked();
        let aside = ui.input(|input| input.modifiers.command);
        match target {
            Target::Place(to) if clicked && aside => {
                self.aside = Some(Aside {
                    page: at.page,
                    area,
                    goals: vec![Goal::To(to)],
                    at: 0,
                    name: String::new(),
                });
            }
            Target::Place(to) if clicked => self.asks.push(Ask::Spotlight(Goal::To(to))),
            Target::Url(url) if clicked => self.url = Some(url),
            Target::Url(url) => {
                response.on_hover_text_at_pointer(url);
            }
            Target::Place(to) => return Some((at.page, area, vec![Goal::To(to)])),
        }
        None
    }

    /// 小窓の中を、つかんで動かす。`offset`は、このフレームで出している位置。
    fn pan(&mut self, ui: &egui::Ui, offset: Pos2, scale: f32) {
        let id = egui::Id::unique(("page", self.tab));
        let response = ui.interact(ui.clip_rect(), id, Sense::drag());
        if response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let target = offset.to_vec2() - response.drag_delta();
            let target = target.clamp(Vec2::ZERO, self.limit(scale));
            if target != offset.to_vec2() {
                self.untouched = false;
                self.scroll_to = Some(target);
                ui.ctx().request_repaint();
            }
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
    }

    /// 触れているリンクの参照先を、小窓に出す。小窓のために描いてほしいページを返す。
    fn show_peek(&mut self, ui: &egui::Ui, budget: &mut usize) -> Wanted {
        let scale = ui.pixels_per_point();
        let Some(peek) = &mut self.peek else {
            return Wanted::new();
        };
        let unit = self.layout.width as f32 / self.sizes[peek.page].width;
        if let Some(limit) = peek.wants(ui.ctx(), unit / scale) {
            self.asks.push(Ask::Peek(peek.goal(), limit));
        }
        let (page, area) = (peek.page, peek.area);
        let link = self.on_screen(page, area, scale);
        match (&mut self.peek, link) {
            (Some(peek), Some(link)) => {
                peek.show(ui, link, LIGHT_COLOR.gamma_multiply(0.3), budget)
            }
            _ => Wanted::new(),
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

    /// 裏に回ったら、戻ったときにすぐ出す低解像度版だけを残して画像を捨てる。
    /// 低解像度版がまだない表示中のページだけは、白紙を防ぐために鮮明版を残す。
    pub fn hide(&mut self, scale: f32) {
        if !std::mem::replace(&mut self.shown, false) {
            return;
        }
        self.dismiss();
        self.unlock.hide();
        self.scroll_to = Some(self.offset);
        let top = (self.offset.y * scale) as usize;
        let visible = self
            .layout
            .visible(top..top + (self.pane.y * scale) as usize);
        for (index, page) in self.pages.iter_mut().enumerate() {
            page.detail = None;
            if !visible.contains(&index) {
                page.preview = None;
            }
            if !visible.contains(&index) || page.preview.is_some() {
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
            self.untouched = false;
            self.zoom_by(factor, scale);
            self.focus = focus;
            self.zoomed(ui);
        }
        if fit {
            self.zoomed(ui);
            self.page_width = None;
            self.fit = None;
            self.focus = self.pane / 2.0;
        }
    }

    /// 倍率を決めていないときの、ページの幅（ポイント）。
    fn fit(&self, pane: Vec2) -> f32 {
        if self.fit.unwrap_or(self.usual_fit()) == Fit::Width {
            return pane.x;
        }
        let shapes = self.sizes.iter().map(|size| size.width / size.height);
        shapes.fold(pane.x, |width, shape| width.min(pane.y * shape))
    }

    /// スライド表示で、`page`を区画の中央に出す位置。
    fn center(&self, page: usize, scale: f32) -> Vec2 {
        let own = self.layout.page(page);
        let y = (own.start + own.end) as f32 / 2.0 - self.pane.y * scale / 2.0;
        Vec2::new(0.0, (y.round() / scale).clamp(0.0, self.limit(scale).y))
    }

    /// 縦の位置が`y`（ポイント）のときに、中央に一番近いページ。
    fn nearest(&self, y: f32, scale: f32) -> usize {
        self.layout.nearest((y + self.pane.y / 2.0) * scale)
    }

    /// `turns`枚先のスライドへ動かす。動いている途中なら、行き先から数える。
    fn turn(&mut self, turns: i32, now: f64, scale: f32) {
        let aim = self.offset + self.motion.left();
        let page = self.nearest(aim.y, scale) as i32 + turns;
        let page = page.clamp(0, self.layout.len() as i32 - 1);
        let more = self.center(page as usize, scale) - aim;
        if more.length() >= 1.0 {
            self.motion.add(now, more);
        }
    }

    /// 幅が変わったら並べ直し、`focus`の下に同じ場所が来るようにする。
    fn relayout(&mut self, pane: Vec2, scale: f32, now: f64) {
        let width = self.page_width.unwrap_or_else(|| self.fit(pane)) * scale;
        // 0.1未満の誤差で1ピクセル狭くならないようにする。
        let width = ((width + 0.1).floor() as usize).clamp(MIN_WIDTH, MAX_WIDTH);
        let old_pane = std::mem::replace(&mut self.pane, pane);
        let focus = std::mem::take(&mut self.focus) * scale;
        let reloaded = std::mem::take(&mut self.reloaded);
        let place = self.restore.take();
        let taller = self.slides && pane.y != old_pane.y;
        let resized = width != self.layout.width || reloaded || taller;
        if !resized && place.is_none() {
            return;
        }
        let mut layout = Layout::new(&self.sizes, width);
        if self.slides {
            layout = layout.centered((pane.y * scale) as usize);
        }
        // 端数の分は、はみ出しても入っているとみなす。
        let fits = |size: usize, pane: f32| size as f32 <= pane * scale + 1.0;
        self.turning = self.slides && fits(width, pane.x) && fits(layout.tallest(), pane.y);
        let old = std::mem::replace(&mut self.layout, layout);
        if self.turning {
            let page = if let Some(Spot { top, .. }) = place {
                top.page + usize::from(top.part > 0.5)
            } else {
                let offset = self.scroll_to.unwrap_or(self.offset) * scale;
                old.nearest(offset.y + old_pane.y * scale / 2.0)
            };
            let page = page.min(self.layout.len() - 1);
            self.scroll_to = Some(self.center(page, scale));
            if resized {
                self.resized_at = now;
            }
            return;
        }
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

    /// 中ボタンのスクロールを始めるか、続けるか、終える。このフレームで動く量を返す。
    fn autoscroll(&mut self, ui: &egui::Ui, scale: f32) -> Vec2 {
        let (pressed, middle, lost) = ui.input(|input| {
            let lost = |event: &egui::Event| matches!(event, egui::Event::WindowFocused(false));
            (
                input.pointer.any_pressed(),
                input.pointer.button_pressed(PointerButton::Middle),
                input.events.iter().any(lost),
            )
        });
        let limit = self.limit(scale);
        let movable = limit.max_elem() >= 1.0 && !self.turning && !self.is_inset();
        let pointer = ui.input(|input| autoscroll::Pointer {
            at: input.pointer.latest_pos(),
            held: input.pointer.middle_down(),
        });
        if self.autoscroll.is_some() {
            let rolled = wheel::take(ui.ctx()) != Rolled::default();
            if pressed || rolled || lost || !movable {
                self.autoscroll = None;
            }
        } else if middle && movable && self.scroll_to.is_none() {
            let page = ui.ctx().read_response(egui::Id::unique(("page", self.tab)));
            if page.is_some_and(|page| page.is_pointer_button_down_on()) {
                self.autoscroll = pointer.at.map(Autoscroll::new);
                self.motion.stop();
                // 前に回した分で、すぐに終わらないようにする。
                wheel::take(ui.ctx());
            }
        }
        let Some(own) = &mut self.autoscroll else {
            return Vec2::ZERO;
        };
        self.peek = None;
        let Some(speed) = own.step(pointer) else {
            self.autoscroll = None;
            return Vec2::ZERO;
        };
        let time = ui.input(|input| input.stable_dt).min(0.05);
        let to = (self.offset + speed * time).clamp(Vec2::ZERO, limit);
        if to != self.offset {
            ui.ctx().request_repaint();
        }
        to - self.offset
    }

    /// 中ボタンのスクロールの目印を出す。
    fn show_autoscroll(&self, ui: &egui::Ui, scale: f32) {
        if let Some(own) = &self.autoscroll {
            own.show(ui.painter(), self.limit(scale).x >= 1.0);
            ui.ctx().set_cursor_icon(CursorIcon::AllScroll);
        }
    }

    /// 中ボタンのスクロールを終える。
    pub fn stop_autoscroll(&mut self) {
        self.autoscroll = None;
    }

    /// eguiがフレームの入力をまとめる前に、移動と中ボタンの解放を順に扱う。
    pub fn autoscroll_drag_ended(&mut self, event: &egui::Event) -> bool {
        let (pos, held) = match *event {
            egui::Event::PointerMoved(pos) => (pos, true),
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Middle,
                pressed: false,
                ..
            } => (pos, false),
            _ => return false,
        };
        let pointer = autoscroll::Pointer {
            at: Some(pos),
            held,
        };
        if self
            .autoscroll
            .as_mut()
            .is_some_and(|own| own.drag_ended(pointer))
        {
            self.stop_autoscroll();
            return true;
        }
        false
    }

    pub fn is_autoscrolling(&self) -> bool {
        self.autoscroll.is_some()
    }

    #[cfg(test)]
    pub fn is_selecting(&self) -> bool {
        self.selecting
    }

    #[cfg(test)]
    pub fn has_selection(&self) -> bool {
        self.selected().is_some()
    }

    #[cfg(test)]
    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(Search::typed)
    }

    /// テスト用: 低解像度版と高解像度版（全体・部分）を持っているページ番号の一覧。
    #[cfg(test)]
    pub fn kept_pictures(&self) -> (Vec<usize>, Vec<usize>) {
        let previews = self
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.preview.as_ref().map(|_| i))
            .collect();
        let sharp = self
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.full.as_ref().or(p.detail.as_ref()).map(|_| i))
            .collect();
        (previews, sharp)
    }

    /// ホイールの動きを、描く前に反映した位置を返す。
    ///
    /// `ScrollArea`に任せると、中身を描いた後に反映するので、見えるのが1フレーム遅れる。
    fn roll(&mut self, ui: &egui::Ui, now: f64, scale: f32) -> Option<Vec2> {
        let mut delta = self.autoscroll(ui, scale);
        // 位置を指定し直している間は、次のフレームに任せる。
        if self.scroll_to.is_some() {
            return None;
        }
        let touched = ui.rect_contains_pointer(ui.max_rect());
        if touched && self.turn_peek(ui, now, scale) {
            // 本文は動かさない。
        } else if self.turning {
            let mut turns = 0;
            if touched {
                ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
                turns = self.swipe.step(now, wheel::take(ui.ctx()));
            }
            // スクロールバーで途中まで動かしたときも、離したら一番近い1枚にそろえる。
            let held = ui.input(|input| input.pointer.any_down());
            if turns != 0 || !held && !self.motion.is_moving() {
                self.turn(turns, now, scale);
            }
        } else if touched {
            delta -= ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta));
        }
        if delta != Vec2::ZERO {
            self.untouched = false;
            self.motion.stop();
        }
        delta += self.motion.step(now);
        if self.motion.is_moving() {
            ui.ctx().request_repaint();
        }
        let moves = delta != Vec2::ZERO;
        moves.then(|| (self.offset + delta).clamp(Vec2::ZERO, self.limit(scale)))
    }

    /// 番号に触れて小窓が出ている間は、ホイールで次か前の参照に送る。送れるなら`true`を返す。
    fn turn_peek(&mut self, ui: &egui::Ui, now: f64, scale: f32) -> bool {
        let Some(peek) = self.peek.as_ref().filter(|peek| peek.turns()) else {
            return false;
        };
        let label = self.on_screen(peek.page, peek.area, scale);
        let pointer = ui.input(|input| input.pointer.latest_pos());
        if !label
            .zip(pointer)
            .is_some_and(|(label, at)| label.contains(at))
        {
            return false;
        }
        ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
        let turns = self.swipe.step(now, wheel::take(ui.ctx()));
        if let Some(peek) = &mut self.peek
            && turns != 0
        {
            peek.turn(turns);
        }
        true
    }

    /// 今の区画での、縮小版の列の形。出さないなら`None`。
    fn track(&self, pane: Rect, scale: f32) -> Option<Track> {
        let content = Vec2::new(self.layout.width as f32, self.layout.total_height() as f32);
        let on = self.overviews && !self.is_inset();
        on.then(|| Track::new(pane, content / scale, self.overview_width))?
    }

    /// スクロールバーと縮小版の列での操作を、描く前に反映する。
    fn steer(&mut self, ui: &egui::Ui, now: f64, scale: f32) {
        let Some(track) = self.track(ui.max_rect(), scale) else {
            self.overview = Overview::default();
            return;
        };
        let id = egui::Id::unique(("overview", self.tab));
        let response = ui.ctx().read_response(id);
        let edge = ui.ctx().read_response(id.with("edge"));
        let touched = |own: &Option<egui::Response>| {
            own.as_ref().is_some_and(egui::Response::contains_pointer)
        };
        let down = |own: &Option<egui::Response>| {
            let down = egui::Response::is_pointer_button_down_on;
            own.as_ref().is_some_and(down)
        };
        let pointer = ui.input(|input| Pointer {
            at: input.pointer.latest_pos(),
            touching: self.autoscroll.is_none() && (touched(&response) || touched(&edge)),
            pressed: input.pointer.primary_pressed() && down(&response),
            edge: input.pointer.primary_pressed() && down(&edge),
            held: input.pointer.primary_down(),
        });
        let offset = self.offset;
        let half = self.pane.y / 2.0;
        match self.overview.step(now, &track, offset.y, pointer) {
            Some(Move::Follow(y)) if y != offset.y => {
                self.scroll_to = Some(Vec2::new(offset.x, y));
            }
            Some(Move::Jump(y)) => self.go_to(Vec2::new(offset.x, y)),
            Some(Move::Show(y)) if self.turning => {
                self.go_to(self.center(self.nearest(y - half, scale), scale));
            }
            Some(Move::Show(y)) => {
                let y = (y - half).clamp(0.0, self.limit(scale).y);
                self.go_to(Vec2::new(offset.x, y));
            }
            Some(Move::Widen(width)) => self.overview_width = width,
            Some(Move::Follow(_)) | None => {}
        }
        if self.overview.is_grabbed() {
            self.motion.stop();
        }
        if let Some(wait) = self.overview.wait(now) {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait));
        }
    }

    /// 広がったスクロールバーに、ページの縮小版と、今見えている範囲の枠を出す。
    ///
    /// 普段のスクロールバーより左に広がった長さを返す。
    fn show_overview(&mut self, ui: &egui::Ui, visible: &Range<usize>, scale: f32) -> f32 {
        const BACK: Color32 = Color32::from_gray(0x38);
        const FRAME: Color32 = SELECTION_COLOR;
        /// 縮小版の間が見分けられるように、上下を詰める長さ。
        const INSET: f32 = 1.0;
        self.miniature = 0..0;
        let Some(track) = self.track(ui.max_rect(), scale) else {
            return 0.0;
        };
        let id = egui::Id::unique(("overview", self.tab));
        let wide = self.overview.is_wide();
        let open = ui.ctx().animate_bool_with_time(id, wide, 0.12);
        let area = track.opened(if wide { 1.0 } else { 0.0 });
        let response = ui.interact(area, id, Sense::click_and_drag());
        if open == 0.0 {
            return 0.0;
        }
        // 縮小版の上でも、左端は幅を変えるために掴める。
        let edge = wide.then(|| ui.interact(track.edge(), id.with("edge"), Sense::drag()));
        let shown = track.opened(open);
        let painter = ui.painter().with_clip_rect(shown.intersect(ui.clip_rect()));
        painter.rect_filled(shown, 0.0, BACK);

        let offset = self.offset.y;
        let seen = track.seen(offset);
        let pages = self
            .layout
            .visible((seen.start * scale) as usize..(seen.end * scale).ceil() as usize);
        self.miniature = pages.clone();
        let searching = self.search.as_ref().is_some_and(|own| !own.is_empty());
        for index in pages {
            let span = self.layout.page(index);
            let y = |y: usize| track.place(y as f32 / scale, offset);
            let width = self.layout.width as f32 / scale * track.zoom;
            let rect = Rect::from_center_size(
                Pos2::new(track.rect.center().x, y(span.start).midpoint(y(span.end))),
                Vec2::new(width, y(span.end) - y(span.start)),
            );
            let rect = rect.shrink2(Vec2::new(0.0, INSET.min(rect.height() / 4.0)));
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            let page = &self.pages[index];
            if let Some(picture) = page.preview.as_ref().or(page.full.as_ref()) {
                let zoom = rect.width() / picture.width as f32;
                let mut top = rect.min.y;
                for strip in &picture.strips {
                    let size = strip.resolution_vec2() * zoom;
                    let place = Rect::from_min_size(Pos2::new(rect.min.x, top), size);
                    top += size.y;
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    painter.image(strip.id(), place.intersect(rect), uv, Color32::WHITE);
                }
            }
            if !searching || self.fast {
                continue;
            }
            // 文字の位置は、近くのページの分だけを読む。
            let near = index + KEPT_TEXTS >= visible.start && index < visible.end + KEPT_TEXTS;
            if near && self.search.as_ref().is_some_and(|own| own.has(index)) {
                self.want_text(index);
            }
            let text = self.texts.get(&index).and_then(Option::as_ref);
            let (Some(search), Some(text)) = (&mut self.search, text) else {
                continue;
            };
            let current = search.current_in(index);
            let unit = rect.width() / self.sizes[index].width;
            for (number, areas) in search.areas(index, text).iter().enumerate() {
                let color = if current == Some(number) {
                    CURRENT_COLOR
                } else {
                    FOUND_COLOR
                };
                for area in areas {
                    let corner = |x: f32, y: f32| rect.min + Vec2::new(x, y) * unit;
                    let mark = Rect::from_min_max(
                        corner(area.left, area.top),
                        corner(area.right, area.bottom),
                    );
                    // 小さくても見つけられる大きさにする。
                    let size = mark.size().max(Vec2::new(4.0, 2.5));
                    let mark = Rect::from_center_size(mark.center(), size);
                    painter.rect_filled(mark.intersect(rect), 0.0, color);
                }
            }
        }

        let frame = track.frame(offset);
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let touched = response.contains_pointer() && pointer.is_some_and(|at| frame.contains(at));
        let strength = match (self.overview.is_grabbed(), touched) {
            (true, _) => 0.42,
            (false, true) => 0.32,
            (false, false) => 0.22,
        };
        let line = egui::Stroke::new(1.0, FRAME);
        painter.rect(
            frame,
            0.0,
            FRAME.gamma_multiply(strength),
            line,
            egui::StrokeKind::Inside,
        );
        if self.overview.is_pulled() || edge.is_some_and(|edge| edge.hovered()) {
            let line = Rect::from_x_y_ranges(shown.min.x..=shown.min.x + 3.0, shown.y_range());
            painter.rect_filled(line, 0.0, ui.visuals().selection.bg_fill);
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        shown.width() - track.opened(0.0).width()
    }

    /// 一番右下まで動かしたときの位置。
    fn limit(&self, scale: f32) -> Vec2 {
        let content = Vec2::new(self.layout.width as f32, self.layout.total_height() as f32);
        (content / scale - self.pane).max(Vec2::ZERO)
    }

    /// キーで動かす。文字を入力している間は何もしない。
    fn press_keys(&mut self, ui: &egui::Ui, now: f64, scale: f32) {
        /// 矢印キーの1回で動く長さ。Chromiumと同じ。
        const LINE: f32 = 40.0;
        /// 画面1枚分を送ったときに、前の画面を残す長さ。
        const OVERLAP: f32 = 40.0;
        if ui.ctx().text_edit_focused() {
            return;
        }
        let count = |modifiers, key| {
            ui.input_mut(|input| input.count_and_consume_key(modifiers, key)) as f32
        };
        // `Shift+Space`は、先に調べないと`Space`とみなされる。
        let back = count(Modifiers::SHIFT, Key::Space) + count(Modifiers::NONE, Key::PageUp);
        let next = count(Modifiers::NONE, Key::Space) + count(Modifiers::NONE, Key::PageDown);
        let down = count(Modifiers::NONE, Key::ArrowDown) - count(Modifiers::NONE, Key::ArrowUp);
        let aside =
            count(Modifiers::NONE, Key::ArrowRight) - count(Modifiers::NONE, Key::ArrowLeft);
        let either = |key| count(Modifiers::NONE, key) + count(Modifiers::COMMAND, key) > 0.0;
        let (home, end) = (either(Key::Home), either(Key::End));

        let limit = self.limit(scale);
        if home != end {
            self.go_to(Vec2::new(self.offset.x, if home { 0.0 } else { limit.y }));
            return;
        }
        let from = self.offset + self.motion.left();
        if self.turning {
            let turns = (next - back + down + aside) as i32;
            if turns != 0 {
                self.turn(turns, now, scale);
            }
            return;
        }
        let page = (self.pane.y - OVERLAP).max(self.pane.y * 0.875);
        let mut to = from + Vec2::new(0.0, down * LINE + (next - back) * page);
        if limit.x >= 1.0 {
            to.x += aside * LINE;
        } else if aside != 0.0 {
            to.y = self.beside(from.y * scale, aside > 0.0) / scale;
        }
        let more = to.clamp(Vec2::ZERO, limit) - from;
        if more != Vec2::ZERO {
            self.motion.add(now, more);
        }
    }

    /// 縦の位置`y`（物理ピクセル）から見て、次か前のページの上端。
    fn beside(&self, y: f32, ahead: bool) -> f32 {
        let mut tops = (0..self.layout.len()).map(|page| self.layout.page(page).start as f32);
        let found = if ahead {
            tops.find(|top| *top > y + 1.0)
        } else {
            tops.take_while(|top| *top < y - 1.0).last()
        };
        found.unwrap_or(y)
    }

    /// 表示して、描いてほしいページを返す。`budget`は、このフレームでGPUに送れる残り。
    pub fn show(&mut self, ui: &mut egui::Ui, focused: bool, budget: &mut usize) -> Wanted {
        let mut wanted = self.show_pages(ui, focused, budget);
        wanted.extend(self.show_peek(ui, budget));
        wanted
    }

    fn show_pages(&mut self, ui: &mut egui::Ui, focused: bool, budget: &mut usize) -> Wanted {
        self.shown = true;
        if self.error == Some(Trouble::Locked) {
            self.password = self.unlock.show(ui, focused);
            return Wanted::new();
        }
        if let Some(Trouble::Other(error)) = &self.error {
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
        self.find(ui, scale);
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
        if focused {
            self.press_keys(ui, now, scale);
        }
        self.steer(ui, now, scale);
        let rolled = self.roll(ui, now, scale);
        let asked = self.scroll_to.take();
        if asked.is_some() {
            self.motion.stop();
        }
        if let Some(offset) = asked.or(rolled) {
            area = area.scroll_offset(offset);
        }
        let output = area.show_viewport(ui, |ui, view| {
            self.drawn = view.min.y;
            let offset = view.min;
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
            let visible = self.layout.visible(view.y.start..view.y.end);
            self.upload(ui.ctx(), budget, &visible);
            self.corner = origin;
            // 選んだ範囲が、同じフレームで見えるようにする。
            if self.is_inset() {
                self.pan(ui, offset, scale);
            } else {
                self.follow(ui, origin, scale);
                self.copy(ui, focused);
            }
            self.paint(ui, origin, scale, view, visible.clone());
            (view, visible)
        });
        let mut offset = output.state.clamped_offset();
        if let Some(asked) = asked.filter(|_| self.resized_at == now) {
            // eguiは前のフレームの大きさで位置を切り詰めるので、次のフレームでもう一度指定する。
            offset = asked;
            self.scroll_to = Some(asked);
        }
        if offset.y != self.offset.y {
            self.backward = offset.y < self.offset.y;
            if !self.untouched {
                self.pager.moved(now);
            }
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
            fit: self.fit,
        });
        let below = offset.y + self.pane.y * (JUMP_PART + 0.05);
        self.reading = Some(self.layout.anchor(below * scale));
        if self.turning {
            // 上に前のスライドが見えていても、中央の1枚を見ている場所とする。
            let page = self.nearest(offset.y, scale);
            let at = |part| Anchor {
                page,
                part,
                gap: 0.0,
            };
            self.reading = Some(at(JUMP_PART + 0.05));
            self.place = self.place.map(|place| Spot {
                top: at(0.0),
                ..place
            });
        }

        let (view, visible) = output.inner;
        self.forget_texts(&visible);
        if !self.fast && self.search.as_ref().is_some_and(|own| !own.is_empty()) {
            visible.clone().for_each(|page| self.want_text(page));
        }
        if !self.fast && self.frames {
            visible.clone().for_each(|page| self.want_links(page));
            if self.peeks {
                self.mark_numbers(visible.clone());
            }
        }
        let hidden = self.show_overview(ui, &visible, scale);
        self.evict(&visible, view);
        // 欄が縮小版と重ならないように、広がった分だけ左に寄せる。
        let mut rest = ui.max_rect();
        rest.max.x -= hidden;
        let mut fields = ui.new_child(egui::UiBuilder::new().id_salt("fields").max_rect(rest));
        self.show_search(&mut fields, &visible, focused);
        self.show_trail(&fields);
        let pane = ui.max_rect();
        let mut rest = pane;
        rest.max.x -= self.pager.shift(hidden, self.gauge.is_used());
        let mut corner = ui.new_child(egui::UiBuilder::new().id_salt("pager").max_rect(rest));
        self.show_pager(&mut corner, pane, view.y, scale);
        self.show_autoscroll(ui, scale);
        if self.untouched {
            return Wanted::new();
        }
        self.wanted(&visible, view)
    }

    /// 上限まで画像をGPUに送る。ページ全体を送り終えてから表示を切り替える。
    fn upload(&mut self, ctx: &egui::Context, budget: &mut usize, visible: &Range<usize>) {
        if *budget == 0 && !self.uploads.is_empty() {
            ctx.request_repaint();
            return;
        }
        // 本文の位置が変わっても、今見えているページを先に送る。
        self.uploads
            .make_contiguous()
            .sort_by_key(|upload| !visible.contains(&upload.job.page));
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
                    let size = self.sizes[upload.job.page];
                    if upload.job.width == preview_width(size) {
                        page.preview = Some(picture.clone());
                        if upload.job.width == full_width(size, self.layout.width) {
                            page.full = Some(picture);
                        }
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

    fn paint(
        &mut self,
        ui: &egui::Ui,
        origin: Pos2,
        scale: f32,
        view: Region,
        visible: Range<usize>,
    ) {
        let painter = ui.painter();
        let to_points = |rect: Rect| rect / scale;
        let light = self.light_color(ui);
        let selected = self.selected();
        let mut coverage = Coverage::default();
        for index in visible {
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
            let unit = self.layout.width as f32 / self.sizes[index].width;
            let place = |area: Area| {
                let corner = |x: f32, y: f32| rect.min + Vec2::new(x, y) * unit;
                let min = corner(area.left, area.top);
                let max = corner(area.right, area.bottom);
                to_points(Rect::from_min_max(min, max).intersect(rect))
            };
            if self.frames {
                for link in self.usable_links(index) {
                    let own = match (link.color, &link.target) {
                        (Some([r, g, b]), _) => Color32::from_rgb(r, g, b),
                        (None, Target::Place(_)) => PLACE_COLOR,
                        (None, Target::Url(_)) => URL_COLOR,
                    };
                    let line = egui::Stroke::new(1.0, own);
                    painter.rect_stroke(place(link.area), 0.0, line, egui::StrokeKind::Outside);
                }
                let line = egui::Stroke::new(1.0, ORIGIN_COLOR);
                for area in self.origins.known(index).filter(|_| self.peeks) {
                    // 番号がリンクでもあれば、触れたときと同じくリンクを優先する。
                    let (x, y) = (
                        area.left.midpoint(area.right),
                        area.top.midpoint(area.bottom),
                    );
                    if !self
                        .usable_links(index)
                        .any(|link| link.area.contains(x, y))
                    {
                        painter.rect_stroke(place(area), 0.0, line, egui::StrokeKind::Outside);
                    }
                }
            }
            let text = self.texts.get(&index).and_then(Option::as_ref);
            if let (Some(search), Some(text)) = (&mut self.search, text)
                && !search.is_empty()
            {
                let current = search.current_in(index);
                for (number, areas) in search.areas(index, text).iter().enumerate() {
                    let color = if current == Some(number) {
                        CURRENT_COLOR.gamma_multiply(0.55)
                    } else {
                        FOUND_COLOR.gamma_multiply(0.45)
                    };
                    for area in areas {
                        painter.rect_filled(place(*area), 0.0, color);
                    }
                }
            }
            if let Some(range) = selected.and_then(|ends| self.selected_in(index, ends))
                && let Some(text) = self.text(index)
            {
                for area in text.areas(range) {
                    let color = SELECTION_COLOR.gamma_multiply(0.35);
                    painter.rect_filled(place(area), 0.0, color);
                }
            }
            if let (Some(color), Some(light)) = (light, &self.light)
                && light.spotlight.page == index
            {
                let lit = place(light.spotlight.area).expand(3.0);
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
        if self
            .layout
            .page(page)
            .len()
            .saturating_mul(self.layout.width)
            > LARGE_PAGE_PIXELS
        {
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
        let busy = self.uploads.len() >= MAX_UPLOADS;
        if busy
            && self
                .uploads
                .iter()
                .filter(|upload| visible.contains(&upload.job.page))
                .count()
                >= MAX_UPLOADS
        {
            return Wanted::new();
        }
        let uploading = |job: &Job| self.uploads.iter().any(|upload| upload.job == *job);
        let previews = |pages: Vec<usize>| {
            pages.into_iter().filter_map(|page| {
                let page_state = &self.pages[page];
                let pictures = page_state.preview.iter().chain(&page_state.full);
                let missing = pictures.filter(|picture| !picture.stale).count() == 0;
                missing.then(|| self.job(page, preview_width(self.sizes[page]), None))
            })
        };
        // 先読みの鮮明版だけがある表示中ページも、裏へ回るときに備えて後から低解像度版を用意する。
        let back_previews = || {
            let pages = if self.is_inset() {
                0..0
            } else {
                visible.clone()
            };
            pages.filter_map(|page| {
                let page_state = &self.pages[page];
                let has_full = page_state.full.as_ref().is_some_and(|full| !full.stale);
                let width = preview_width(self.sizes[page]);
                let has_preview = page_state
                    .preview
                    .as_ref()
                    .is_some_and(|own| own.is_fresh(width));
                (has_full && !has_preview && !self.miniature.contains(&page))
                    .then(|| self.job(page, width, None))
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
            .chain(self.miniatures().map(ranked(3)))
            .chain(back_previews().map(ranked(4)))
            .chain(previews(ahead(PREVIEW_AHEAD)).map(ranked(4)))
            .take_while(|(rank, _)| !busy || *rank < 3)
            .filter(|(_, job)| !uploading(job))
            .collect()
    }

    /// 縮小版の列に出ていて、まだ低解像度版がないページ。
    fn miniatures(&self) -> impl Iterator<Item = Job> {
        self.miniature.clone().filter_map(|page| {
            let width = preview_width(self.sizes[page]);
            let preview = self.pages[page].preview.as_ref();
            let missing = !preview.is_some_and(|own| own.is_fresh(width));
            missing.then(|| self.job(page, width, None))
        })
    }

    /// 離れたページの文字を忘れ、メモリが増え続けないようにする。
    fn forget_texts(&mut self, visible: &Range<usize>) {
        if self.texts.len() <= MAX_TEXTS {
            return;
        }
        let chosen = self.selection.map_or(0..0, |Selection { from, to, .. }| {
            from.page.min(to.page)..from.page.max(to.page) + 1
        });
        let near = visible.start.saturating_sub(KEPT_TEXTS)..visible.end + KEPT_TEXTS;
        let current = self.search.as_ref().and_then(Search::current_page);
        let keep =
            |page: usize| near.contains(&page) || chosen.contains(&page) || current == Some(page);
        self.texts.retain(|page, _| keep(*page));
        if let Some(search) = &mut self.search {
            search.forget(keep);
        }
    }

    /// 離れたページの画像を捨て、メモリが増え続けないようにする。
    fn evict(&mut self, visible: &Range<usize>, view: Region) {
        let full_ahead = self.full_ahead(visible);
        let width = self.layout.width;
        let previews = kept_previews(visible);
        for (index, page) in self.pages.iter_mut().enumerate() {
            let near = |distance: usize| {
                index + distance >= visible.start && index < visible.end + distance
            };
            // 全体を鮮明に出せるなら、前の倍率で描いた部分を上に重ねない。
            let sharp = page.full.as_ref().is_some_and(|full| full.is_fresh(width));
            if !near(0) || sharp {
                page.detail = None;
            }
            if !near(full_ahead + 1) {
                page.full = None;
            }
            if !previews.contains(&index) && !self.miniature.contains(&index) {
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
            let size = self.sizes[job.page];
            let preview = preview_width(size);
            if job.width != preview && job.width != full_width(size, self.layout.width) {
                return false;
            }
            let distance = if job.width == preview {
                if self.miniature.contains(&job.page) {
                    return true;
                }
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

/// 縮小版の列以外でも、低解像度版を残しておく範囲。
fn kept_previews(visible: &Range<usize>) -> Range<usize> {
    let distance = PREVIEW_AHEAD + 5;
    visible.start.saturating_sub(distance)..visible.end + distance
}

/// ページ全体を1枚で持つときの幅。大きすぎるページは`MAX_PAGE_PIXELS`に収まるように縮める。
fn full_width(size: PageSize, width: usize) -> usize {
    let width = width.max(1);
    if width.saturating_mul(page_height(size, width)) <= MAX_PAGE_PIXELS {
        return width;
    }
    let limit = (MAX_PAGE_PIXELS as f64 / aspect_ratio(size)).sqrt().floor() as usize;
    limit.clamp(1, width)
}

/// 低解像度版の幅。極端な縦横比のページでも`MAX_PAGE_PIXELS`に収める。
fn preview_width(size: PageSize) -> usize {
    full_width(size, PREVIEW_WIDTH)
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
    use crate::text::Glyph;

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

    #[test]
    fn 極端な縦横比でも1枚の大きさは上限に収まり低解像度版も同じ() {
        let tall = PageSize {
            width: 3.0,
            height: 14_400.0,
        };
        for requested in [800, MAX_WIDTH] {
            let width = full_width(tall, requested);
            let pixels = width.saturating_mul(page_height(tall, width));
            assert!(
                (MAX_PAGE_PIXELS * 9 / 10..=MAX_PAGE_PIXELS * 101 / 100).contains(&pixels),
                "requested={requested} width={width} pixels={pixels}"
            );
        }
        let wide = PageSize {
            width: 14_400.0,
            height: 3.0,
        };
        let wide_w = full_width(wide, MAX_WIDTH);
        assert!(wide_w.saturating_mul(page_height(wide, wide_w)) <= MAX_PAGE_PIXELS);

        let absurd = PageSize {
            width: 1.0,
            height: 1e9,
        };
        let absurd_w = full_width(absurd, 800);
        assert!(
            absurd_w.saturating_mul(page_height(absurd, absurd_w)) <= MAX_PAGE_PIXELS * 101 / 100
        );

        // 低解像度版も含め、ページ全体の依頼はすべて上限に収まる。
        let mut pane = Pane::with(tall);
        let whole_jobs: Vec<_> = pane
            .wanted
            .iter()
            .map(|(_, job)| *job)
            .filter(|job| job.region.is_none())
            .collect();
        assert!(!whole_jobs.is_empty());
        for job in &whole_jobs {
            let pixels = job.width.saturating_mul(page_height(tall, job.width));
            assert!(
                pixels <= MAX_PAGE_PIXELS * 101 / 100,
                "whole job exceeded limit: {job:?} pixels={pixels}"
            );
        }

        // 低解像度版と全体版が同じ幅になるとき、1回の描画で両方が埋まり無限再描画しない。
        let first = whole_jobs
            .iter()
            .find(|job| job.page == 0)
            .copied()
            .unwrap();
        let tiny = ColorImage::filled([1, 1], Color32::WHITE);
        pane.viewer.rendered(first, vec![tiny]);
        let mut budget = UPLOAD_PIXELS_PER_FRAME;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, pane.area)),
            time: Some(pane.time + 1.0 / 60.0),
            ..Default::default()
        };
        let mut output = pane.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    pane.wanted = pane.viewer.show(ui, true, &mut budget)
                });
        });
        output.textures_delta.clear();
        assert!(pane.viewer.pages[0].preview.is_some());
        assert!(pane.viewer.pages[0].full.is_some());
        assert!(
            !pane
                .wanted
                .iter()
                .any(|(_, job)| job.page == 0 && job.region.is_none()),
            "page 0 whole-page job re-requested: {:?}",
            pane.wanted
        );
        assert!(
            pane.wanted
                .iter()
                .any(|(_, job)| job.page == 0 && job.region.is_some()),
            "detail job should be requested for tall page"
        );
        // 共有（adopt）でも preview_width == full_width のとき両方に入る。
        let preview_w = preview_width(tall);
        assert_eq!(preview_w, full_width(tall, pane.viewer.layout.width));
        let shared = pane.viewer.pages[0].full.clone().unwrap();
        let mut other = Pane::with(tall);
        other.viewer.adopt(0, &shared);
        assert!(other.viewer.pages[0].preview.is_some());
        assert!(other.viewer.pages[0].full.is_some());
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
            fit: None,
        });
        viewer.opened(Ok(vec![size; 3].into()));
        settle(&mut viewer);
        let bottom = viewer.layout.total_height() as f32 - 600.0;
        assert_eq!(viewer.layout.width, MIN_WIDTH);
        assert!((viewer.offset.y - bottom).abs() < 1.0);
    }

    /// 800×600の区画に、1フレームずつ操作を渡す。
    struct Pane {
        /// 区画の大きさ。
        area: Vec2,
        ctx: egui::Context,
        viewer: Viewer,
        time: f64,
        wanted: Wanted,
    }

    impl Pane {
        fn new() -> Self {
            Self::with(PageSize {
                width: 595.0,
                height: 842.0,
            })
        }

        /// 同じ大きさのページが10枚あるPDF。
        fn with(size: PageSize) -> Self {
            Self::with_pages(size, 10)
        }

        fn with_pages(size: PageSize, count: usize) -> Self {
            let mut viewer = Viewer::new(1, 2);
            viewer.opened(Ok(vec![size; count].into()));
            let ctx = egui::Context::default();
            ctx.options_mut(|options| options.zoom_with_keyboard = false);
            let time = 0.0;
            let wanted = Wanted::new();
            let mut pane = Self {
                area: Vec2::new(800.0, 600.0),
                ctx,
                viewer,
                time,
                wanted,
            };
            pane.settle();
            pane
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.frame_with_budget(events, 0);
        }

        fn frame_with_budget(&mut self, events: Vec<egui::Event>, mut budget: usize) {
            self.time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.area)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let (viewer, wanted) = (&mut self.viewer, &mut self.wanted);
            let mut output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| *wanted = viewer.show(ui, true, &mut budget));
            });
            output.textures_delta.clear();
        }

        fn point(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
        }

        /// `pos`の上でホイールを動かし、落ち着くまで待つ。
        fn roll(&mut self, pos: Pos2, delta: Vec2, modifiers: Modifiers) {
            let wheel = |delta, phase| egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                phase,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            };
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                wheel(delta, egui::TouchPhase::Start),
                wheel(delta, egui::TouchPhase::Move),
            ]);
            self.settle();
        }

        /// 小窓の画像が届いた。幅1000のページの、左から100、上から4割の所を出す。
        fn peeked(&mut self, to: Destination) {
            let span = |start: usize, length: usize| Span {
                start,
                end: start + length,
            };
            let shot = Shot {
                width: 1000,
                region: Region {
                    x: span(100, 400),
                    y: span(566, 200),
                },
                mark: None,
            };
            let image = ColorImage::filled([400, 200], Color32::WHITE);
            self.viewer
                .peeked(&self.ctx.clone(), Goal::To(to), image, shot);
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
            self.viewer.found(Spotlight {
                page,
                area,
                title: None,
                band: false,
                gap: area.top,
                lane: None,
                margin: None,
            });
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
        // 文字とリンクは、ポインターが載ったページの分だけ、1回だけ頼む。
        assert_eq!(pane.viewer.asks, [Ask::Labels, Ask::Text(0), Ask::Links(0)]);
        pane.viewer.asks.clear();

        let link = |left: f32, target| Link {
            area: Area {
                left,
                top: 100.0,
                right: left + 20.0,
                bottom: 110.0,
            },
            target,
            color: None,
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
        assert_eq!(pane.viewer.asks, [Ask::Spotlight(Goal::To(to))]);
        pane.viewer.asks.clear();

        pane.click(Pos2::new(210.0 * unit, 105.0 * unit));
        assert_eq!(pane.viewer.url.take().unwrap(), "https://example.com");
        // 開かせないURLと、リンクのない所。
        pane.click(Pos2::new(310.0 * unit, 105.0 * unit));
        pane.click(Pos2::new(110.0 * unit, 200.0 * unit));
        assert!(pane.viewer.asks.is_empty() && pane.viewer.url.is_none());
    }

    /// 高さ10の行を、上から`top`、`top + 12`…に並べる。1文字の幅は10。
    fn page_text(top: f32, lines: &[&str]) -> PageText {
        let mut glyphs = Vec::new();
        for (row, line) in lines.iter().enumerate() {
            let top = top + row as f32 * 12.0;
            for (index, char) in line.chars().enumerate() {
                let left = 100.0 + index as f32 * 10.0;
                let area = Area {
                    left,
                    top,
                    right: left + 10.0,
                    bottom: top + 10.0,
                };
                glyphs.push(Glyph {
                    char,
                    area,
                    generated: false,
                });
            }
        }
        PageText::new(glyphs)
    }

    /// 1ページ目の中の位置（ポイント）を、区画の中の位置に直す。
    fn on_page(x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y) * (800.0 / 595.0)
    }

    impl Pane {
        /// 右クリックで出る項目の、上から`item`番目を押す。
        fn choose(&mut self, pos: Pos2, item: usize) {
            for pressed in [true, false] {
                self.frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
            self.settle();
            self.click(pos + Vec2::new(30.0, 16.0 + 20.0 * item as f32));
        }

        fn press(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.press(from, true);
            for step in 1..=4 {
                let pos = from + (to - from) * (step as f32 / 4.0);
                self.frame(vec![egui::Event::PointerMoved(pos)]);
            }
            self.press(to, false);
        }

        fn copy(&mut self) -> Option<String> {
            self.frame(vec![egui::Event::Copy]);
            Some(self.viewer.copied.take()?.text)
        }
    }

    #[test]
    fn ドラッグで選んでコピーできる() {
        let mut pane = Pane::new();
        pane.viewer
            .read(0, page_text(100.0, &["abcdefgh", "ijklmnop"]));
        assert_eq!(pane.copy(), None);
        pane.drag(on_page(121.0, 105.0), on_page(139.0, 117.0));
        assert_eq!(pane.copy().unwrap(), "cdefgh ijkl");
        // 下から上へ選んでも同じ。拡大しても変わらない。
        pane.drag(on_page(139.0, 117.0), on_page(121.0, 105.0));
        pane.frame(key(Key::Plus));
        assert_eq!(pane.copy().unwrap(), "cdefgh ijkl");
        // クリックすると選択が消える。
        pane.click(on_page(400.0, 300.0));
        assert_eq!(pane.copy(), None);
        assert_eq!(pane.viewer.copying, None);
    }

    #[test]
    fn 続けて押すと単語と行を選ぶ() {
        let mut pane = Pane::new();
        pane.viewer
            .read(0, page_text(100.0, &["some words", "next line"]));
        let word = on_page(165.0, 105.0);
        let mut copied = Vec::new();
        for _ in 0..4 {
            pane.press(word, true);
            pane.press(word, false);
            copied.push(pane.copy());
        }
        let text = |text: &str| Some(text.to_owned());
        assert_eq!(copied, [None, text("words"), text("some words"), None]);

        // 2回目を押したまま動かすと、単語ごとに広がる。
        pane.settle();
        pane.settle();
        pane.press(word, true);
        pane.press(word, false);
        pane.press(word, true);
        pane.frame(vec![egui::Event::PointerMoved(on_page(112.0, 117.0))]);
        assert_eq!(pane.copy().unwrap(), "words next");
    }

    #[test]
    fn ページをまたいで選ぶと全部を読んでからコピーする() {
        let mut pane = Pane::new();
        pane.viewer.read(0, page_text(800.0, &["abcd"]));
        let bottom = pane.viewer.layout.page(0).end as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, bottom - 300.0));
        pane.settle();
        let unit = 800.0 / 595.0;
        let first = Pos2::new(121.0 * unit, 300.0 - (842.0 - 805.0) * unit);
        let second = Pos2::new(119.0 * unit, 312.0 + 105.0 * unit);
        pane.drag(first, second);
        assert!(pane.viewer.asks.contains(&Ask::Text(1)));
        assert_eq!(pane.copy(), None);
        pane.viewer.read(1, page_text(100.0, &["efgh"]));
        pane.frame(Vec::new());
        let copied = pane.viewer.copied.take().unwrap();
        assert_eq!((copied.text.as_str(), copied.pages), ("cd\nef", None));

        // `Shift`も押すと、ページも分かる。
        let cited = Modifiers::COMMAND | Modifiers::SHIFT;
        pane.frame(vec![egui::Event::Key {
            key: Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: cited,
        }]);
        let copied = pane.viewer.copied.take().unwrap();
        assert_eq!(copied.text, "cd\nef");
        assert_eq!(copied.pages, Some(0..=1));

        // 右クリックで出した項目からでも、同じようにコピーできる。
        for (item, pages) in [(0, None), (1, Some(0..=1))] {
            pane.choose(on_page(110.0, 100.0), item);
            assert_eq!(pane.viewer.copied.take().unwrap().pages, pages);
        }

        // 読み直したら、選択も読んだ文字も消える。
        let sizes = Arc::clone(&pane.viewer.sizes);
        pane.viewer.opened(Ok(sizes));
        assert!(pane.viewer.selection.is_none() && pane.viewer.texts.is_empty());
        assert_eq!(pane.copy(), None);
    }

    /// 1、4、8ページ目に`word`がある文書で、検索の欄を出す。
    fn searching() -> Pane {
        let mut pane = Pane::new();
        pane.viewer.open_search();
        assert_eq!(pane.viewer.reads.take().unwrap().len(), 10);
        for page in 0..10 {
            let text = if [0, 3, 7].contains(&page) {
                "a word"
            } else {
                ""
            };
            let text = page_text(400.0, &[text]);
            pane.viewer.read_plain(page, text.plain().text);
        }
        pane.settle();
        pane
    }

    impl Pane {
        fn write(&mut self, text: &str) {
            self.frame(vec![egui::Event::Text(text.to_owned())]);
            self.answer();
        }

        fn enter(&mut self, modifiers: Modifiers) {
            self.frame(vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ]);
            self.frame(vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
            self.answer();
        }

        /// 頼まれた文字を返しながら、落ち着くまで待つ。
        fn answer(&mut self) {
            for _ in 0..20 {
                for ask in std::mem::take(&mut self.viewer.asks) {
                    if let Ask::Text(page) = ask {
                        self.viewer.read(page, page_text(400.0, &["a word"]));
                    }
                }
                self.frame(Vec::new());
            }
        }

        fn page(&self) -> usize {
            self.viewer.layout.anchor(self.viewer.offset.y + 200.0).page
        }
    }

    #[test]
    fn 検索で順に動いても1回で元の場所に戻れる() {
        let mut pane = searching();
        // 見えている所にあれば動かない。
        pane.viewer.scroll_to = Some(Vec2::new(0.0, 300.0));
        pane.settle();
        pane.write("word");
        assert_eq!((pane.page(), pane.viewer.offset.y), (0, 300.0));
        assert!(pane.viewer.back.is_empty());
        let next = Modifiers::NONE;
        let pages: Vec<_> = [next, next, Modifiers::SHIFT]
            .into_iter()
            .map(|modifiers| {
                pane.enter(modifiers);
                pane.page()
            })
            .collect();
        assert_eq!(pages, [3, 7, 3]);
        assert_eq!(pane.viewer.back.len(), 1);
        pane.alt(Key::ArrowLeft);
        assert!((pane.viewer.offset.y - 300.0).abs() < 1.0);
        // 戻った後にまた進んでも、同じように戻れる。
        pane.enter(next);
        assert_eq!((pane.page(), pane.viewer.back.len()), (7, 1));
    }

    #[test]
    fn 変換が決まるまでは探さない() {
        use egui::ImeEvent::{Commit, Preedit};
        let mut pane = searching();
        pane.write("a word");
        pane.enter(Modifiers::NONE);
        assert_eq!(pane.page(), 3);
        let write = |pane: &mut Pane, events: Vec<egui::ImeEvent>| {
            pane.frame(events.into_iter().map(egui::Event::Ime).collect());
            pane.answer();
        };
        let draft = |text: &str| Preedit {
            text: text.to_owned(),
            active_range_chars: None,
        };
        write(&mut pane, vec![draft("し")]);
        assert_eq!(pane.page(), 3);
        // やめたら、前の結果のまま。
        write(&mut pane, vec![draft("")]);
        assert_eq!(pane.page(), 3);
        write(
            &mut pane,
            vec![draft("s"), draft(""), Commit("s".to_owned())],
        );
        assert!(
            pane.viewer
                .search
                .as_ref()
                .unwrap()
                .current_page()
                .is_none()
        );
    }

    #[test]
    fn 離れた所で打ち直すとそこから探す() {
        let mut pane = searching();
        pane.write("x");
        assert_eq!(pane.page(), 0);
        let fifth = pane.viewer.layout.page(4).start as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, fifth));
        pane.settle();
        let back = vec![egui::Event::Key {
            key: Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }];
        pane.frame(back);
        pane.write("word");
        assert_eq!(pane.page(), 7);
    }

    impl Pane {
        /// キーを`times`回続けて押し、止まるのを待って、縦の位置を返す。
        fn scroll(&mut self, modifiers: Modifiers, key: Key, times: usize) -> f32 {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            (0..times).for_each(|_| self.frame(vec![event.clone()]));
            self.settle();
            self.viewer.offset.y.round()
        }
    }

    #[test]
    fn キーでスクロールできる() {
        let mut pane = Pane::new();
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        assert_eq!(pane.scroll(none, Key::ArrowDown, 3), 120.0);
        assert_eq!(pane.scroll(none, Key::ArrowUp, 2), 40.0);
        // 区画の高さは600。続けて押しても、押した分だけ進む。
        assert_eq!(pane.scroll(none, Key::PageDown, 2), 1160.0);
        assert_eq!(pane.scroll(shift, Key::Space, 1), 600.0);
        assert_eq!(pane.scroll(none, Key::Space, 1), 1160.0);
        assert_eq!(pane.scroll(none, Key::PageUp, 9), 0.0);

        // 横にはみ出していなければ、ページごとに動く。
        let next = pane.viewer.layout.page(1).start as f32;
        assert_eq!(pane.scroll(none, Key::ArrowRight, 1), next);
        assert_eq!(pane.scroll(none, Key::ArrowDown, 1), next + 40.0);
        assert_eq!(pane.scroll(none, Key::ArrowLeft, 1), next);
        assert_eq!(pane.scroll(none, Key::ArrowLeft, 1), 0.0);

        let last = pane.viewer.limit(1.0).y.round();
        assert_eq!(pane.scroll(none, Key::End, 1), last);
        assert_eq!(pane.scroll(none, Key::PageDown, 1), last);
        assert_eq!(pane.scroll(Modifiers::ALT, Key::ArrowLeft, 1), 0.0);
        assert_eq!(pane.scroll(none, Key::End, 1), last);
        assert_eq!(pane.scroll(Modifiers::COMMAND, Key::Home, 1), 0.0);

        // 拡大してはみ出しているときは、横に動く。
        let bigger = Modifiers::COMMAND;
        pane.scroll(bigger, Key::Plus, 4);
        let before = pane.viewer.offset;
        pane.scroll(none, Key::ArrowRight, 1);
        assert_eq!(pane.viewer.offset, before + Vec2::new(40.0, 0.0));
    }

    #[test]
    fn 番号を入れるとそのページの上端へ移り元に戻れる() {
        let mut pane = Pane::new();
        let start = pane.scroll(Modifiers::NONE, Key::ArrowDown, 3);
        let mut go = |typed: &str, key| {
            pane.viewer.open_pager();
            pane.settle();
            pane.write(typed);
            pane.scroll(Modifiers::NONE, key, 1)
        };
        assert_eq!(go("4", Key::Escape), start);
        let moved = go("4", Key::Enter);
        // 最後のページより大きければ、最後のページ。
        let last = go("99", Key::Enter);
        assert_eq!(moved, pane.viewer.layout.page(3).start as f32);
        assert_eq!(last, pane.viewer.layout.page(9).start as f32);
        assert_eq!(pane.scroll(Modifiers::ALT, Key::ArrowLeft, 1), moved);
        assert_eq!(pane.scroll(Modifiers::ALT, Key::ArrowLeft, 1), start);
        // 欄は閉じているので、キーで動かせる。
        assert_eq!(pane.scroll(Modifiers::NONE, Key::Home, 1), 0.0);
        // 印刷された番号があれば、そのページへ移る。
        let labels = ["i", "ii", "iii", "1", "2", "3", "4", "5", "6", "7"];
        pane.viewer.labels = labels.map(str::to_owned).to_vec();
        pane.viewer.open_pager();
        pane.settle();
        pane.write("4");
        let moved = pane.scroll(Modifiers::NONE, Key::Enter, 1);
        assert_eq!(moved, pane.viewer.layout.page(6).start as f32);
    }

    #[test]
    fn ページが減った読み直しの直後に古いラベルを入れても落ちない() {
        let mut pane = Pane::new();
        let size = pane.viewer.sizes[0];
        let labels = ["i", "ii", "iii", "1", "2", "A-1"];
        pane.viewer.labels = labels.map(str::to_owned).to_vec();
        // 6ページのラベルが残ったまま、3ページに減った読み直しが起きる。
        pane.viewer.opened(Ok(vec![size; 3].into()));
        pane.settle();
        let go = |pane: &mut Pane, typed: &str| {
            pane.viewer.open_pager();
            pane.settle();
            pane.write(typed);
            pane.scroll(Modifiers::NONE, Key::Enter, 1)
        };
        // なくなったページのラベルでは落ちず、移動せず、欄が残る。
        assert_eq!(go(&mut pane, "A-1"), 0.0);
        assert!(pane.ctx.text_edit_focused());
        // 残っているページのラベルで移れる。
        let moved = go(&mut pane, "ii");
        assert_eq!(moved, pane.viewer.layout.page(1).start as f32);
        assert!(!pane.ctx.text_edit_focused());
        // なくなったページの数字ラベルと先頭からの番号は、先頭から数えて移れる。
        assert_eq!(go(&mut pane, "1"), 0.0);
        assert_eq!(go(&mut pane, "99"), pane.viewer.layout.page(2).start as f32);
    }

    /// 右下のページ番号の上の点。
    const BADGE: Pos2 = Pos2::new(765.0, 568.0);

    #[test]
    fn 右下の番号を押すと入力欄になり下のページには渡さない() {
        let mut pane = Pane::new();
        (0..10).for_each(|page| pane.viewer.linked(page, Vec::new()));
        pane.point(Pos2::new(400.0, 300.0));
        pane.click(BADGE);
        pane.settle();
        assert!(pane.ctx.text_edit_focused());
        // 読めない番号では欄が残り、続けて打ち直せる。
        pane.write("x");
        assert_eq!(pane.scroll(Modifiers::NONE, Key::Enter, 1), 0.0);
        assert!(pane.ctx.text_edit_focused());
        pane.write("4");
        let moved = pane.scroll(Modifiers::NONE, Key::Enter, 1);
        assert_eq!(moved, pane.viewer.layout.page(3).start as f32);
        assert!(!pane.ctx.text_edit_focused());
        assert!(pane.viewer.selection.is_none());
        assert_eq!(pane.scroll(Modifiers::ALT, Key::ArrowLeft, 1), 0.0);
    }

    #[test]
    fn 右下にリンクがあれば番号ではなくリンクを押せる() {
        let mut pane = Pane::new();
        let to = Destination {
            page: 2,
            x: None,
            y: None,
        };
        let unit = 800.0 / 595.0;
        let link = Link {
            area: Area {
                left: 740.0 / unit,
                top: 555.0 / unit,
                right: 780.0 / unit,
                bottom: 580.0 / unit,
            },
            target: Target::Place(to),
            color: None,
        };
        (1..10).for_each(|page| pane.viewer.linked(page, Vec::new()));
        pane.viewer.linked(0, vec![link]);
        pane.viewer.asks.clear();
        pane.point(Pos2::new(400.0, 300.0));
        pane.click(BADGE);
        pane.settle();
        assert!(pane.viewer.asks.contains(&Ask::Spotlight(Goal::To(to))));
        assert!(!pane.ctx.text_edit_focused());
    }

    #[test]
    fn 文字を入力している間はキーで動かさない() {
        let mut pane = Pane::new();
        pane.viewer.open_search();
        pane.settle();
        for key in [Key::ArrowDown, Key::PageDown, Key::Space, Key::End] {
            assert_eq!(pane.scroll(Modifiers::NONE, key, 1), 0.0);
        }
    }

    #[test]
    fn 選んだ短い言葉で検索しescで閉じる() {
        let mut pane = Pane::new();
        pane.viewer
            .read(0, page_text(100.0, &["abcdefgh", "ijklmnop"]));
        pane.drag(on_page(121.0, 105.0), on_page(159.0, 105.0));
        pane.viewer.open_search();
        let typed = |pane: &Pane| {
            let search = pane.viewer.search.as_ref();
            search.map(|search| search.typed().to_owned())
        };
        assert_eq!(typed(&pane).unwrap(), "cdef");
        pane.settle();
        // 入っている言葉は選ばれているので、打つと入れ替わる。
        pane.write("gh");
        assert_eq!(typed(&pane).unwrap(), "gh");
        pane.viewer.reads = None;
        pane.frame(vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert_eq!(typed(&pane), None);
        // 残りの読み込みを取り消す。
        assert_eq!(pane.viewer.reads.take(), Some(Vec::new()));
        // 選んでいなければ、前の言葉で始める。
        pane.click(on_page(400.0, 300.0));
        pane.viewer.open_search();
        assert_eq!(typed(&pane).unwrap(), "gh");
    }

    #[test]
    fn 検索しながら進んでも覚える文字は増え続けない() {
        let mut pane = Pane::new();
        let size = pane.viewer.sizes[0];
        pane.viewer.opened(Ok(vec![size; 300].into()));
        pane.viewer.open_search();
        for page in 0..300 {
            let text = page_text(400.0, &["a word"]);
            pane.viewer.read_plain(page, text.plain().text);
        }
        pane.settle();
        pane.write("word");
        for _ in 0..200 {
            pane.enter(Modifiers::NONE);
        }
        assert_eq!(pane.page(), 200);
        let most = pane.viewer.texts.len();
        assert!((1..=MAX_TEXTS + 2).contains(&most), "{most}");
    }

    #[test]
    fn 選びながら区画の下端に近づけると先へ動く() {
        let mut pane = Pane::new();
        pane.viewer.read(0, page_text(100.0, &["abcdefgh"]));
        pane.press(on_page(121.0, 105.0), true);
        let bottom = vec![egui::Event::PointerMoved(Pos2::new(300.0, 598.0))];
        pane.frame(bottom);
        pane.settle();
        let moved = pane.viewer.offset.y;
        assert!(moved > 50.0, "{moved}");
        pane.press(Pos2::new(300.0, 598.0), false);
        pane.settle();
        let stopped = pane.viewer.offset.y;
        pane.settle();
        assert_eq!(pane.viewer.offset.y, stopped);
    }

    #[test]
    fn リンクの上からドラッグすると飛ばずに選ぶ() {
        let mut pane = Pane::new();
        pane.viewer.read(0, page_text(100.0, &["abcdefgh"]));
        let area = Area {
            left: 100.0,
            top: 100.0,
            right: 180.0,
            bottom: 110.0,
        };
        let to = Destination {
            page: 3,
            x: None,
            y: None,
        };
        let target = Target::Place(to);
        pane.viewer.linked(
            0,
            vec![Link {
                area,
                target,
                color: None,
            }],
        );
        pane.viewer.asks.clear();
        pane.drag(on_page(121.0, 105.0), on_page(159.0, 105.0));
        assert_eq!(pane.viewer.asks, []);
        assert_eq!(pane.copy().unwrap(), "cdef");
    }

    #[test]
    fn リンクに触れ続けたときだけ小窓を1回頼む() {
        let mut pane = Pane::new();
        let to = Destination {
            page: 3,
            x: None,
            y: Some(400.0),
        };
        let area = Area {
            left: 100.0,
            top: 100.0,
            right: 120.0,
            bottom: 110.0,
        };
        let target = Target::Place(to);
        pane.viewer.linked(
            0,
            vec![Link {
                area,
                target,
                color: None,
            }],
        );
        let peeks = |pane: &mut Pane, frames: usize| {
            (0..frames).for_each(|_| pane.frame(Vec::new()));
            let asks = std::mem::take(&mut pane.viewer.asks).into_iter();
            asks.filter(|ask| matches!(ask, Ask::Peek(..))).count()
        };
        let inside = vec![egui::Event::PointerMoved(on_page(110.0, 105.0))];
        pane.frame(inside.clone());
        // 初めはオフ。
        assert_eq!(peeks(&mut pane, 60), 0);
        pane.viewer.peeks = true;
        assert_eq!(peeks(&mut pane, 10), 0);
        assert_eq!(peeks(&mut pane, 60), 1);
        pane.peeked(to);
        assert_eq!(peeks(&mut pane, 60), 0);
        assert!(pane.viewer.inset().is_some());

        // 離れると消え、遅れて届いた画像は使わない。
        pane.frame(vec![egui::Event::PointerMoved(on_page(300.0, 500.0))]);
        assert_eq!(peeks(&mut pane, 30), 0);
        assert!(pane.viewer.peek.is_none());
        pane.peeked(to);
        assert!(pane.viewer.peek.is_none());
        // スクロールしても消える。
        pane.frame(inside);
        assert_eq!(peeks(&mut pane, 60), 1);
        pane.viewer.scroll_to = Some(Vec2::new(0.0, 5.0));
        pane.frame(Vec::new());
        pane.frame(Vec::new());
        assert!(pane.viewer.peek.is_none());
    }

    /// 1ページ目のリンクに触れて、4ページ目の途中を小窓に出す。返すのは、小窓の中の点。
    fn peeking() -> (Pane, Pos2) {
        let mut pane = Pane::new();
        let to = Destination {
            page: 3,
            x: None,
            y: Some(400.0),
        };
        let area = Area {
            left: 100.0,
            top: 100.0,
            right: 120.0,
            bottom: 110.0,
        };
        let target = Target::Place(to);
        pane.viewer.linked(
            0,
            vec![Link {
                area,
                target,
                color: None,
            }],
        );
        pane.viewer.peeks = true;
        pane.point(on_page(110.0, 105.0));
        pane.settle();
        pane.peeked(to);
        pane.settle();
        // リンクのすぐ下に、幅400、高さ200で出ている。
        (pane, on_page(110.0, 110.0) + Vec2::new(0.0, 100.0))
    }

    /// 小窓に見えている左上の、ページと、その中の横と縦の位置（割合）。
    fn peeked_place(pane: &mut Pane) -> (usize, f32, f32) {
        let inset = pane.viewer.inset().expect("小窓が出ている");
        let place = inset.place.expect("場所が決まっている");
        (place.top.page, place.left, place.top.part)
    }

    #[test]
    fn パスワードを入れて違えば入れ直せる() {
        let mut pane = Pane::new();
        let sizes = Arc::clone(&pane.viewer.sizes);
        let enter = |pane: &mut Pane, text: &str| {
            pane.settle();
            if !text.is_empty() {
                pane.frame(vec![egui::Event::Text(text.to_owned())]);
            }
            let press = |pressed| egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            pane.frame(vec![press(true)]);
            let sent = pane.viewer.password.take();
            pane.frame(vec![press(false)]);
            sent
        };
        pane.viewer.opened(Err(Trouble::Locked));
        // 空では送らず、クリックしなくても続けて入力できる。
        assert_eq!(enter(&mut pane, ""), None);
        assert_eq!(enter(&mut pane, "chigau").as_deref(), Some("chigau"));
        // 返事を待っている間は、二重に送らない。
        assert_eq!(enter(&mut pane, "x"), None);
        pane.viewer.opened(Err(Trouble::Locked));
        assert_eq!(enter(&mut pane, "himitsu").as_deref(), Some("himitsu"));
        pane.viewer.opened(Ok(sizes));
        assert_eq!(enter(&mut pane, "x"), None);
        assert!(pane.viewer.error.is_none());
    }

    #[test]
    fn 小窓の上へ移っても消えず離れると消える() {
        let (mut pane, inside) = peeking();
        let (page, left, top) = peeked_place(&mut pane);
        assert_eq!(page, 3);
        assert!((left - 0.1).abs() < 0.005 && (top - 0.4).abs() < 0.005);
        // 出しただけなら、出したときの画像で足りる。
        assert!(!pane.wanted.iter().any(|(_, job)| job.tab & INSET != 0));

        // リンクと小窓の間で、少し止まってもよい。
        pane.point(on_page(110.0, 113.0));
        (0..10).for_each(|_| pane.frame(Vec::new()));
        pane.point(inside);
        (0..60).for_each(|_| pane.frame(Vec::new()));
        assert!(pane.viewer.inset().is_some());

        pane.point(Pos2::new(780.0, 580.0));
        (0..10).for_each(|_| pane.frame(Vec::new()));
        assert!(pane.viewer.inset().is_some());
        (0..10).for_each(|_| pane.frame(Vec::new()));
        assert!(pane.viewer.peek.is_none());
    }

    #[test]
    fn 小窓へゆっくり移っても途中で消えない() {
        let (mut pane, inside) = peeking();
        // 途中のどこで止まってもよい。
        for step in 0..=20 {
            let start = on_page(110.0, 105.0);
            pane.point(start + (inside - start) * (step as f32 / 20.0) * 0.3);
            (0..40).for_each(|_| pane.frame(Vec::new()));
            assert!(pane.viewer.inset().is_some(), "{step}");
        }
    }

    #[test]
    fn 小窓の中だけがスクロールして次のページへ続く() {
        let (mut pane, inside) = peeking();
        let body = pane.viewer.place;
        pane.point(inside);
        pane.roll(inside, Vec2::new(-30.0, -100.0), Modifiers::NONE);
        let (page, left, top) = peeked_place(&mut pane);
        assert_eq!(page, 3);
        assert!((left - 130.0 / 1000.0).abs() < 0.005, "{left}");
        assert!((top - (0.4 + 100.0 / 1415.0)).abs() < 0.005, "{top}");
        // 動かしたら、その場所を鮮明に描くように頼む。
        let sharp = |(_, job): &(u8, Job)| {
            job.tab == 1 | INSET && owner(job.tab) == 1 && (job.page, job.width) == (3, 1000)
        };
        assert!(pane.wanted.iter().any(sharp), "{:?}", pane.wanted);

        pane.roll(inside, Vec2::new(0.0, -1000.0), Modifiers::NONE);
        assert_eq!(peeked_place(&mut pane).0, 4);
        assert_eq!(pane.viewer.place, body);
    }

    #[test]
    fn 小窓の中だけをポインターを中心に拡大する() {
        let (mut pane, inside) = peeking();
        let body = pane.viewer.place;
        pane.point(inside);
        let under = |pane: &mut Pane| {
            let inset = pane.viewer.inset().unwrap();
            let width = inset.layout.width as f32;
            let at = (inside - inset.corner) / width;
            (width, at)
        };
        let before = under(&mut pane);
        pane.roll(inside, Vec2::new(0.0, 100.0), Modifiers::COMMAND);
        let after = under(&mut pane);
        assert!(after.0 > before.0 * 1.3);
        // ページの間の隙間は拡大しないので、縦はその分だけずれる。
        assert!((before.1 - after.1).length() < 0.02, "{before:?} {after:?}");
        assert_eq!(pane.viewer.place, body);
        assert_eq!(pane.viewer.layout.width, 800);
    }

    #[test]
    fn 小窓の中をつかんで動かせて外に出ても消えない() {
        let (mut pane, inside) = peeking();
        let body = pane.viewer.place;
        let before = peeked_place(&mut pane);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        pane.point(inside);
        pane.frame(vec![button(inside, true)]);
        for step in 1..=10 {
            pane.point(inside + Vec2::new(-5.0, 30.0) * step as f32);
        }
        (0..60).for_each(|_| pane.frame(Vec::new()));
        let after = peeked_place(&mut pane);
        assert!((after.1 - before.1 - 50.0 / 1000.0).abs() < 0.005);
        assert!((before.2 - after.2 - 300.0 / 1415.0).abs() < 0.005);
        assert_eq!(pane.viewer.place, body);
        assert!(pane.viewer.selection.is_none());

        pane.frame(vec![button(inside + Vec2::new(-50.0, 300.0), false)]);
        (0..30).for_each(|_| pane.frame(Vec::new()));
        assert!(pane.viewer.peek.is_none());
    }

    #[test]
    fn 全体を鮮明に描けたら前の倍率の部分だけの画像は捨てる() {
        let mut pane = Pane::new();
        let region = Region {
            x: Span { start: 0, end: 400 },
            y: Span { start: 0, end: 400 },
        };
        let picture = |width, region| Picture {
            width,
            region,
            stale: false,
            strips: Vec::new(),
        };
        pane.viewer.pages[0].detail = Some(picture(4000, Some(region)));
        pane.frame(Vec::new());
        assert!(pane.viewer.pages[0].detail.is_some());
        pane.viewer.pages[0].full = Some(picture(800, None));
        pane.frame(Vec::new());
        assert!(pane.viewer.pages[0].detail.is_none());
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

    const WIDE: PageSize = PageSize {
        width: 960.0,
        height: 540.0,
    };

    impl Pane {
        /// 中央に出ているスライドと、中央からのずれ。
        fn slide(&self) -> (usize, f32) {
            let page = self.viewer.nearest(self.viewer.offset.y, 1.0);
            let own = self.viewer.layout.page(page);
            let middle = (own.start + own.end) as f32 / 2.0;
            (page, middle - self.viewer.offset.y - self.area.y / 2.0)
        }

        fn assert_slide(&self, page: usize) {
            let (shown, gap) = self.slide();
            assert_eq!(shown, page);
            assert!(gap.abs() <= 1.0, "{gap}");
        }

        /// ホイールの、滑らかにする前の動きを渡す。
        fn turn(&mut self, notches: f32, fine: f32) {
            wheel::leave(&self.ctx, slides::Rolled { notches, fine });
            self.frame(vec![egui::Event::PointerMoved(Pos2::new(400.0, 300.0))]);
        }
    }

    #[test]
    fn スライドは全体を出して1枚ずつ送る() {
        // 800×600では幅いっぱい、横長の区画では高さいっぱいになる。
        for (area, width) in [
            (Vec2::new(800.0, 600.0), 800),
            (Vec2::new(1600.0, 450.0), 800),
            (Vec2::new(400.0, 900.0), 400),
        ] {
            let mut pane = Pane::with(WIDE);
            pane.area = area;
            pane.settle();
            assert_eq!(pane.viewer.layout.width, width);
            pane.assert_slide(0);
            pane.point(Pos2::new(200.0, 200.0));
            pane.turn(-1.0, 0.0);
            pane.settle();
            pane.assert_slide(1);
            // 動いている途中で続けて回しても、回した分だけ進む。
            pane.turn(-1.0, 0.0);
            pane.turn(-2.0, 0.0);
            pane.settle();
            pane.assert_slide(4);
            pane.turn(1.0, 0.0);
            pane.settle();
            pane.assert_slide(3);
            pane.turn(-20.0, 0.0);
            pane.settle();
            pane.assert_slide(9);
        }
    }

    #[test]
    fn スライドはタッチパッドとキーでも1枚ずつ送る() {
        let mut pane = Pane::with(WIDE);
        for _ in 0..10 {
            pane.turn(0.0, -0.2);
        }
        pane.settle();
        pane.assert_slide(1);
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        let mut page = 1;
        for key in [Key::Space, Key::PageDown, Key::ArrowDown, Key::ArrowRight] {
            pane.scroll(none, key, 1);
            page += 1;
            pane.assert_slide(page);
        }
        for (modifiers, key) in [
            (shift, Key::Space),
            (none, Key::PageUp),
            (none, Key::ArrowUp),
            (none, Key::ArrowLeft),
        ] {
            pane.scroll(modifiers, key, 1);
            page -= 1;
            pane.assert_slide(page);
        }
        pane.scroll(none, Key::End, 1);
        pane.assert_slide(9);
        pane.scroll(none, Key::Home, 1);
        pane.assert_slide(0);
    }

    #[test]
    fn スライドは大きさを変えても途中で離しても中央に来る() {
        let mut pane = Pane::with(WIDE);
        pane.scroll(Modifiers::NONE, Key::Space, 3);
        for area in [
            Vec2::new(300.0, 900.0),
            Vec2::new(1200.0, 500.0),
            Vec2::new(800.0, 600.0),
        ] {
            pane.area = area;
            pane.settle();
            pane.assert_slide(3);
        }
        pane.viewer.scroll_to = Some(pane.viewer.offset + Vec2::new(0.0, 150.0));
        pane.settle();
        pane.assert_slide(3);
        pane.viewer.found(Spotlight {
            page: 6,
            area: Area {
                left: 10.0,
                top: 500.0,
                right: 90.0,
                bottom: 520.0,
            },
            title: None,
            band: false,
            gap: 0.0,
            lane: None,
            margin: None,
        });
        pane.settle();
        pane.assert_slide(6);
        // 記録した場所から、違う大きさの区画に開き直しても、同じスライドが出る。
        let place = pane.viewer.place.unwrap();
        let mut again = Pane::with(WIDE);
        again.area = Vec2::new(300.0, 900.0);
        again.viewer.restore(place);
        again.settle();
        again.assert_slide(6);
    }

    #[test]
    fn 拡大している間は普通に動かし戻すと1枚ずつになる() {
        let mut pane = Pane::with(WIDE);
        pane.scroll(Modifiers::NONE, Key::Space, 2);
        pane.scroll(Modifiers::COMMAND, Key::Plus, 3);
        let before = pane.viewer.offset;
        pane.roll(
            Pos2::new(400.0, 300.0),
            Vec2::new(0.0, -30.0),
            Modifiers::NONE,
        );
        assert_eq!((pane.viewer.offset.y - before.y).round(), 30.0);
        pane.scroll(Modifiers::NONE, Key::ArrowDown, 1);
        assert_eq!((pane.viewer.offset.y - before.y).round(), 70.0);
        pane.scroll(Modifiers::COMMAND, Key::Num0, 1);
        pane.assert_slide(2);
    }

    #[test]
    fn 縦長のページは選んだときだけスライド表示にする() {
        let mut pane = Pane::new();
        assert!(!pane.viewer.slides && pane.viewer.layout.width == 800);
        pane.scroll(Modifiers::NONE, Key::ArrowRight, 2);
        pane.choose(Pos2::new(300.0, 300.0), 0);
        assert_eq!(pane.viewer.slides_chosen.take(), Some(true));
        pane.viewer.choose_slides(Some(true));
        pane.settle();
        pane.assert_slide(2);
        assert_eq!(pane.viewer.layout.width, 424);
        pane.viewer.choose_slides(Some(false));
        pane.settle();
        assert_eq!(pane.viewer.layout.width, 800);
        assert_eq!(pane.page(), 2);
    }

    #[test]
    fn 枠を出すときだけ見えているページのリンクを読む() {
        let mut pane = Pane::new();
        let asked = |pane: &mut Pane| {
            let asks = std::mem::take(&mut pane.viewer.asks).into_iter();
            asks.filter(|ask| matches!(ask, Ask::Links(_)))
                .collect::<Vec<_>>()
        };
        pane.settle();
        assert_eq!(asked(&mut pane), []);
        pane.viewer.frames = true;
        pane.settle();
        assert_eq!(asked(&mut pane), [Ask::Links(0)]);
        pane.scroll(Modifiers::NONE, Key::PageDown, 1);
        assert_eq!(asked(&mut pane), [Ask::Links(1)]);
    }

    /// 1ページ目の「図2」を、3か所から参照しているPDFで、「図2」に触れ続ける。
    fn on_label(origins: usize) -> (Pane, Vec<Goal>, Pos2) {
        let mut pane = Pane::new();
        pane.viewer.peeks = true;
        let label = on_page(105.0, 105.0);
        pane.viewer.read(0, page_text(100.0, &["図2 title"]));
        pane.point(label);
        pane.settle();
        // 触れて初めて、全ページのリンクを読む。
        let pages = pane.viewer.link_reads.take().unwrap();
        assert_eq!(pages, (1..10).collect::<Vec<_>>());
        let to = Destination {
            page: 0,
            x: None,
            y: Some(740.0),
        };
        let area = Area {
            left: 100.0,
            top: 300.0,
            right: 120.0,
            bottom: 310.0,
        };
        for page in 0..10 {
            let link = Link {
                area,
                target: Target::Place(to),
                color: None,
            };
            let here = page > 0 && page <= origins;
            pane.viewer
                .linked(page, here.then_some(link).into_iter().collect());
        }
        pane.settle();
        let reach = pane
            .viewer
            .asks
            .iter()
            .filter(|ask| **ask == Ask::Reach(to));
        assert_eq!(reach.count(), usize::from(origins > 0));
        pane.viewer.asks.clear();
        let own = Area {
            left: 100.0,
            top: 50.0,
            right: 300.0,
            bottom: 112.0,
        };
        let own = Found {
            area: own,
            title: None,
        };
        pane.viewer.reached(to, Some(own));
        for _ in 0..3 {
            pane.settle();
        }
        let goals = (1..=origins).map(|page| Goal::From(page, area)).collect();
        (pane, goals, label)
    }

    impl Pane {
        /// 頼まれた小窓の中身を取り出し、画像を届ける。
        fn draw_peek(&mut self) -> Vec<Goal> {
            let asks = std::mem::take(&mut self.viewer.asks);
            let goal = |ask| match ask {
                Ask::Peek(goal, _) => Some(goal),
                _ => None,
            };
            let goals: Vec<_> = asks.into_iter().filter_map(goal).collect();
            let span = |start: usize, length: usize| Span {
                start,
                end: start + length,
            };
            for goal in &goals {
                let shot = Shot {
                    width: 1000,
                    region: Region {
                        x: span(100, 400),
                        y: span(566, 200),
                    },
                    mark: None,
                };
                let image = ColorImage::filled([400, 200], Color32::WHITE);
                self.viewer.peeked(&self.ctx.clone(), *goal, image, shot);
            }
            self.settle();
            goals
        }

        /// `pos`の上で、本物のホイールと同じように回す。
        fn notch(&mut self, pos: Pos2, notches: f32) {
            wheel::leave(&self.ctx, slides::Rolled { notches, fine: 0.0 });
            self.roll(pos, Vec2::new(0.0, notches * 100.0), Modifiers::NONE);
        }
    }

    #[test]
    fn 番号に触れてホイールを回すと参照を順に送る() {
        let (mut pane, goals, label) = on_label(3);
        assert_eq!(pane.draw_peek(), goals[..1]);
        for (notches, expected) in [
            (-1.0, vec![goals[1]]),
            (-1.0, vec![goals[2]]),
            // 最後まで来たら止まり、本文も動かない。
            (-1.0, vec![]),
            (1.0, vec![goals[1]]),
            (5.0, vec![goals[0]]),
        ] {
            pane.notch(label, notches);
            assert_eq!(pane.draw_peek(), expected);
            assert_eq!(pane.viewer.offset, Vec2::ZERO);
        }
        // 番号から外れれば、本文が動く。
        pane.notch(on_page(400.0, 400.0), -1.0);
        assert!(pane.viewer.offset.y > 0.0);
        assert!(pane.viewer.peek.is_none());
    }

    #[test]
    fn 参照が1か所ならホイールで本文を動かす() {
        let (mut pane, goals, label) = on_label(1);
        assert_eq!(pane.draw_peek(), goals);
        pane.notch(label, -1.0);
        assert!(pane.viewer.offset.y > 0.0);
        let (mut pane, _, _) = on_label(0);
        assert_eq!(pane.draw_peek(), []);
    }

    #[test]
    fn 枠を出すなら触れなくても参照のある番号が分かる() {
        for (frames, peeks) in [(true, true), (true, false), (false, true)] {
            let mut pane = Pane::new();
            (pane.viewer.frames, pane.viewer.peeks) = (frames, peeks);
            pane.settle();
            // 見えているページを描き終えるまでは、調べない。
            assert!(pane.viewer.link_reads.is_none());
            pane.viewer.pages[0].full = Some(Picture {
                width: pane.viewer.layout.width,
                region: None,
                stale: false,
                strips: Vec::new(),
            });
            pane.viewer
                .read(0, page_text(100.0, &["図2 title", "", "図3 title"]));
            pane.settle();
            let on = frames && peeks;
            assert_eq!(pane.viewer.link_reads.take().is_some(), on);
            let to = |y| Destination {
                page: 0,
                x: None,
                y: Some(y),
            };
            let area = |top, bottom| Area {
                left: 100.0,
                top,
                right: 300.0,
                bottom,
            };
            for page in 0..10 {
                let link = Link {
                    area: area(300.0, 310.0),
                    target: Target::Place(to(740.0)),
                    color: None,
                };
                let links = (page == 5).then_some(link);
                pane.viewer.linked(page, links.into_iter().collect());
            }
            pane.settle();
            let own = Found {
                area: area(50.0, 112.0),
                title: None,
            };
            pane.viewer.reached(to(740.0), Some(own));
            pane.settle();
            // 「図3」は、どこからも参照されていない。
            let known: Vec<_> = pane.viewer.origins.known(0).map(|own| own.top).collect();
            assert_eq!(known, if on { vec![100.0] } else { vec![] });
        }
    }

    #[test]
    fn ページ全体に合わせると区画の大きさに付いてくる() {
        let mut pane = Pane::new();
        pane.scroll(Modifiers::NONE, Key::PageDown, 3);
        let page = pane.viewer.nearest(pane.viewer.offset.y, 1.0);
        pane.viewer.choose_zoom(Choice::Fit(Fit::Page), 1.0);
        pane.settle();
        let height = |pane: &Pane| {
            let span = pane.viewer.layout.page(page);
            (span.end - span.start) as f32
        };
        let top = |pane: &Pane| pane.viewer.layout.page(page).start as f32;
        assert!((height(&pane) - 600.0).abs() < 3.0, "{}", height(&pane));
        assert!((pane.viewer.offset.y - top(&pane)).abs() < 1.0);
        pane.area.y = 500.0;
        (0..3).for_each(|_| pane.settle());
        assert!((height(&pane) - 500.0).abs() < 3.0);
        assert!((pane.viewer.offset.y - top(&pane)).abs() < 1.0);
        // 記録から戻しても、合わせ方は変わらない。
        let place = pane.viewer.place.unwrap();
        let text = serde_json::to_string(&place).unwrap();
        let mut other = Pane::new();
        other.viewer.restore(serde_json::from_str(&text).unwrap());
        other.settle();
        assert_eq!(other.viewer.fitting(), Some(Fit::Page));
        assert!((height(&other) - 600.0).abs() < 3.0);
        // `Ctrl+0`では、今までどおり幅に合わせる。
        pane.scroll(Modifiers::COMMAND, Key::Num0, 1);
        pane.settle();
        assert_eq!(pane.viewer.fitting(), Some(Fit::Width));
        assert_eq!(pane.viewer.layout.width, 800);
    }

    #[test]
    fn 倍率を選ぶと真ん中を動かさずにその大きさになる() {
        let mut pane = Pane::new();
        pane.scroll(Modifiers::NONE, Key::PageDown, 3);
        let middle = |pane: &Pane| {
            let y = pane.viewer.offset.y + pane.area.y / 2.0;
            let anchor = pane.viewer.layout.anchor(y);
            (anchor.page, anchor.part)
        };
        let before = middle(&pane);
        for (percent, width) in [(150.0, 1190), (50.0, 396), (100.0, 793)] {
            pane.viewer.choose_zoom(Choice::Percent(percent), 1.0);
            pane.settle();
            assert_eq!(pane.viewer.layout.width, width);
            assert_eq!(pane.viewer.fitting(), None);
            let after = middle(&pane);
            assert!(after.0 == before.0 && (after.1 - before.1).abs() < 0.01);
        }
    }

    #[test]
    fn 倍率は変えたときだけ出て押すと選べる() {
        let mut pane = Pane::new();
        (0..10).for_each(|page| pane.viewer.linked(page, Vec::new()));
        // 見えている間は、隣の番号の近さに、倍率の幅が足される。
        let seen = |pane: &Pane| pane.viewer.pager.beside() > 0.0;
        pane.point(Pos2::new(400.0, 300.0));
        pane.scroll(Modifiers::NONE, Key::PageDown, 1);
        assert!(!seen(&pane));
        pane.scroll(Modifiers::COMMAND, Key::Plus, 1);
        assert!(seen(&pane));
        (0..6).for_each(|_| pane.settle());
        assert!(!seen(&pane));

        pane.point(BADGE);
        pane.settle();
        assert!(seen(&pane));
        let at = Pos2::new(pane.viewer.pager.left() - 20.0, BADGE.y);
        pane.click(at);
        pane.settle();
        assert!(egui::Popup::is_any_open(&pane.ctx));
        // 下のページの文字は選ばない。メニューの一番下は400%。
        assert!(pane.viewer.selection.is_none());
        let before = pane.viewer.layout.width;
        pane.click(at - Vec2::new(10.0, 32.0));
        pane.settle();
        assert!(pane.viewer.layout.width > before * 2);
        assert_eq!(pane.viewer.layout.width, 3173);
        assert!(!egui::Popup::is_any_open(&pane.ctx));
    }

    /// 縮小版の列を出せる設定で、バーに乗せて広げた区画。
    fn overview() -> Pane {
        let mut pane = Pane::new();
        pane.viewer.overviews = true;
        pane.settle();
        pane.point(Pos2::new(795.0, 300.0));
        pane.settle();
        assert!(pane.viewer.overview.is_wide());
        pane
    }

    impl Pane {
        fn middle(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Middle,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }

        /// 中ボタンをクリックし、下へ動き始めた区画。
        fn autoscrolling() -> Self {
            let mut pane = Self::new();
            let start = Pos2::new(400.0, 200.0);
            pane.point(start);
            pane.middle(start, true);
            pane.middle(start, false);
            pane.settle();
            // 目印の上では動かない。
            assert_eq!(pane.viewer.offset, Vec2::ZERO);
            pane.point(Pos2::new(400.0, 400.0));
            pane.settle();
            assert!(pane.viewer.offset.y > 100.0);
            pane
        }

        fn is_still(&mut self) -> bool {
            self.frame(Vec::new());
            let before = self.viewer.offset;
            self.settle();
            self.viewer.offset == before
        }
    }

    #[test]
    fn 中ボタンのクリックで動き続けクリックで終わる() {
        for button in [PointerButton::Primary, PointerButton::Middle] {
            let mut pane = Pane::autoscrolling();
            assert!(!pane.is_still());
            // 上へ離すと、戻る。
            pane.point(Pos2::new(400.0, 20.0));
            let before = pane.viewer.offset.y;
            pane.settle();
            assert!(pane.viewer.offset.y < before);
            let pos = Pos2::new(400.0, 400.0);
            if button == PointerButton::Middle {
                pane.middle(pos, true);
                pane.middle(pos, false);
            } else {
                pane.press(pos, true);
                pane.point(Pos2::new(500.0, 450.0));
                pane.press(Pos2::new(500.0, 450.0), false);
            }
            assert!(pane.is_still());
        }
    }

    #[test]
    fn 位置を指定したフレームでも中ボタンのスクロールは終わる() {
        let mut pane = Pane::autoscrolling();
        pane.viewer.scroll_to_part(0.5, 1.0);
        pane.press(Pos2::new(400.0, 400.0), true);
        assert!(!pane.viewer.is_autoscrolling());
        assert!(pane.viewer.place.unwrap().top.page >= 4);
    }

    #[test]
    fn 中ボタンを押したまま動かすと離したときに終わる() {
        let mut pane = Pane::new();
        let start = Pos2::new(400.0, 200.0);
        pane.point(start);
        pane.middle(start, true);
        let far = Pos2::new(400.0, 400.0);
        pane.point(far);
        pane.settle();
        assert!(pane.viewer.offset.y > 100.0);
        pane.middle(far, false);
        assert!(pane.is_still());
    }

    #[test]
    fn 中ボタンのスクロールはホイールとフォーカスの移動で終わる() {
        let mut pane = Pane::autoscrolling();
        wheel::leave(
            &pane.ctx,
            Rolled {
                notches: -1.0,
                fine: 0.0,
            },
        );
        assert!(pane.is_still());
        let mut pane = Pane::autoscrolling();
        pane.frame(vec![egui::Event::WindowFocused(false)]);
        assert!(pane.is_still());
    }

    #[test]
    fn 端のスクロールバーに触れても中ボタンのスクロールでは広がらない() {
        let mut pane = Pane::autoscrolling();
        pane.viewer.overviews = true;
        pane.point(Pos2::new(795.0, 300.0));
        pane.settle();
        assert!(!pane.viewer.overview.is_wide());
        assert!(!pane.is_still());
    }

    #[test]
    fn 広げた列の枠をドラッグすると本文が付いて動く() {
        let mut pane = overview();
        let scale = pane.ctx.pixels_per_point();
        let track = |pane: &Pane| {
            let area = Rect::from_min_size(Pos2::ZERO, pane.area);
            pane.viewer.track(area, scale).unwrap()
        };
        let limit = pane.viewer.limit(scale).y;
        let grip = track(&pane).frame(0.0).center();
        pane.point(grip);
        pane.press(grip, true);
        // 掴んだだけでは動かない。
        assert_eq!(pane.viewer.offset.y, 0.0);
        let half = Pos2::new(grip.x, grip.y + 200.0);
        pane.point(half);
        // 同じフレームで、枠がポインターに付いてくる。
        let frame = track(&pane).frame(pane.viewer.offset.y);
        assert!((frame.center().y - half.y).abs() < 1.0, "{frame}");
        pane.point(Pos2::new(700.0, 2000.0));
        assert!((pane.viewer.offset.y - limit).abs() < 1.0);
        pane.point(Pos2::new(300.0, 2000.0));
        assert_eq!(pane.viewer.offset.y, 0.0);
        pane.press(Pos2::new(300.0, 300.0), false);
        assert!(pane.viewer.selection.is_none());
        (0..3).for_each(|_| pane.settle());
        assert!(!pane.viewer.overview.is_wide());
    }

    #[test]
    fn 広げた列の左端をドラッグすると幅だけが変わる() {
        let mut pane = overview();
        let edge = Pos2::new(700.0, 20.0);
        pane.point(edge);
        pane.press(edge, true);
        pane.point(Pos2::new(640.0, 200.0));
        assert_eq!(pane.viewer.overview_width, 160.0);
        // 列から外れても、掴んでいる間は閉じない。
        pane.point(Pos2::new(300.0, 200.0));
        (0..3).for_each(|_| pane.settle());
        assert!(pane.viewer.overview.is_wide());
        assert_eq!(pane.viewer.overview_width, 200.0);
        pane.press(Pos2::new(300.0, 200.0), false);
        (0..3).for_each(|_| pane.settle());
        assert!(!pane.viewer.overview.is_wide());
        // 本文は動かず、文字も選ばない。
        assert_eq!(pane.viewer.offset, Vec2::ZERO);
        assert!(pane.viewer.selection.is_none());
        // 閉じている間は、左端だった所を掴めない。
        pane.drag(Pos2::new(600.0, 200.0), Pos2::new(500.0, 200.0));
        assert_eq!(pane.viewer.overview_width, 200.0);
    }

    #[test]
    fn 縮小版をクリックするとそのページへ移って戻れる() {
        let mut pane = overview();
        let area = Rect::from_min_size(Pos2::ZERO, pane.area);
        let track = pane.viewer.track(area, 1.0).unwrap();
        let page = pane.viewer.layout.page(3);
        let y = track.place(page.start.midpoint(page.end) as f32, 0.0);
        pane.click(Pos2::new(750.0, y));
        pane.settle();
        let middle = pane.viewer.offset.y + 300.0;
        assert!((middle - page.start.midpoint(page.end) as f32).abs() < 8.0);
        // 列の上なので、本文のリンクや文字には触れない。
        assert!(
            pane.viewer
                .asks
                .iter()
                .all(|ask| !matches!(ask, Ask::Spotlight(_)))
        );
        pane.alt(Key::ArrowLeft);
        assert_eq!(pane.viewer.offset.y, 0.0);
    }

    #[test]
    fn 広がるまで縮小版を頼まずオフなら広がらない() {
        let mut pane = Pane::new();
        let count = |pane: &Pane| {
            let small = |job: &&(u8, Job)| job.1.width == PREVIEW_WIDTH && job.0 == 3;
            pane.wanted.iter().filter(small).count()
        };
        pane.point(Pos2::new(795.0, 300.0));
        pane.settle();
        assert!(!pane.viewer.overview.is_wide());
        assert_eq!(count(&pane), 0);
        assert!(count(&overview()) > 1);
    }

    fn slide_overview() -> Pane {
        let mut pane = Pane::with_pages(
            PageSize {
                width: 960.0,
                height: 540.0,
            },
            60,
        );
        pane.area.y = 1_500.0;
        pane.viewer.overviews = true;
        pane.viewer.overview_width = 60.0;
        pane.settle();
        pane.point(Pos2::new(795.0, 300.0));
        pane.settle();
        assert!(pane.viewer.overview.is_wide());
        assert!(pane.viewer.miniature.contains(&40));
        assert!(pane.viewer.miniature.contains(&41));
        assert!(!pane.viewer.miniature.contains(&59));
        pane
    }

    #[test]
    fn 列に見えている遠い縮小版を本文の後に頼む() {
        let pane = slide_overview();
        let viewer = &pane.viewer;
        let ranks = |page, width| {
            pane.wanted.iter().find_map(|&(rank, job)| {
                (job.page == page && job.width == width && job.region.is_none()).then_some(rank)
            })
        };
        let visible = viewer.layout.visible(0..pane.area.y as usize);
        assert!(40 >= visible.end + PREVIEW_AHEAD + 5);
        let miniature = ranks(40, PREVIEW_WIDTH).expect("列に見えている遠い縮小版の依頼");
        for page in visible {
            assert!(ranks(page, PREVIEW_WIDTH).unwrap() < miniature);
            assert!(ranks(page, viewer.layout.width).unwrap() < miniature);
        }
        assert_eq!(ranks(59, PREVIEW_WIDTH), None);
    }

    #[test]
    fn 列に見えている遠い縮小版の画像と転送を残す() {
        let mut pane = slide_overview();
        for page in [40, 59] {
            pane.viewer.pages[page].preview = Some(Picture {
                width: PREVIEW_WIDTH,
                region: None,
                stale: false,
                strips: Vec::new(),
            });
        }
        for page in [41, 59] {
            let job = pane.viewer.job(page, PREVIEW_WIDTH, None);
            pane.viewer
                .rendered(job, vec![ColorImage::filled([240, 135], Color32::BLACK)]);
        }
        pane.frame(Vec::new());
        assert!(pane.viewer.pages[40].preview.is_some());
        assert!(pane.viewer.pages[59].preview.is_none());
        assert_eq!(pane.viewer.uploads.len(), 1);
        assert_eq!(pane.viewer.uploads[0].job.page, 41);

        pane.point(Pos2::new(400.0, 300.0));
        pane.settle();
        pane.settle();
        assert!(pane.viewer.miniature.is_empty());
        assert!(pane.viewer.pages[40].preview.is_none());
        assert!(pane.viewer.uploads.is_empty());
    }

    #[test]
    fn タブが裏に回ると遠い縮小版を捨てる() {
        let mut pane = slide_overview();
        for page in [0, 40] {
            pane.viewer.pages[page].preview = Some(Picture {
                width: PREVIEW_WIDTH,
                region: None,
                stale: false,
                strips: Vec::new(),
            });
        }
        pane.viewer.hide(1.0);
        assert!(pane.viewer.miniature.is_empty());
        assert!(pane.viewer.pages[0].preview.is_some());
        assert!(pane.viewer.pages[40].preview.is_none());
    }

    fn slide_overview_with_uploads() -> Pane {
        let mut pane = slide_overview();
        for page in 40..40 + MAX_UPLOADS {
            assert!(pane.viewer.miniature.contains(&page));
            let job = pane.viewer.job(page, PREVIEW_WIDTH, None);
            pane.viewer
                .rendered(job, vec![ColorImage::filled([240, 135], Color32::BLACK)]);
        }
        pane
    }

    #[test]
    fn 縮小版の転送待ちが多くても本文を頼む() {
        let mut pane = slide_overview_with_uploads();
        // 描画結果が届く間に、本文を別のページへ動かす。
        let top = pane.viewer.layout.page(5).start as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, top));
        pane.frame(Vec::new());
        assert_eq!(pane.viewer.uploads.len(), MAX_UPLOADS);
        assert!(
            pane.wanted
                .iter()
                .any(|(rank, job)| *rank == 0 && job.page == 5)
        );
        assert!(pane.wanted.iter().all(|(rank, _)| *rank < 3));
    }

    #[test]
    fn 縮小版の転送待ちより本文を先に転送する() {
        let mut pane = slide_overview_with_uploads();
        let page = 5;
        let job = pane.viewer.job(page, PREVIEW_WIDTH, None);
        pane.viewer
            .rendered(job, vec![ColorImage::filled([240, 135], Color32::BLACK)]);
        let top = pane.viewer.layout.page(page).start as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, top));
        pane.frame_with_budget(Vec::new(), 1);
        assert!(pane.viewer.pages[page].preview.is_some());
        assert!(pane.viewer.pages[40].preview.is_none());
        assert_eq!(pane.viewer.uploads.len(), MAX_UPLOADS);
    }

    #[test]
    fn 読み直しや失敗で小窓と中ボタンのスクロールが終わり検索と場所と倍率は残る() {
        let mut pane = Pane::new();
        pane.frame(key(Key::Plus));
        pane.settle();
        let third = pane.viewer.layout.page(2).start as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, third));
        pane.settle();
        pane.viewer.open_search();
        pane.viewer.read(2, page_text(200.0, &["some words"]));
        let word = pane
            .viewer
            .on_screen(
                2,
                Area {
                    left: 160.0,
                    top: 200.0,
                    right: 170.0,
                    bottom: 210.0,
                },
                1.0,
            )
            .unwrap()
            .center();
        pane.press(word, true);
        pane.press(word, false);
        pane.press(word, true);
        pane.press(word, false);
        assert!(pane.viewer.selected().is_some());
        pane.viewer.trail = Trail::new(
            "図2".to_owned(),
            vec![Goal::From(0, FIGURE), Goal::From(1, FIGURE)],
            0,
        );
        let to = Destination {
            page: 5,
            x: None,
            y: Some(400.0),
        };
        let area = Area {
            left: 100.0,
            top: 100.0,
            right: 120.0,
            bottom: 110.0,
        };
        pane.viewer.linked(
            2,
            vec![Link {
                area,
                target: Target::Place(to),
                color: None,
            }],
        );
        pane.viewer.peeks = true;
        let link = pane.viewer.on_screen(2, area, 1.0).unwrap().center();
        pane.point(link);
        pane.settle();
        pane.peeked(to);
        pane.settle();
        assert!(pane.viewer.inset().is_some());
        let place = pane.viewer.place.unwrap();
        let width = pane.viewer.page_width;
        assert!(place.top.page == 2 && width.is_some());

        // パスワードが要るようになったら、小窓も選択も参照の欄も消え、検索・場所・倍率は残る。
        let sizes = Arc::clone(&pane.viewer.sizes);
        pane.viewer.opened(Err(Trouble::Locked));
        pane.frame(Vec::new());
        assert!(pane.viewer.peek.is_none());
        assert!(pane.viewer.trail.is_none());
        assert!(pane.viewer.selection.is_none());
        assert!(pane.viewer.is_searching());
        assert_eq!(pane.viewer.place, Some(place));
        assert_eq!(pane.viewer.page_width, width);

        // パスワードを入れて開けた後も、検索・場所・倍率はそのまま残る。
        pane.viewer.opened(Ok(sizes.clone()));
        pane.settle();
        assert!(pane.viewer.error.is_none());
        assert!(pane.viewer.is_searching());
        assert_eq!(pane.viewer.place, Some(place));
        assert_eq!(pane.viewer.page_width, width);

        // 中ボタンのスクロールも、パスワード要求・読込エラー・読み直しのどれでも終わる。
        for outcome in [
            Err(Trouble::Locked),
            Err("読めない".to_owned().into()),
            Ok(sizes),
        ] {
            let mut pane = Pane::autoscrolling();
            pane.viewer.set_zoom(1.25);
            pane.viewer.open_search();
            pane.frame(Vec::new());
            assert!(pane.viewer.is_autoscrolling());
            let page = pane.viewer.place.unwrap().top.page;
            let width = pane.viewer.page_width;
            pane.viewer.opened(outcome);
            pane.frame(Vec::new());
            assert!(!pane.viewer.is_autoscrolling());
            assert!(pane.viewer.is_searching());
            assert_eq!(pane.viewer.place.unwrap().top.page, page);
            assert_eq!(pane.viewer.page_width, width);
        }
    }

    #[test]
    fn 裏に回ると小窓と中ボタンのスクロールは終わり選択と参照の欄は残る() {
        let (mut pane, _) = peeking();
        pane.viewer.read(0, page_text(400.0, &["some words"]));
        pane.drag(on_page(105.0, 405.0), on_page(145.0, 405.0));
        assert!(pane.viewer.selected().is_some());
        // 再びリンクに触れて小窓を出す。
        let to = Destination {
            page: 3,
            x: None,
            y: Some(400.0),
        };
        pane.point(on_page(110.0, 105.0));
        pane.settle();
        pane.peeked(to);
        pane.settle();
        assert!(pane.viewer.inset().is_some());
        pane.viewer.open_search();
        pane.viewer.set_zoom(1.5);
        pane.viewer.trail = Trail::new(
            "図2".to_owned(),
            vec![Goal::From(0, FIGURE), Goal::From(1, FIGURE)],
            0,
        );
        pane.frame(Vec::new());
        let place = pane.viewer.place;

        pane.viewer.hide(1.0);
        assert!(pane.viewer.peek.is_none());
        assert!(pane.viewer.selected().is_some());
        assert!(pane.viewer.trail.is_some());
        assert!(pane.viewer.is_searching());
        assert_eq!(pane.viewer.place, place);

        let mut autoscroll = Pane::autoscrolling();
        assert!(autoscroll.viewer.is_autoscrolling());
        autoscroll.viewer.hide(1.0);
        assert!(!autoscroll.viewer.is_autoscrolling());
    }

    #[test]
    fn 裏に回ると見えている低解像度版だけを残し表に戻ると同じ状態で鮮明版を描き直す() {
        let mut pane = Pane::with_pages(
            PageSize {
                width: 595.0,
                height: 842.0,
            },
            50,
        );
        pane.viewer.set_zoom(1.5);
        pane.settle();
        let top = pane.viewer.layout.page(5).start as f32 + 120.0;
        pane.viewer.scroll_to = Some(Vec2::new(30.0, top));
        pane.settle();

        pane.viewer.read(5, page_text(200.0, &["some words"]));
        let word = pane
            .viewer
            .on_screen(
                5,
                Area {
                    left: 160.0,
                    top: 200.0,
                    right: 170.0,
                    bottom: 210.0,
                },
                1.0,
            )
            .unwrap()
            .center();
        pane.press(word, true);
        pane.press(word, false);
        pane.press(word, true);
        pane.press(word, false);
        assert!(pane.viewer.selected().is_some());

        pane.viewer.open_search();
        pane.frame(vec![egui::Event::Text("words".to_owned())]);
        pane.settle();
        assert_eq!(pane.viewer.search_query(), Some("words"));

        let width = pane.viewer.layout.width;
        let offset = pane.viewer.offset;
        let place = pane.viewer.place;
        let selected = pane.viewer.selected();

        for page in [0, 4, 5, 6, 20] {
            pane.viewer.pages[page].preview = Some(Picture {
                width: PREVIEW_WIDTH,
                region: None,
                stale: false,
                strips: Vec::new(),
            });
        }
        for page in [5, 6] {
            pane.viewer.pages[page].full = Some(Picture {
                width,
                region: None,
                stale: false,
                strips: Vec::new(),
            });
        }
        pane.viewer.pages[5].detail = Some(Picture {
            width,
            region: Some(Region {
                x: Span { start: 0, end: 100 },
                y: Span { start: 0, end: 100 },
            }),
            stale: false,
            strips: Vec::new(),
        });
        pane.viewer.finished.push((
            5,
            Picture {
                width,
                region: None,
                stale: false,
                strips: Vec::new(),
            },
        ));

        let visible: Vec<_> = pane
            .viewer
            .layout
            .visible(offset.y as usize..(offset.y + pane.area.y) as usize)
            .collect();
        assert_eq!(visible, [5]);

        pane.viewer.hide(1.0);
        let (previews, sharp) = pane.viewer.kept_pictures();
        assert!(
            sharp.is_empty(),
            "裏タブに高解像度画像が残っている: {sharp:?}"
        );
        assert_eq!(
            previews, visible,
            "表示中以外の低解像度画像が残っている: {previews:?}"
        );
        assert!(pane.viewer.finished.is_empty());

        // 表に戻した最初のフレームは、残しておいた低解像度版で白紙を防ぎつつ鮮明版を頼む。
        pane.frame(Vec::new());
        assert!(pane.viewer.coverage.preview > 0);
        assert_eq!(pane.viewer.coverage.blank, 0);
        assert_eq!(pane.viewer.layout.width, width);
        assert!((pane.viewer.offset - offset).length() < 0.5);
        assert_eq!(pane.viewer.place, place);
        assert_eq!(pane.viewer.search_query(), Some("words"));
        assert_eq!(pane.viewer.selected(), selected);

        let full_job = pane
            .wanted
            .iter()
            .map(|(_, job)| *job)
            .find(|job| job.page == 5 && job.width == width && job.region.is_none())
            .expect("表に戻したページの鮮明画像の依頼が出る");
        pane.viewer
            .rendered(full_job, vec![ColorImage::filled([8, 8], Color32::WHITE)]);
        pane.frame_with_budget(Vec::new(), UPLOAD_PIXELS_PER_FRAME);
        assert!(pane.viewer.coverage.full > 0);
        assert_eq!(pane.viewer.coverage.preview, 0);
        assert_eq!(pane.viewer.coverage.blank, 0);
    }

    /// 先頭ページで先読みの鮮明版だけが届いた次ページへ移した状態を作る。
    fn scrolled_to_prefetched_page() -> (Pane, usize) {
        let mut pane = Pane::new();
        let initial_visible: Vec<_> = pane
            .viewer
            .layout
            .visible(0..pane.area.y as usize)
            .collect();
        let next = *initial_visible.last().unwrap() + 1;
        // rank 3までの依頼（表示中と先読みの鮮明版）だけを届けると、次ページはpreviewなしのfullのみになる。
        let jobs: Vec<_> = pane
            .wanted
            .iter()
            .filter(|(rank, _)| *rank <= 3)
            .map(|(_, job)| *job)
            .collect();
        assert!(
            jobs.iter()
                .any(|job| job.page == next && job.width > PREVIEW_WIDTH)
        );
        for job in jobs {
            pane.viewer
                .rendered(job, vec![ColorImage::filled([8, 8], Color32::WHITE)]);
        }
        pane.frame_with_budget(Vec::new(), UPLOAD_PIXELS_PER_FRAME);
        assert!(pane.viewer.pages[next].full.is_some());
        assert!(pane.viewer.pages[next].preview.is_none());
        assert!(
            !pane
                .wanted
                .iter()
                .any(|(_, job)| job.page == next && job.width == PREVIEW_WIDTH)
        );

        let top = pane.viewer.layout.page(next).start as f32;
        pane.viewer.scroll_to = Some(Vec2::new(0.0, top));
        pane.frame_with_budget(Vec::new(), UPLOAD_PIXELS_PER_FRAME);
        let visible: Vec<_> = pane
            .viewer
            .layout
            .visible(pane.viewer.offset.y as usize..(pane.viewer.offset.y + pane.area.y) as usize)
            .collect();
        assert_eq!(visible, [next]);
        (pane, next)
    }

    #[test]
    fn 先読みした鮮明版だけの次ページへ移っても低解像度版を補充して裏から白紙なしで戻る() {
        let (mut pane, next) = scrolled_to_prefetched_page();
        let preview_job = pane
            .wanted
            .iter()
            .find(|(rank, job)| {
                *rank == 4 && job.page == next && job.width == PREVIEW_WIDTH && job.region.is_none()
            })
            .map(|(_, job)| *job)
            .expect("鮮明版のみの表示中ページにrank 4で低解像度版の補充依頼が出る");

        pane.viewer.rendered(
            preview_job,
            vec![ColorImage::filled([4, 4], Color32::WHITE)],
        );
        pane.frame_with_budget(Vec::new(), UPLOAD_PIXELS_PER_FRAME);
        assert!(pane.viewer.pages[next].preview.is_some());

        pane.viewer.hide(1.0);
        assert!(pane.viewer.pages[next].full.is_none());
        assert!(pane.viewer.pages[next].preview.is_some());

        pane.frame(Vec::new());
        assert!(pane.viewer.coverage.preview > 0);
        assert_eq!(pane.viewer.coverage.blank, 0);
    }

    #[test]
    fn 低解像度版が届く前に裏へ回っても表示中の鮮明版を残して復帰時の白紙を防ぐ() {
        let (mut pane, next) = scrolled_to_prefetched_page();
        let width = pane.viewer.layout.width;
        pane.viewer.pages[next + 1].full = Some(Picture {
            width,
            region: None,
            stale: false,
            strips: Vec::new(),
        });
        assert!(pane.viewer.pages[next].preview.is_none());

        // 低解像度版の到着前に裏へ回ったときは、表示中ページだけ鮮明版を残し、非表示ページは捨てる。
        pane.viewer.hide(1.0);
        assert!(pane.viewer.pages[next].full.is_some());
        assert!(pane.viewer.pages[next + 1].full.is_none());

        // 表に戻した初回フレームも白紙にならず、その後に低解像度版が届いたら次の裏移動では鮮明版を捨てられる。
        pane.frame(Vec::new());
        assert!(pane.viewer.coverage.full > 0);
        assert_eq!(pane.viewer.coverage.blank, 0);

        let preview_job = pane
            .wanted
            .iter()
            .find(|(rank, job)| *rank == 4 && job.page == next && job.width == PREVIEW_WIDTH)
            .map(|(_, job)| *job)
            .expect("表に戻った後も低解像度版の補充依頼が出る");
        pane.viewer.rendered(
            preview_job,
            vec![ColorImage::filled([4, 4], Color32::WHITE)],
        );
        pane.frame_with_budget(Vec::new(), UPLOAD_PIXELS_PER_FRAME);
        pane.viewer.hide(1.0);
        assert!(pane.viewer.pages[next].full.is_none());
        assert!(pane.viewer.pages[next].preview.is_some());
    }
}
