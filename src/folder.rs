//! 開いたフォルダの中のPDFを、サブフォルダも含めて、画面を止めずに探す。

use std::{
    collections::VecDeque,
    fs, mem,
    os::windows::fs::MetadataExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

/// 出すPDFの上限。
pub const LIMIT: usize = 20_000;
/// 探している途中の一覧を、画面に渡す間隔。
const INTERVAL: Duration = Duration::from_millis(300);
/// 前に探すのにかかった時間の何倍が過ぎたら、調べ直してよいか。大きいフォルダを読み続けないため。
const REST: u32 = 10;

/// 一覧の1行。上から出す順に並ぶ。
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: String,
    /// 開いたフォルダのすぐ下が0。
    pub depth: usize,
    pub folder: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// 探している途中。
    Busy,
    Done,
    /// 上限まで見つけてやめた。
    Full,
    /// フォルダを開けなかった。
    Missing,
}

struct Scan {
    results: Receiver<(Vec<Item>, State)>,
    cancel: Arc<AtomicBool>,
    start: Instant,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 開いているフォルダと、見つかったPDF。
pub struct Folder {
    pub root: String,
    pub items: Vec<Item>,
    pub state: State,
    scan: Option<Scan>,
    /// 前に探し終えた時刻と、かかった時間。
    last: Option<(Instant, Duration)>,
}

impl Folder {
    pub fn new(root: &str) -> Self {
        Self {
            root: root.to_owned(),
            items: Vec::new(),
            state: State::Busy,
            scan: None,
            last: None,
        }
    }

    /// 探し始める。探している途中や、終わったばかりのときは何もしない。
    pub fn refresh(&mut self, notify: Arc<dyn Fn() + Send + Sync>) {
        let resting = |(end, took): (Instant, Duration)| end.elapsed() < took * REST;
        if self.scan.is_some() || self.last.is_some_and(resting) {
            return;
        }
        let (sender, results) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (root, canceled) = (self.root.clone(), Arc::clone(&cancel));
        thread::spawn(move || {
            let go = |items, state| {
                let sent = sender.send((items, state)).is_ok();
                notify();
                sent && !canceled.load(Ordering::Relaxed)
            };
            search(&root, LIMIT, INTERVAL, &canceled, go);
        });
        self.scan = Some(Scan {
            results,
            cancel,
            start: Instant::now(),
        });
    }

    /// 最後の一覧がまだ届いていないか。
    pub fn is_searching(&self) -> bool {
        self.scan.is_some() || self.state == State::Busy
    }

    /// 届いた結果を取り込む。一覧が変わったら`true`。
    pub fn receive(&mut self) -> bool {
        let Some(scan) = &self.scan else {
            return false;
        };
        let Some((items, state)) = scan.results.try_iter().last() else {
            return false;
        };
        if state == State::Busy {
            // 調べ直しの途中では、前の一覧を出しておく。減って見えないようにするため。
            if self.last.is_some() {
                return false;
            }
        } else {
            self.last = Some((Instant::now(), scan.start.elapsed()));
            self.scan = None;
        }
        self.state = state;
        let changed = self.items != items;
        self.items = items;
        changed
    }
}

struct Dir {
    path: String,
    parent: Option<usize>,
    depth: usize,
    folders: Vec<usize>,
    files: Vec<String>,
}

/// 浅いフォルダから順に探す。`report`には、途中と最後の一覧を渡す。`false`が返ればやめる。
fn search(
    root: &str,
    limit: usize,
    interval: Duration,
    canceled: &AtomicBool,
    report: impl Fn(Vec<Item>, State) -> bool,
) {
    let mut dirs = vec![Dir {
        path: root.to_owned(),
        parent: None,
        depth: 0,
        folders: Vec::new(),
        files: Vec::new(),
    }];
    let mut waiting = VecDeque::from([0]);
    let (mut count, mut reported, mut last) = (0, 0, Instant::now());
    while let Some(index) = waiting.pop_front() {
        let entries = match fs::read_dir(&dirs[index].path) {
            Ok(entries) => entries,
            Err(_) if index == 0 => {
                report(Vec::new(), State::Missing);
                return;
            }
            // 権限のないフォルダは飛ばす。
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if canceled.load(Ordering::Relaxed) {
                return;
            }
            let path = entry.path();
            // 記録に書けない名前は、履歴と同じく扱わない。
            let (Ok(kind), Some(text)) = (entry.file_type(), path.to_str()) else {
                continue;
            };
            // リンクの先のフォルダは、`is_dir`にならない。ぐるぐる回らないように、たどらない。
            if kind.is_dir() {
                if is_hidden(&entry) {
                    continue;
                }
                let child = dirs.len();
                dirs.push(Dir {
                    path: text.to_owned(),
                    parent: Some(index),
                    depth: dirs[index].depth + 1,
                    folders: Vec::new(),
                    files: Vec::new(),
                });
                waiting.push_back(child);
            } else if is_pdf(&path) {
                if count == limit {
                    report(arrange(dirs), State::Full);
                    return;
                }
                dirs[index].files.push(text.to_owned());
                count += 1;
            }
        }
        if count > reported && last.elapsed() >= interval {
            if !report(arrange_partly(&dirs), State::Busy) {
                return;
            }
            (reported, last) = (count, Instant::now());
        }
    }
    report(arrange(dirs), State::Done);
}

pub fn is_pdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// `.git`やごみ箱などの隠しフォルダか。
fn is_hidden(entry: &fs::DirEntry) -> bool {
    const HIDDEN: u32 = 0x2;
    entry
        .metadata()
        .is_ok_and(|data| data.file_attributes() & HIDDEN != 0)
}

fn arrange_partly(dirs: &[Dir]) -> Vec<Item> {
    let copy = dirs.iter().map(|dir| Dir {
        path: dir.path.clone(),
        files: dir.files.clone(),
        folders: Vec::new(),
        ..*dir
    });
    arrange(copy.collect())
}

/// 出す順に並べる。フォルダを先に、名前の順にする。PDFのないフォルダは省く。
fn arrange(mut dirs: Vec<Dir>) -> Vec<Item> {
    enum Step {
        Folder(usize),
        Files(usize),
    }
    // 子は必ず親より後ろにあるので、後ろから見れば、中にPDFがあるかが決まる。
    for index in (1..dirs.len()).rev() {
        let used = !dirs[index].files.is_empty() || !dirs[index].folders.is_empty();
        if let Some(parent) = dirs[index].parent.filter(|_| used) {
            dirs[parent].folders.push(index);
        }
    }
    let mut items = Vec::new();
    let mut steps = vec![Step::Folder(0)];
    while let Some(step) = steps.pop() {
        match step {
            Step::Folder(index) => {
                if index != 0 {
                    items.push(Item {
                        path: mem::take(&mut dirs[index].path),
                        depth: dirs[index].depth - 1,
                        folder: true,
                    });
                }
                steps.push(Step::Files(index));
                let mut folders = mem::take(&mut dirs[index].folders);
                folders.sort_by_cached_key(|child| order(&dirs[*child].path));
                steps.extend(folders.into_iter().rev().map(Step::Folder));
            }
            Step::Files(index) => {
                let mut files = mem::take(&mut dirs[index].files);
                files.sort_by_cached_key(|file| order(file));
                let depth = dirs[index].depth;
                items.extend(files.into_iter().map(|path| Item {
                    path,
                    depth,
                    folder: false,
                }));
            }
        }
    }
    items
}

/// 並べるための文字列。数字は大きさで比べ、「第2回」を「第10回」より前にする。
fn order(path: &str) -> String {
    let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
    let mut key = String::new();
    let mut rest = name.as_str();
    while let Some(first) = rest.chars().next() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {
            key.push(first);
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let number = rest[..digits].trim_start_matches('0');
        // 桁数を先に置くと、文字として比べても大きさの順になる。名前は255文字までなので収まる。
        key.push('0');
        key.extend(char::from_u32(number.len() as u32 + 1));
        key.push_str(number);
        rest = &rest[digits..];
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, env, path::PathBuf};

    /// 使い終わったら消える、試験用のフォルダ。
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str, files: &[&str]) -> Self {
            let root = env::temp_dir().join(format!("pdf-viewer-{name}-{}", std::process::id()));
            for file in files {
                let file = root.join(file);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "").unwrap();
            }
            Self(root)
        }

        fn root(&self) -> &str {
            self.0.to_str().unwrap()
        }

        /// 字下げで深さを表した一覧と、終わり方。
        fn search(&self, limit: usize) -> (Vec<String>, State) {
            let last = RefCell::new(None);
            let quit = AtomicBool::new(false);
            search(self.root(), limit, INTERVAL, &quit, |items, state| {
                *last.borrow_mut() = Some((items, state));
                true
            });
            let (items, state) = last.into_inner().unwrap();
            let line = |item: &Item| {
                let name = item.path.rsplit('\\').next().unwrap();
                let end = if item.folder { "/" } else { "" };
                format!("{}{name}{end}", " ".repeat(item.depth))
            };
            (items.iter().map(line).collect(), state)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn サブフォルダも含めてpdfとpdfのあるフォルダだけを並べる() {
        let files = [
            "b.pdf",
            "A.PDF",
            "memo.txt",
            "講義/第10回.pdf",
            "講義/第2回.pdf",
            "講義/資料/深い/x.pdf",
            "空/memo.txt",
        ];
        let temp = Temp::new("tree", &files);
        let expected = [
            "講義/",
            " 資料/",
            "  深い/",
            "   x.pdf",
            " 第2回.pdf",
            " 第10回.pdf",
            "A.PDF",
            "b.pdf",
        ];
        assert_eq!(
            temp.search(LIMIT),
            (expected.map(String::from).into(), State::Done)
        );
    }

    #[test]
    fn 上限で止まり浅いものから残る() {
        let temp = Temp::new("limit", &["x/y/3.pdf", "x/2.pdf", "1.pdf"]);
        let (lines, state) = temp.search(2);
        assert_eq!(state, State::Full);
        assert_eq!(lines, ["x/", " 2.pdf", "1.pdf"]);
        assert_eq!(temp.search(3).1, State::Done);
    }

    #[test]
    fn ないフォルダと隠しフォルダ() {
        let temp = Temp::new("hidden", &["隠し/a.pdf", "b.pdf"]);
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(temp.0.join("隠し"))
            .status();
        assert!(status.unwrap().success());
        assert_eq!(temp.search(LIMIT).0, ["b.pdf"]);
        let none = Temp(temp.0.join("ない"));
        assert_eq!(none.search(LIMIT), (vec![], State::Missing));
    }

    #[test]
    fn 数字は大きさの順に並ぶ() {
        let mut names = ["a10", "a9b", "a", "A009a", "b1", "a100"];
        names.sort_by_cached_key(|name| order(name));
        assert_eq!(names, ["a", "A009a", "a9b", "a10", "a100", "b1"]);
    }

    #[test]
    fn 途中の一覧を出し調べ直しで増減を反映する() {
        let temp = Temp::new("refresh", &["a/1.pdf", "2.pdf"]);
        let seen = RefCell::new(Vec::new());
        let quit = AtomicBool::new(false);
        search(temp.root(), LIMIT, Duration::ZERO, &quit, |items, state| {
            seen.borrow_mut().push((items.len(), state));
            true
        });
        let expected = [(1, State::Busy), (3, State::Busy), (3, State::Done)];
        assert_eq!(seen.into_inner(), expected);

        let mut folder = Folder::new(temp.root());
        let mut refresh = || {
            folder.last = folder.last.map(|(end, _)| (end, Duration::ZERO));
            folder.refresh(Arc::new(|| {}));
            let start = Instant::now();
            while folder.scan.is_some() && start.elapsed() < Duration::from_secs(5) {
                folder.receive();
                thread::sleep(Duration::from_millis(2));
            }
            folder.items.len()
        };
        assert_eq!(refresh(), 3);
        fs::write(temp.0.join("3.pdf"), "").unwrap();
        assert_eq!(refresh(), 4);
        fs::remove_dir_all(temp.0.join("a")).unwrap();
        assert_eq!(refresh(), 2);
    }
}
