//! 開いているPDFが書き換えられたかを見張る。
//!
//! 更新日時と大きさを定期的に見るだけで、ファイルは開いたままにしない。
//! 作り直された（消してから書かれた）ファイルも、そのまま追える。

use std::{
    fs,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

/// 見る間隔。
pub const INTERVAL: Duration = Duration::from_millis(200);
/// 読めなかったときに待つ時間は、倍々でここまで延ばす。
const MAX_DELAY: Duration = Duration::from_secs(2);
/// これだけ変化がなければ、終わりの印がなくても書き終わったとみなす。
const PATIENCE: Duration = Duration::from_secs(3);

/// ファイルの更新日時と大きさ。
pub type Stamp = (SystemTime, u64);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// まだ読み込んでいない変化。
struct Change {
    stamp: Stamp,
    since: Instant,
    next_try: Instant,
    delay: Duration,
}

#[derive(Default)]
pub struct Watch {
    loaded: Option<Stamp>,
    change: Option<Change>,
}

impl Watch {
    /// `stamp`の時点の中身を読み込めたことを記録する。
    pub fn loaded(&mut self, stamp: Option<Stamp>) {
        self.loaded = stamp;
        self.change = None;
    }

    /// 今読み込むべきなら、変化が止まってからの時間を返す。
    pub fn poll(&mut self, stamp: Option<Stamp>, now: Instant) -> Option<Duration> {
        // 消えている間は、また現れるのを待つ。
        let stamp = stamp.filter(|stamp| Some(*stamp) != self.loaded);
        let Some(stamp) = stamp else {
            self.change = None;
            return None;
        };
        match &mut self.change {
            Some(change) if change.stamp == stamp => {
                if now < change.next_try {
                    return None;
                }
                change.next_try = now + change.delay;
                change.delay = (change.delay * 2).min(MAX_DELAY);
                Some(now - change.since)
            }
            // まだ書いている途中かもしれないので、次に見たときも同じなら読む。
            _ => {
                self.change = Some(Change {
                    stamp,
                    since: now,
                    next_try: now,
                    delay: INTERVAL,
                });
                None
            }
        }
    }
}

/// 書き終わったPDFか。PDFiumは途中で切れたPDFも、残ったページだけで開いてしまう。
pub fn is_complete(data: &[u8], stable: Duration) -> bool {
    const MARK: &[u8] = b"%%EOF";
    let tail = &data[data.len().saturating_sub(1024)..];
    tail.windows(MARK.len()).any(|part| part == MARK) || (stable >= PATIENCE && !data.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64, size: u64) -> Option<Stamp> {
        Some((SystemTime::UNIX_EPOCH + Duration::from_secs(seconds), size))
    }

    /// `INTERVAL`ごとに`stamps`を見せ、読み込むべきと言われた回を返す。
    fn tries(watch: &mut Watch, stamps: &[Option<Stamp>]) -> Vec<usize> {
        let start = Instant::now();
        let mut found = Vec::new();
        for (index, stamp) in stamps.iter().enumerate() {
            if watch
                .poll(*stamp, start + INTERVAL * index as u32)
                .is_some()
            {
                found.push(index);
            }
        }
        found
    }

    #[test]
    fn 変わらなければ読まない() {
        let mut watch = Watch::default();
        watch.loaded(at(1, 10));
        assert!(tries(&mut watch, &[at(1, 10); 5]).is_empty());
    }

    #[test]
    fn 書いている間は待ち止まったら読む() {
        let mut watch = Watch::default();
        watch.loaded(at(1, 10));
        let stamps = [at(2, 0), at(2, 5), at(3, 9), at(3, 9)];
        assert_eq!(tries(&mut watch, &stamps), [3]);
        watch.loaded(at(3, 9));
        assert!(tries(&mut watch, &[at(3, 9); 3]).is_empty());
    }

    #[test]
    fn 消えている間は待ち作り直されたら読む() {
        let mut watch = Watch::default();
        watch.loaded(at(1, 10));
        let stamps = [None, None, at(2, 10), at(2, 10)];
        assert_eq!(tries(&mut watch, &stamps), [3]);
    }

    #[test]
    fn 読めなければ間隔を延ばしながら繰り返す() {
        let mut watch = Watch::default();
        watch.loaded(at(1, 10));
        // 1回目の後は、1、2、4、8回分待つ。
        assert_eq!(tries(&mut watch, &[at(2, 5); 18]), [1, 2, 4, 8, 16]);
    }

    #[test]
    fn 終わりの印がなければ書きかけとみなす() {
        let soon = Duration::ZERO;
        assert!(is_complete(b"%PDF-1.7 ... %%EOF\n", soon));
        assert!(!is_complete(b"%PDF-1.7 ...", soon));
        assert!(!is_complete(b"", PATIENCE));
        // 途中に印があっても、その後が長ければ終わりではない。
        let long = [b"%%EOF".as_slice(), &[b' '; 2000]].concat();
        assert!(!is_complete(&long, soon));
        // 印を書かないPDFも、しばらく変わらなければ読む。
        assert!(is_complete(b"%PDF-1.7 ...", PATIENCE));
    }
}
