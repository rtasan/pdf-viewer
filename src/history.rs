//! 開いたことのあるPDFの記録。最後に開いた日時と、見ていた場所をJSONに残す。

use std::{
    collections::BTreeSet,
    env, fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{layout::Anchor, panes::Saved};

const FILE: &str = "history.json";
/// 変わってから保存するまでの時間。スクロール中に書き続けないようにまとめる。
const SAVE_DELAY: Duration = Duration::from_secs(3);
/// ウイルス対策ソフトなどが一時的に開いていて、読み書きできないときに試し直す回数と間隔。
const RETRIES: usize = 5;
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// ページの大きさの、区画への合わせ方。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit {
    Width,
    /// 1ページ全体が入るようにする。
    Page,
}

impl Fit {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "Width" => Some(Self::Width),
            "Page" => Some(Self::Page),
            _ => None,
        }
    }
}

/// 見ていた場所と倍率。画面の大きさが変わっても使えるように、ページを基準にする。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    /// 区画の上端に見えている場所。
    #[serde(flatten)]
    pub top: Anchor,
    /// 区画の左端に見えている場所。ページの左端が0、右端が1。
    pub left: f32,
    /// ページの幅（ポイント）。`None`なら`fit`のとおりに合わせる。
    pub width: Option<f32>,
    /// 合わせ方。`None`なら、普通の表示では幅、スライド表示では1枚の全体に合わせる。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_fit"
    )]
    pub fit: Option<Fit>,
}

impl Spot {
    fn is_finite(self) -> bool {
        self.top.part.is_finite()
            && self.top.gap.is_finite()
            && self.left.is_finite()
            && self.width.is_none_or(f32::is_finite)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Entry {
    path: String,
    /// 最後に開いた日時（1970年からの秒数）。
    opened: u64,
    place: Option<Spot>,
    /// ピン留めした順の番号。`None`ならピン留めしていない。
    pinned: Option<u32>,
    /// スライド表示にするか。`None`なら、ページの形で決める。
    slides: Option<bool>,
}

/// 開いていたタブ。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub path: String,
    pub place: Option<Spot>,
}

pub type Session = Saved<Tab>;

#[derive(Serialize)]
struct Settings {
    /// 前回のタブと分割を復元するか。
    restore: bool,
    /// リンクに触れたら、参照先を小窓に出すか。
    peek: bool,
    /// 参照用区画に出した参照先を、押したリンクと線でつなぐか。
    tie: bool,
    /// リンクを枠で囲むか。
    frame: bool,
    /// スクロールバーに乗せたら、ページの縮小版を出すか。
    overview: bool,
    /// 縮小版の列の幅（ポイント）。
    overview_width: f32,
    sidebar: SidebarState,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            restore: true,
            peek: true,
            tie: true,
            frame: false,
            overview: true,
            overview_width: crate::overview::WIDTH,
            sidebar: SidebarState::default(),
        }
    }
}

/// サイドバーに出す一覧。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Page {
    #[default]
    History,
    Folder,
    Outline,
}

impl Page {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "History" => Some(Self::History),
            "Folder" => Some(Self::Folder),
            "Outline" => Some(Self::Outline),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarState {
    pub shown: bool,
    /// 幅（ポイント）。
    pub width: f32,
    #[serde(deserialize_with = "deserialize_page")]
    pub page: Page,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            shown: true,
            width: 240.0,
            page: Page::History,
        }
    }
}

/// 項目が足りない古い記録も、そのまま読める。
#[derive(Default, Serialize)]
struct Record {
    settings: Settings,
    /// 開いていたタブと分割。
    session: Option<Session>,
    /// サイドバーでたたんだフォルダ。小文字にそろえる。
    collapsed: BTreeSet<String>,
    /// サイドバーで開いているフォルダ。
    folder: Option<String>,
    /// 最後に開いた順。
    files: Vec<Entry>,
}

impl Record {
    /// JSONの値から項目ごとに読む。トップレベルがオブジェクトでなければ`None`。
    fn from_value(value: &Value) -> Option<(Self, bool)> {
        let map = value.as_object()?;
        let mut dropped = false;
        let settings = match map.get("settings") {
            None => Settings::default(),
            Some(value) => settings_from_value(value, &mut dropped),
        };
        let session = match map.get("session") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let (parsed, part_dropped) = Session::from_value(value, tab_from_value);
                dropped |= part_dropped;
                parsed
            }
        };
        let collapsed = match map.get("collapsed") {
            None => BTreeSet::new(),
            Some(Value::Array(items)) => {
                let mut set = BTreeSet::new();
                for item in items {
                    if let Some(folder) = item.as_str() {
                        set.insert(folder.to_owned());
                    } else {
                        dropped = true;
                    }
                }
                set
            }
            Some(_) => {
                dropped = true;
                BTreeSet::new()
            }
        };
        let folder = match map.get("folder") {
            None | Some(Value::Null) => None,
            Some(Value::String(folder)) => Some(folder.clone()),
            Some(_) => {
                dropped = true;
                None
            }
        };
        let files = match map.get("files") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                let mut entries = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(entry) = entry_from_value(item, &mut dropped) {
                        entries.push(entry);
                    } else {
                        dropped = true;
                    }
                }
                entries
            }
            Some(_) => {
                dropped = true;
                Vec::new()
            }
        };
        Some((
            Self {
                settings,
                session,
                collapsed,
                folder,
                files,
            },
            dropped,
        ))
    }

    /// 有限でない数を書き出さないように、書き出し前に直す。
    fn sanitize(&mut self) {
        if !self.settings.overview_width.is_finite() {
            self.settings.overview_width = crate::overview::WIDTH;
        }
        if !self.settings.sidebar.width.is_finite() {
            self.settings.sidebar.width = SidebarState::default().width;
        }
        for entry in &mut self.files {
            if entry.place.is_some_and(|place| !place.is_finite()) {
                entry.place = None;
            }
        }
        if let Some(session) = &mut self.session {
            session.sanitize(|tab| {
                if tab.place.is_some_and(|place| !place.is_finite()) {
                    tab.place = None;
                }
            });
        }
    }
}

fn finite_f32(value: &Value) -> Option<f32> {
    let number = value.as_f64()? as f32;
    number.is_finite().then_some(number)
}

fn read_bool(map: &Map<String, Value>, key: &str, default: bool, dropped: &mut bool) -> bool {
    match map.get(key) {
        None => default,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            *dropped = true;
            default
        }
    }
}

fn read_f32(map: &Map<String, Value>, key: &str, default: f32, dropped: &mut bool) -> f32 {
    match map.get(key) {
        None => default,
        Some(value) => match finite_f32(value) {
            Some(number) => number,
            None => {
                *dropped = true;
                default
            }
        },
    }
}

fn page_from_value(value: &Value, dropped: &mut bool) -> Page {
    match value.as_str().and_then(Page::from_name) {
        Some(page) => page,
        None => {
            *dropped = true;
            Page::default()
        }
    }
}

fn sidebar_from_value(value: &Value, dropped: &mut bool) -> SidebarState {
    let default = SidebarState::default();
    let Some(map) = value.as_object() else {
        *dropped = true;
        return default;
    };
    let page = match map.get("page") {
        None => default.page,
        Some(value) => page_from_value(value, dropped),
    };
    SidebarState {
        shown: read_bool(map, "shown", default.shown, dropped),
        width: read_f32(map, "width", default.width, dropped),
        page,
    }
}

fn settings_from_value(value: &Value, dropped: &mut bool) -> Settings {
    let default = Settings::default();
    let Some(map) = value.as_object() else {
        *dropped = true;
        return default;
    };
    let sidebar = match map.get("sidebar") {
        None => default.sidebar,
        Some(value) => sidebar_from_value(value, dropped),
    };
    Settings {
        restore: read_bool(map, "restore", default.restore, dropped),
        peek: read_bool(map, "peek", default.peek, dropped),
        tie: read_bool(map, "tie", default.tie, dropped),
        frame: read_bool(map, "frame", default.frame, dropped),
        overview: read_bool(map, "overview", default.overview, dropped),
        overview_width: read_f32(map, "overview_width", default.overview_width, dropped),
        sidebar,
    }
}

fn spot_from_value(value: &Value, dropped: &mut bool) -> Option<Spot> {
    let map = value.as_object()?;
    let page = map
        .get("page")?
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())?;
    let part = finite_f32(map.get("part")?)?;
    let gap = finite_f32(map.get("gap")?)?;
    let left = finite_f32(map.get("left")?)?;
    let width = match map.get("width") {
        None | Some(Value::Null) => None,
        Some(value) => Some(finite_f32(value)?),
    };
    let fit = match map.get("fit") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_str().and_then(Fit::from_name) {
            Some(fit) => Some(fit),
            None => {
                *dropped = true;
                None
            }
        },
    };
    Some(Spot {
        top: Anchor { page, part, gap },
        left,
        width,
        fit,
    })
}

fn entry_from_value(value: &Value, dropped: &mut bool) -> Option<Entry> {
    let map = value.as_object()?;
    let path = map.get("path")?.as_str()?.to_owned();
    let opened = map.get("opened")?.as_u64()?;
    let place = match map.get("place") {
        None | Some(Value::Null) => None,
        Some(value) => Some(spot_from_value(value, dropped)?),
    };
    let pinned = match map.get("pinned") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().and_then(|n| u32::try_from(n).ok())?),
    };
    let slides = match map.get("slides") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_bool()?),
    };
    Some(Entry {
        path,
        opened,
        place,
        pinned,
        slides,
    })
}

fn tab_from_value(value: &Value, dropped: &mut bool) -> Option<Tab> {
    let map = value.as_object()?;
    let path = map.get("path")?.as_str()?.to_owned();
    let place = match map.get("place") {
        None | Some(Value::Null) => None,
        Some(value) => Some(spot_from_value(value, dropped)?),
    };
    Some(Tab { path, place })
}

fn deserialize_fit<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Fit>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(Value::as_str)
        .and_then(Fit::from_name))
}

fn deserialize_page<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Page, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(Page::from_name).unwrap_or_default())
}

/// 保存先。書き込みで画面を止めないように、別スレッドで書く。
struct Store {
    sender: Sender<Vec<u8>>,
    writer: JoinHandle<()>,
}

/// `Default`は、何も読まず保存もしない。
#[derive(Default)]
pub struct History {
    record: Record,
    /// `files`の並び、ピン留め、たたんだフォルダが変わるたびに増える。
    revision: u64,
    store: Option<Store>,
    /// まだ保存していない変更を、保存する時刻。
    due: Option<Instant>,
}

/// ユーザーごとの保存先。開発中のビルドは、普段使う方と混ざらないように分ける。
///
/// `PDF_VIEWER_DATA`があれば、そこを使う。動作確認で本物の記録に触らないため。
pub fn folder() -> Option<PathBuf> {
    if let Some(folder) = env::var_os("PDF_VIEWER_DATA") {
        return Some(folder.into());
    }
    let name = if cfg!(debug_assertions) {
        "pdf-viewer-debug"
    } else {
        "pdf-viewer"
    };
    env::var_os("APPDATA").map(|folder| Path::new(&folder).join(name))
}

impl History {
    /// 読めない記録は別名で残し、空の状態で始める。一部だけ読めないときは、元の写しを残して残りを使う。
    pub fn load(folder: &Path) -> Self {
        let file = folder.join(FILE);
        let bytes = retry(|| match fs::read(&file) {
            // 初めての起動では、待たずに始める。
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        });
        let loaded = match bytes {
            Ok(Some(bytes)) => {
                let parsed = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|value| Record::from_value(&value));
                parsed.map(|(record, dropped)| (record, dropped.then_some(bytes)))
            }
            Ok(None) => Some((Record::default(), None)),
            Err(_) => None,
        };
        let Some((record, dropped)) = loaded else {
            let broken = folder.join(format!("history-broken-{}.json", now()));
            // 残せないなら、上書きして消さないように保存をやめる。
            let kept = fs::rename(&file, broken).is_ok();
            return Self {
                store: kept.then(|| Store::new(file)),
                ..Self::default()
            };
        };
        let kept = match dropped {
            Some(bytes) => keep_copy(folder, &bytes),
            None => true,
        };
        Self {
            record,
            store: kept.then(|| Store::new(file)),
            ..Self::default()
        }
    }

    fn find(&self, path: &Path) -> Option<usize> {
        // UTF-8にできない名前はJSONに書けないので、覚えない。
        let path = path.to_str()?;
        let mut files = self.record.files.iter();
        files.position(|entry| entry.path.eq_ignore_ascii_case(path))
    }

    /// 開いたことを記録する。
    pub fn opened(&mut self, path: &Path) {
        let Some(name) = path.to_str() else {
            return;
        };
        let old = self.find(path).map(|index| self.record.files.remove(index));
        let entry = Entry {
            path: name.to_owned(),
            opened: now(),
            place: old.as_ref().and_then(|entry| entry.place),
            pinned: old.as_ref().and_then(|entry| entry.pinned),
            slides: old.and_then(|entry| entry.slides),
        };
        self.record.files.insert(0, entry);
        self.files_changed();
    }

    /// 最後に見ていた場所。
    pub fn place(&self, path: &Path) -> Option<Spot> {
        self.record.files[self.find(path)?].place
    }

    pub fn set_place(&mut self, path: &Path, place: Spot) {
        if !place.is_finite() {
            return;
        }
        if let Some(index) = self.find(path)
            && self.record.files[index].place != Some(place)
        {
            self.record.files[index].place = Some(place);
            self.changed();
        }
    }

    /// スライド表示にするか。決めていなければ`None`。
    pub fn slides(&self, path: &Path) -> Option<bool> {
        self.record.files[self.find(path)?].slides
    }

    pub fn set_slides(&mut self, path: &Path, slides: bool) {
        if let Some(index) = self.find(path) {
            self.record.files[index].slides = Some(slides);
            self.changed();
        }
    }

    /// 開いたことのあるPDFの場所を、新しい順に返す。
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.record.files.iter().map(|entry| entry.path.as_str())
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn sidebar(&self) -> SidebarState {
        self.record.settings.sidebar
    }

    pub fn set_sidebar(&mut self, mut sidebar: SidebarState) {
        if !sidebar.width.is_finite() {
            sidebar.width = self.record.settings.sidebar.width;
            if !sidebar.width.is_finite() {
                sidebar.width = SidebarState::default().width;
            }
        }
        if self.record.settings.sidebar != sidebar {
            self.record.settings.sidebar = sidebar;
            self.changed();
        }
    }

    /// ピン留めしたPDFの場所を、ピン留めした順に返す。
    pub fn pinned(&self) -> Vec<&str> {
        let files = self.record.files.iter();
        let mut pinned: Vec<_> = files
            .filter_map(|entry| Some((entry.pinned?, entry.path.as_str())))
            .collect();
        pinned.sort_unstable();
        pinned.into_iter().map(|(_, path)| path).collect()
    }

    pub fn set_pinned(&mut self, path: &Path, pinned: bool) {
        let numbers = self.record.files.iter().filter_map(|entry| entry.pinned);
        let next = numbers.max().map_or(0, |last| last.saturating_add(1));
        if let Some(index) = self.find(path) {
            self.record.files[index].pinned = pinned.then_some(next);
            self.files_changed();
        }
    }

    /// 履歴から消す。PDFのファイルには触らない。
    pub fn remove(&mut self, path: &Path) {
        if let Some(index) = self.find(path) {
            self.record.files.remove(index);
            self.files_changed();
        }
    }

    pub fn is_collapsed(&self, folder: &str) -> bool {
        let collapsed = &self.record.collapsed;
        !collapsed.is_empty() && collapsed.contains(&folder.to_ascii_lowercase())
    }

    /// サイドバーで、フォルダをたたむか広げる。
    pub fn toggle_collapsed(&mut self, folder: &str) {
        let folder = folder.to_ascii_lowercase();
        if !self.record.collapsed.remove(&folder) {
            self.record.collapsed.insert(folder);
        }
        self.files_changed();
    }

    /// サイドバーで開いているフォルダ。
    pub fn folder(&self) -> Option<&str> {
        self.record.folder.as_deref()
    }

    /// `None`なら閉じる。UTF-8にできない名前は記録できないので、開かない。
    pub fn set_folder(&mut self, folder: Option<&Path>) {
        let name = folder.and_then(Path::to_str).map(str::to_owned);
        if folder.is_some() == name.is_some() && self.record.folder != name {
            self.record.folder = name;
            self.changed();
        }
    }

    fn files_changed(&mut self) {
        self.revision += 1;
        self.changed();
    }

    /// 前回のタブと分割を復元するか。
    pub fn restores(&self) -> bool {
        self.record.settings.restore
    }

    pub fn set_restores(&mut self, restore: bool) {
        if self.record.settings.restore != restore {
            self.record.settings.restore = restore;
            self.changed();
        }
    }

    /// リンクに触れたら、参照先を小窓に出すか。
    pub fn peeks(&self) -> bool {
        self.record.settings.peek
    }

    pub fn set_peeks(&mut self, peek: bool) {
        if self.record.settings.peek != peek {
            self.record.settings.peek = peek;
            self.changed();
        }
    }

    /// 参照用区画に出した参照先を、押したリンクと線でつなぐか。
    pub fn ties(&self) -> bool {
        self.record.settings.tie
    }

    /// リンクを枠で囲むか。
    pub fn frames(&self) -> bool {
        self.record.settings.frame
    }

    pub fn set_frames(&mut self, frame: bool) {
        if self.record.settings.frame != frame {
            self.record.settings.frame = frame;
            self.changed();
        }
    }

    /// スクロールバーに乗せたら、ページの縮小版を出すか。
    pub fn overviews(&self) -> bool {
        self.record.settings.overview
    }

    pub fn set_overviews(&mut self, overview: bool) {
        if self.record.settings.overview != overview {
            self.record.settings.overview = overview;
            self.changed();
        }
    }

    /// 縮小版の列の幅。
    pub fn overview_width(&self) -> f32 {
        self.record.settings.overview_width
    }

    pub fn set_overview_width(&mut self, width: f32) {
        if !width.is_finite() {
            return;
        }
        if self.record.settings.overview_width != width {
            self.record.settings.overview_width = width;
            self.changed();
        }
    }

    pub fn set_ties(&mut self, tie: bool) {
        if self.record.settings.tie != tie {
            self.record.settings.tie = tie;
            self.changed();
        }
    }

    /// 前回のタブと分割。復元しない設定なら`None`。
    pub fn session(&self) -> Option<Session> {
        let restore = self.record.settings.restore;
        self.record.session.clone().filter(|_| restore)
    }

    pub fn set_session(&mut self, mut session: Session) {
        session.sanitize(|tab| {
            if tab.place.is_some_and(|place| !place.is_finite()) {
                tab.place = None;
            }
        });
        if self.record.session.as_ref() != Some(&session) {
            self.record.session = Some(session);
            self.changed();
        }
    }

    fn changed(&mut self) {
        if self.store.is_some() && self.due.is_none() {
            self.due = Some(Instant::now() + SAVE_DELAY);
        }
    }

    /// 時間が来ていたら保存する。まだなら、残りの時間を返す。
    pub fn save_if_due(&mut self) -> Option<Duration> {
        let left = self.due?.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.save();
            return None;
        }
        Some(left)
    }

    fn save(&mut self) {
        self.due = None;
        self.record.sanitize();
        if let Some(store) = &self.store
            && let Ok(bytes) = serde_json::to_vec_pretty(&self.record)
        {
            // 書く側が異常終了していても、表示は続ける。
            _ = store.sender.send(bytes);
        }
    }

    /// 残りの変更を保存し、書き終わるまで待つ。
    pub fn finish(&mut self) {
        if self.due.is_some() {
            self.save();
        }
        if let Some(store) = self.store.take() {
            drop(store.sender);
            _ = store.writer.join();
        }
    }
}

impl Store {
    fn new(file: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel::<Vec<u8>>();
        let writer = thread::spawn(move || {
            while let Ok(mut bytes) = receiver.recv() {
                // 溜まっていたら、いちばん新しいものだけを書く。
                while let Ok(newer) = receiver.try_recv() {
                    bytes = newer;
                }
                if let Err(error) = write(&file, &bytes) {
                    eprintln!("履歴を保存できません: {error}");
                }
            }
        });
        Self { sender, writer }
    }
}

/// 別名で書いてから置き換える。途中で落ちても、前の記録が残る。
fn write(file: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = file.with_extension("json.new");
    let mut output = fs::File::create(&new)?;
    output.write_all(bytes)?;
    output.sync_all()?;
    drop(output);
    retry(|| fs::rename(&new, file))
}

/// 失敗したら、少し待って試し直す。
fn retry<T>(mut run: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut result = run();
    for _ in 0..RETRIES {
        if result.is_ok() {
            break;
        }
        thread::sleep(RETRY_INTERVAL);
        result = run();
    }
    result
}

/// 元の記録の写しを残す。同じ内容の写しがすでにあれば重ねて作らない。
fn keep_copy(folder: &Path, bytes: &[u8]) -> bool {
    if has_same_copy(folder, bytes) {
        return true;
    }
    let timestamp = now();
    for suffix in 0u32..1000 {
        let name = if suffix == 0 {
            format!("history-broken-{timestamp}.json")
        } else {
            format!("history-broken-{timestamp}-{suffix}.json")
        };
        let path = folder.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let ok = file.write_all(bytes).and_then(|()| file.sync_all()).is_ok();
                drop(file);
                if !ok {
                    _ = fs::remove_file(&path);
                }
                return ok;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return false,
        }
    }
    false
}

fn has_same_copy(folder: &Path, bytes: &[u8]) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    let expected = bytes.len() as u64;
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        name.starts_with("history-broken-")
            && name.ends_with(".json")
            && entry.metadata().is_ok_and(|meta| meta.len() == expected)
            && fs::read(entry.path()).is_ok_and(|other| other == bytes)
    })
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    /// テストごとの空のフォルダ。終わったら消す。
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let name = format!("pdf-viewer-history-{}-{test}", std::process::id());
            let folder = env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(&self.0).unwrap();
            let name = |entry: io::Result<fs::DirEntry>| entry.unwrap().file_name();
            let mut names: Vec<_> = entries
                .map(|entry| name(entry).into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    fn place(page: usize) -> Spot {
        Spot {
            top: Anchor {
                page,
                part: 0.3,
                gap: 0.0,
            },
            left: -0.125,
            width: Some(1234.5),
            fit: None,
        }
    }

    #[test]
    fn 保存した場所を次の起動で読める() {
        let folder = Folder::new("roundtrip");
        let (a, b) = (Path::new(r"C:\資料\論文 1.pdf"), Path::new(r"C:\b.pdf"));
        let mut history = History::load(&folder.0);
        assert_eq!(history.place(a), None);
        history.opened(a);
        history.set_place(a, place(3));
        history.opened(b);
        history.finish();
        assert_eq!(folder.files(), [FILE]);

        let mut history = History::load(&folder.0);
        assert_eq!(history.place(a), Some(place(3)));
        assert_eq!(history.place(b), None);
        assert_eq!(history.record.files[0].path, r"C:\b.pdf");
        // もう一度開くと先頭に来て、場所は残る。Windowsなので大文字と小文字は区別しない。
        history.opened(Path::new(r"c:\資料\論文 1.PDF"));
        assert_eq!(history.record.files.len(), 2);
        assert_eq!(history.place(a), Some(place(3)));
        assert_eq!(history.find(a), Some(0));
    }

    #[test]
    fn 読めない記録は別名で残して空で始める() {
        let folder = Folder::new("broken");
        fs::write(folder.0.join(FILE), "{\"files\": [{\"pa").unwrap();
        let mut history = History::load(&folder.0);
        assert!(history.record.files.is_empty());
        history.opened(Path::new("a.pdf"));
        history.finish();
        let files = folder.files();
        assert_eq!(files.len(), 2, "{files:?}");
        let kept = fs::read_to_string(folder.0.join(&files[0])).unwrap();
        assert_eq!(kept, "{\"files\": [{\"pa");
        assert_eq!(History::load(&folder.0).record.files.len(), 1);
    }

    /// 1件だけ記録したフォルダと、ほかのソフトの代わりに記録を占有するハンドル。
    fn occupied(test: &str) -> (Folder, fs::File) {
        let folder = Folder::new(test);
        let mut history = History::load(&folder.0);
        history.opened(Path::new("a.pdf"));
        history.finish();
        let mut options = fs::OpenOptions::new();
        let holder = options.read(true).share_mode(0);
        let holder = holder.open(folder.0.join(FILE)).unwrap();
        (folder, holder)
    }

    #[test]
    fn 記録が一時的に占有されていても読める() {
        let (folder, holder) = occupied("busy");
        let release = thread::spawn(move || {
            thread::sleep(RETRY_INTERVAL * 2);
            drop(holder);
        });
        let history = History::load(&folder.0);
        release.join().unwrap();
        assert_eq!(history.files().collect::<Vec<_>>(), ["a.pdf"]);
        assert_eq!(folder.files(), [FILE]);
    }

    #[test]
    fn 記録が占有され続けたら元の記録に触らず空で始める() {
        let (folder, holder) = occupied("held");
        let began = Instant::now();
        let mut history = History::load(&folder.0);
        let took = began.elapsed();
        // 待つのは約0.25秒。混んだPCでも失敗しないように、余裕を持たせる。
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert_eq!(history.files().count(), 0);
        history.opened(Path::new("b.pdf"));
        history.finish();
        drop(holder);
        assert_eq!(folder.files(), [FILE]);
        let history = History::load(&folder.0);
        assert_eq!(history.files().collect::<Vec<_>>(), ["a.pdf"]);
    }

    #[test]
    fn 記録がなければ待たずに空で始める() {
        let folder = Folder::new("none");
        let began = Instant::now();
        let history = History::load(&folder.0);
        let took = began.elapsed();
        assert!(took < RETRY_INTERVAL * RETRIES as u32, "{took:?}");
        assert_eq!(history.files().count(), 0);
        assert!(history.store.is_some());
    }

    #[test]
    fn 書きかけで落ちても前の記録が残る() {
        let folder = Folder::new("crash");
        let mut history = History::load(&folder.0);
        history.opened(Path::new("a.pdf"));
        history.finish();
        fs::write(folder.0.join("history.json.new"), "{\"fil").unwrap();
        let mut history = History::load(&folder.0);
        assert_eq!(history.record.files.len(), 1);
        history.opened(Path::new("b.pdf"));
        history.finish();
        assert_eq!(folder.files(), [FILE]);
        assert_eq!(History::load(&folder.0).record.files.len(), 2);
    }

    #[test]
    fn 変わったときだけ少し待ってから保存する() {
        let folder = Folder::new("due");
        let mut history = History::load(&folder.0);
        assert_eq!(history.save_if_due(), None);
        history.opened(Path::new("a.pdf"));
        history.set_place(Path::new("a.pdf"), place(1));
        assert!(history.save_if_due().is_some());
        history.due = Some(Instant::now());
        assert_eq!(history.save_if_due(), None);
        assert_eq!(history.due, None);
        // 同じ場所なら、保存し直さない。
        history.set_place(Path::new("a.pdf"), place(1));
        assert_eq!(history.save_if_due(), None);
        history.finish();
        assert_eq!(folder.files(), [FILE]);
    }

    #[test]
    fn 復元の設定がオフなら前回の並びを返さない() {
        let folder = Folder::new("setting");
        let file = folder.0.join(FILE);
        // 前の版の記録には、設定も並びもない。
        fs::write(&file, r#"{"files": []}"#).unwrap();
        let mut history = History::load(&folder.0);
        assert!(history.record.settings.restore);
        assert!(history.session().is_none());
        let (mut panes, _) = crate::panes::Panes::restore::<Tab>(
            serde_json::from_str(r#"{"root":{"group":{"tabs":[],"recent":[]}},"recent":[0]}"#)
                .unwrap(),
        );
        let tab = panes.new_id();
        panes.open(tab, panes.focused());
        let session = panes.save(|_| {
            Some(Tab {
                path: "a.pdf".to_owned(),
                place: Some(place(2)),
            })
        });
        history.set_session(session.clone());
        history.finish();
        assert_eq!(History::load(&folder.0).session(), Some(session));

        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"restore\": true"), "{text}");
        fs::write(
            &file,
            text.replace("\"restore\": true", "\"restore\": false"),
        )
        .unwrap();
        assert!(History::load(&folder.0).session().is_none());
    }

    #[test]
    fn ピン留めは開き直しても残り削除すると消える() {
        let folder = Folder::new("pin");
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(Path::new);
        let mut history = History::load(&folder.0);
        for path in [a, b, c] {
            history.opened(path);
        }
        history.set_pinned(b, true);
        history.set_pinned(a, true);
        history.opened(b);
        history.finish();

        let mut history = History::load(&folder.0);
        assert_eq!(history.pinned(), ["b.pdf", "a.pdf"]);
        assert_eq!(
            history.files().collect::<Vec<_>>(),
            ["b.pdf", "c.pdf", "a.pdf"]
        );
        history.set_pinned(b, false);
        assert_eq!(history.pinned(), ["a.pdf"]);
        history.remove(a);
        assert!(history.pinned().is_empty());
        history.set_restores(false);
        assert!(history.peeks() && history.ties() && !history.frames());
        history.set_peeks(false);
        history.set_ties(false);
        history.set_frames(true);
        assert!(history.overviews());
        history.set_overviews(false);
        history.set_overview_width(160.0);
        history.toggle_collapsed(r"C:\資料\Out");
        history.finish();

        let history = History::load(&folder.0);
        assert_eq!(history.files().collect::<Vec<_>>(), ["b.pdf", "c.pdf"]);
        assert!(!history.restores() && !history.peeks() && !history.ties());
        assert!(history.frames() && !history.overviews());
        assert_eq!(history.overview_width(), 160.0);
        assert!(history.is_collapsed(r"c:\資料\out"));
    }

    #[test]
    fn 測定用では何も残さない() {
        let mut history = History::default();
        history.opened(Path::new("a.pdf"));
        assert_eq!(history.save_if_due(), None);
        history.finish();
    }

    #[test]
    fn 読めないpdfの記録だけを捨てて残りと写しを残す() {
        let folder = Folder::new("partial-files");
        let raw = r#"{
            "settings": {"restore": false, "overview_width": 150.0},
            "collapsed": ["c:\\ok"],
            "folder": "C:\\docs",
            "files": [
                {"path": "a.pdf", "opened": 10, "place": {"page": 1, "part": 0.25, "gap": 0.0, "left": 0.0, "width": 800.0}},
                {"path": "broken-place.pdf", "opened": 20, "place": {"page": 0, "part": null, "gap": 0.0, "left": 0.0, "width": null}},
                {"path": "broken-opened.pdf", "opened": "bad", "place": null},
                123,
                {"path": "b.pdf", "opened": 30, "place": null, "pinned": 0, "slides": true}
            ]
        }"#;
        fs::write(folder.0.join(FILE), raw).unwrap();

        let history = History::load(&folder.0);
        assert_eq!(history.files().collect::<Vec<_>>(), ["a.pdf", "b.pdf"]);
        assert_eq!(history.place(Path::new("a.pdf")).unwrap().top.page, 1);
        assert_eq!(history.pinned(), ["b.pdf"]);
        assert_eq!(history.slides(Path::new("b.pdf")), Some(true));
        assert!(!history.restores());
        assert_eq!(history.overview_width(), 150.0);
        assert!(history.is_collapsed(r"C:\ok"));
        assert_eq!(history.folder(), Some(r"C:\docs"));

        let files = folder.files();
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files[0].starts_with("history-broken-"), "{files:?}");
        assert_eq!(files[1], FILE);
        assert_eq!(fs::read_to_string(folder.0.join(&files[0])).unwrap(), raw);
    }

    #[test]
    fn 画面の記録の一部が壊れていても残りのタブや区画と履歴を残す() {
        // 1タブだけ壊れていて、recentの順番がずれるケース。
        let folder = Folder::new("partial-session-tab");
        let raw = r#"{
            "session": {
                "root": {
                    "group": {
                        "tabs": [
                            {"path": "bad.pdf", "place": {"page": 0, "part": 0.0, "gap": 0.0, "left": null, "width": null}},
                            {"path": "first.pdf", "place": null},
                            {"path": "second.pdf", "place": {"page": 2, "part": 0.5, "gap": 0.0, "left": 0.0, "width": null}}
                        ],
                        "recent": [2, 0, 1]
                    }
                },
                "recent": [0]
            },
            "files": [{"path": "keep.pdf", "opened": 1, "place": null}]
        }"#;
        fs::write(folder.0.join(FILE), raw).unwrap();
        let history = History::load(&folder.0);
        assert_eq!(history.files().collect::<Vec<_>>(), ["keep.pdf"]);
        let (panes, tabs) = crate::panes::Panes::restore(history.session().expect("sessionが残る"));
        assert_eq!(tabs.len(), 2);
        let paths: Vec<_> = tabs.iter().map(|(_, tab)| tab.path.as_str()).collect();
        assert_eq!(paths, ["first.pdf", "second.pdf"]);
        let active = panes.group(panes.focused()).active().unwrap();
        let active_path = tabs
            .iter()
            .find(|(id, _)| *id == active)
            .map(|(_, tab)| tab.path.as_str());
        assert_eq!(active_path, Some("second.pdf"));
        assert_eq!(folder.files().len(), 2);

        // splitのsharesにnullが混ざっていても区画とタブは残る。
        let folder = Folder::new("partial-session-shares");
        let raw = r#"{
            "session": {
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {"group": {"tabs": [{"path": "left.pdf", "place": null}], "recent": [0]}},
                            {"group": {"tabs": [{"path": "right.pdf", "place": null}], "recent": [0]}}
                        ],
                        "shares": [0.5, null]
                    }
                },
                "recent": [0, 1]
            },
            "files": [{"path": "keep.pdf", "opened": 1, "place": null}]
        }"#;
        fs::write(folder.0.join(FILE), raw).unwrap();
        let history = History::load(&folder.0);
        let (_, tabs) = crate::panes::Panes::restore(history.session().expect("sessionが残る"));
        let paths: Vec<_> = tabs.iter().map(|(_, tab)| tab.path.as_str()).collect();
        assert_eq!(paths, ["left.pdf", "right.pdf"]);
        assert_eq!(folder.files().len(), 2);

        // session全体が壊れていてもfilesとsettingsは残る。
        for bad_session in [
            r#"{"session": 123, "files": [{"path": "a.pdf", "opened": 1, "place": null}]}"#,
            r#"{"session": {"root": {"future": {}}, "recent": [0]}, "files": [{"path": "a.pdf", "opened": 1, "place": null}]}"#,
        ] {
            let folder = Folder::new("broken-session");
            fs::write(folder.0.join(FILE), bad_session).unwrap();
            let history = History::load(&folder.0);
            assert!(history.session().is_none());
            assert_eq!(history.files().collect::<Vec<_>>(), ["a.pdf"]);
            assert_eq!(folder.files().len(), 2);
        }
    }

    #[test]
    fn 設定やフォルダ一覧の一部が読めなくても残りを活かす() {
        let folder = Folder::new("partial-settings");
        let raw = r#"{
            "settings": {
                "restore": "yes",
                "peek": false,
                "tie": null,
                "frame": true,
                "overview": 1,
                "overview_width": null,
                "sidebar": {
                    "shown": false,
                    "width": "wide",
                    "page": "Outline"
                }
            },
            "collapsed": ["c:\\a", 42, null, "c:\\b"],
            "folder": 999,
            "files": [{"path": "a.pdf", "opened": 1, "place": null}]
        }"#;
        fs::write(folder.0.join(FILE), raw).unwrap();

        let history = History::load(&folder.0);
        assert!(history.restores());
        assert!(!history.peeks());
        assert!(history.ties());
        assert!(history.frames());
        assert!(history.overviews());
        assert_eq!(history.overview_width(), crate::overview::WIDTH);
        assert_eq!(
            history.sidebar(),
            SidebarState {
                shown: false,
                width: SidebarState::default().width,
                page: Page::Outline,
            }
        );
        assert!(history.is_collapsed(r"C:\a"));
        assert!(history.is_collapsed(r"C:\b"));
        assert_eq!(history.folder(), None);
        assert_eq!(history.files().collect::<Vec<_>>(), ["a.pdf"]);
        assert_eq!(folder.files().len(), 2);
    }

    #[test]
    fn 知らないpageとfitの値は初期値として扱い写しを残す() {
        let folder = Folder::new("unknown-enums");
        let raw = r#"{
            "settings": {
                "sidebar": {
                    "shown": false,
                    "width": 320.0,
                    "page": "FuturePage"
                }
            },
            "session": {
                "root": {
                    "group": {
                        "tabs": [
                            {
                                "path": "a.pdf",
                                "place": {
                                    "page": 4,
                                    "part": 0.25,
                                    "gap": 1.0,
                                    "left": -0.5,
                                    "width": null,
                                    "fit": "FutureFit"
                                }
                            }
                        ],
                        "recent": [0]
                    }
                },
                "recent": [0]
            },
            "files": [
                {
                    "path": "a.pdf",
                    "opened": 100,
                    "place": {
                        "page": 2,
                        "part": 0.75,
                        "gap": 0.0,
                        "left": 0.1,
                        "width": 900.0,
                        "fit": "FutureFit"
                    }
                }
            ]
        }"#;
        fs::write(folder.0.join(FILE), raw).unwrap();

        let history = History::load(&folder.0);
        assert_eq!(
            history.sidebar(),
            SidebarState {
                shown: false,
                width: 320.0,
                page: Page::History,
            }
        );
        assert_eq!(
            history.place(Path::new("a.pdf")),
            Some(Spot {
                top: Anchor {
                    page: 2,
                    part: 0.75,
                    gap: 0.0,
                },
                left: 0.1,
                width: Some(900.0),
                fit: None,
            })
        );
        let (_, tabs) = crate::panes::Panes::restore(history.session().expect("sessionが残る"));
        assert_eq!(
            tabs[0].1.place,
            Some(Spot {
                top: Anchor {
                    page: 4,
                    part: 0.25,
                    gap: 1.0,
                },
                left: -0.5,
                width: None,
                fit: None,
            })
        );
        let files = folder.files();
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files[0].starts_with("history-broken-"), "{files:?}");
    }

    #[test]
    fn 有限でない数を書き出さず元の正常な値も壊さない() {
        let folder = Folder::new("non-finite");
        let path = Path::new("a.pdf");
        let mut history = History::load(&folder.0);
        history.opened(path);
        history.set_place(path, place(3));
        history.set_overview_width(140.0);
        history.set_sidebar(SidebarState {
            shown: false,
            width: 300.0,
            page: Page::Folder,
        });

        // それぞれにNaNと無限大を渡しても無視され、元の正常な値が残る。
        for bad in [
            Spot {
                top: Anchor {
                    page: 1,
                    part: f32::NAN,
                    gap: 0.0,
                },
                left: 0.0,
                width: None,
                fit: None,
            },
            Spot {
                top: Anchor {
                    page: 1,
                    part: 0.0,
                    gap: f32::INFINITY,
                },
                left: 0.0,
                width: None,
                fit: None,
            },
            Spot {
                top: Anchor {
                    page: 1,
                    part: 0.0,
                    gap: 0.0,
                },
                left: f32::NEG_INFINITY,
                width: None,
                fit: None,
            },
            Spot {
                top: Anchor {
                    page: 1,
                    part: 0.0,
                    gap: 0.0,
                },
                left: 0.0,
                width: Some(f32::NAN),
                fit: None,
            },
        ] {
            history.set_place(path, bad);
        }
        assert_eq!(history.place(path), Some(place(3)));

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            history.set_overview_width(bad);
            history.set_sidebar(SidebarState {
                shown: true,
                width: bad,
                page: Page::Outline,
            });
        }
        assert_eq!(history.overview_width(), 140.0);
        assert_eq!(history.sidebar().width, 300.0);
        assert_eq!(history.sidebar().page, Page::Outline);

        // sessionのタブに非有限なSpotが含まれていても、そのplaceを落として書き出す。
        let (mut panes, _) = crate::panes::Panes::restore::<Tab>(
            serde_json::from_str(r#"{"root":{"group":{"tabs":[],"recent":[]}},"recent":[0]}"#)
                .unwrap(),
        );
        let tab = panes.new_id();
        panes.open(tab, panes.focused());
        let session = panes.save(|_| {
            Some(Tab {
                path: "a.pdf".to_owned(),
                place: Some(Spot {
                    top: Anchor {
                        page: 0,
                        part: f32::NAN,
                        gap: 0.0,
                    },
                    left: 0.0,
                    width: None,
                    fit: None,
                }),
            })
        });
        history.set_session(session);
        history.finish();

        // 書き出した記録をそのまま読み戻しても、1項目も捨てず写しも作らない。
        let reloaded = History::load(&folder.0);
        assert_eq!(folder.files(), [FILE]);
        assert_eq!(reloaded.place(path), Some(place(3)));
        assert_eq!(reloaded.overview_width(), 140.0);
        assert_eq!(reloaded.sidebar().width, 300.0);
        let (_, tabs) = crate::panes::Panes::restore(reloaded.session().unwrap());
        assert_eq!(tabs[0].1.place, None);
    }

    #[test]
    fn 同じ壊れた記録を読み直しても写しを増やさない() {
        let folder = Folder::new("no-dup-copy");
        let raw = r#"{"files": [{"path": "a.pdf", "opened": 1, "place": null}, {"bad": true}]}"#;
        fs::write(folder.0.join(FILE), raw).unwrap();

        let first = History::load(&folder.0);
        assert_eq!(first.files().collect::<Vec<_>>(), ["a.pdf"]);
        let after_first = folder.files();
        assert_eq!(after_first.len(), 2, "{after_first:?}");

        let second = History::load(&folder.0);
        assert_eq!(second.files().collect::<Vec<_>>(), ["a.pdf"]);
        assert_eq!(folder.files(), after_first);
    }

    #[test]
    fn 今の版が書いた全項目を写しを作らずそのまま読める() {
        let folder = Folder::new("full-roundtrip");
        let (a, b) = (Path::new(r"C:\docs\a.pdf"), Path::new(r"C:\docs\b.pdf"));
        let mut history = History::load(&folder.0);
        history.opened(a);
        history.set_place(
            a,
            Spot {
                top: Anchor {
                    page: 5,
                    part: 0.5,
                    gap: 2.0,
                },
                left: 0.25,
                width: None,
                fit: Some(Fit::Page),
            },
        );
        history.set_pinned(a, true);
        history.set_slides(a, false);
        history.opened(b);
        history.set_place(
            b,
            Spot {
                fit: Some(Fit::Width),
                ..place(1)
            },
        );
        history.set_restores(true);
        history.set_peeks(false);
        history.set_ties(false);
        history.set_frames(true);
        history.set_overviews(false);
        history.set_overview_width(180.0);
        history.set_sidebar(SidebarState {
            shown: false,
            width: 280.0,
            page: Page::Outline,
        });
        history.toggle_collapsed(r"C:\docs");
        history.set_folder(Some(Path::new(r"C:\docs")));

        let mut panes = crate::panes::Panes::new();
        let t1 = panes.new_id();
        let t2 = panes.new_id();
        panes.open(t1, panes.focused());
        panes.open(t2, panes.focused());
        panes.move_tab_beside(t2, panes.focused(), crate::panes::Side::Right);
        let session = panes.save(|tab| {
            Some(if tab == t1 {
                Tab {
                    path: a.to_str().unwrap().to_owned(),
                    place: history.place(a),
                }
            } else {
                Tab {
                    path: b.to_str().unwrap().to_owned(),
                    place: None,
                }
            })
        });
        history.set_session(session.clone());
        history.finish();

        let reloaded = History::load(&folder.0);
        assert_eq!(folder.files(), [FILE]);
        assert_eq!(
            reloaded.files().collect::<Vec<_>>(),
            [r"C:\docs\b.pdf", r"C:\docs\a.pdf"]
        );
        assert_eq!(reloaded.place(a), history.place(a));
        assert_eq!(reloaded.place(b), history.place(b));
        assert_eq!(reloaded.pinned(), [r"C:\docs\a.pdf"]);
        assert_eq!(reloaded.slides(a), Some(false));
        assert_eq!(reloaded.slides(b), None);
        assert!(reloaded.restores() && !reloaded.peeks() && !reloaded.ties());
        assert!(reloaded.frames() && !reloaded.overviews());
        assert_eq!(reloaded.overview_width(), 180.0);
        assert_eq!(reloaded.sidebar(), history.sidebar());
        assert!(reloaded.is_collapsed(r"c:\docs"));
        assert_eq!(reloaded.folder(), Some(r"C:\docs"));
        assert_eq!(reloaded.session(), Some(session));
    }
}
