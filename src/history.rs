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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    path: String,
    /// 最後に開いた日時（1970年からの秒数）。
    opened: u64,
    place: Option<Spot>,
    /// ピン留めした順の番号。`None`ならピン留めしていない。
    #[serde(default)]
    pinned: Option<u32>,
    /// スライド表示にするか。`None`なら、ページの形で決める。
    #[serde(default)]
    slides: Option<bool>,
}

/// 開いていたタブ。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub path: String,
    pub place: Option<Spot>,
}

pub type Session = Saved<Tab>;

#[derive(Serialize, Deserialize)]
#[serde(default)]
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarState {
    pub shown: bool,
    /// 幅（ポイント）。
    pub width: f32,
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
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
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
    /// 読めない記録は別名で残し、空の状態で始める。
    pub fn load(folder: &Path) -> Self {
        let file = folder.join(FILE);
        let bytes = retry(|| match fs::read(&file) {
            // 初めての起動では、待たずに始める。
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        });
        let record = match bytes {
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).ok(),
            Ok(None) => Some(Record::default()),
            Err(_) => None,
        };
        let Some(record) = record else {
            let broken = folder.join(format!("history-broken-{}.json", now()));
            // 残せないなら、上書きして消さないように保存をやめる。
            let kept = fs::rename(&file, broken).is_ok();
            return Self {
                store: kept.then(|| Store::new(file)),
                ..Self::default()
            };
        };
        Self {
            record,
            store: Some(Store::new(file)),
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

    pub fn set_sidebar(&mut self, sidebar: SidebarState) {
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

    pub fn set_session(&mut self, session: Session) {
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
}
