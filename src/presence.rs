//! ファイルがあるかを、画面を止めずに調べる。

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

/// つながらないネットワークの確認には数十秒かかることがある。
/// ほかのファイルを待たせないように、ドライブや共有フォルダごとにスレッドを分ける。
pub struct Presence {
    workers: HashMap<String, Sender<String>>,
    /// 頼んで、まだ返っていないもの。
    pending: HashSet<String>,
    missing: HashSet<String>,
    sender: Sender<(String, bool)>,
    results: Receiver<(String, bool)>,
    /// 結果が届いたことを画面に知らせる。
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl Presence {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, results) = mpsc::channel();
        Self {
            workers: HashMap::new(),
            pending: HashSet::new(),
            missing: HashSet::new(),
            sender,
            results,
            notify: Arc::new(notify),
        }
    }

    /// 調べるように頼む。返事を待っているものは、重ねて頼まない。
    pub fn check(&mut self, path: &str) {
        if !self.pending.insert(path.to_owned()) {
            return;
        }
        let worker = self.workers.entry(root(path)).or_insert_with(|| {
            let (sender, paths) = mpsc::channel::<String>();
            let (results, notify) = (self.sender.clone(), Arc::clone(&self.notify));
            thread::spawn(move || {
                for path in paths {
                    let exists = fs::metadata(&path).is_ok();
                    if results.send((path, exists)).is_err() {
                        return;
                    }
                    notify();
                }
            });
            sender
        });
        // スレッドが異常終了していたら、あるものとして扱う。
        _ = worker.send(path.to_owned());
    }

    /// 届いた結果を取り込む。
    pub fn receive(&mut self) {
        for (path, exists) in self.results.try_iter() {
            self.pending.remove(&path);
            if exists {
                self.missing.remove(&path);
            } else {
                self.missing.insert(path);
            }
        }
    }

    /// 見つからなかったか。調べ終わるまでは、あるものとして扱う。
    pub fn is_missing(&self, path: &str) -> bool {
        self.missing.contains(path)
    }
}

/// `C:`や`\\server\share`の部分。
fn root(path: &str) -> String {
    match Path::new(path).components().next() {
        Some(Component::Prefix(prefix)) => {
            prefix.as_os_str().to_string_lossy().to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn 消えたファイルと戻ったファイルが分かる() {
        let name = format!("pdf-viewer-presence-{}.pdf", std::process::id());
        let file = std::env::temp_dir().join(name);
        let path = file.to_str().unwrap();
        let mut presence = Presence::new(|| {});
        let mut check = || {
            presence.check(path);
            presence.check(path);
            let start = Instant::now();
            while !presence.pending.is_empty() && start.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(5));
                presence.receive();
            }
            presence.is_missing(path)
        };
        fs::write(&file, "").unwrap();
        assert!(!check());
        fs::remove_file(&file).unwrap();
        assert!(check());
        fs::write(&file, "").unwrap();
        assert!(!check());
        fs::remove_file(&file).unwrap();
    }

    #[test]
    fn ドライブと共有フォルダごとに分ける() {
        assert_eq!(root(r"C:\資料\a.pdf"), root(r"c:\b.pdf"));
        assert_ne!(root(r"C:\a.pdf"), root(r"D:\a.pdf"));
        assert_ne!(root(r"\\server\one\a.pdf"), root(r"\\server\two\a.pdf"));
    }
}
