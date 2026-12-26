//! ウィンドウを1つにまとめる。後から起動した方は、PDFの場所を先に起動した方へ渡して終わる。
//!
//! 名前付きパイプを使う。最初に作れたプロセスだけが受け口を持てるので、
//! エクスプローラーで複数のPDFを選んで同時に起動しても、受け口は1つになる。

use std::{
    env,
    ffi::{OsString, c_void},
    fs::OpenOptions,
    io::{self, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

/// 受け口が一時的にふさがっているときに待つ回数と間隔。合わせて約2秒。
const RETRIES: usize = 80;
const RETRY_INTERVAL: Duration = Duration::from_millis(25);
const BUFFER: u32 = 64 * 1024;
const INVALID_HANDLE: isize = -1;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_buffer: u32,
        in_buffer: u32,
        timeout: u32,
        security: *const c_void,
    ) -> isize;
    fn ConnectNamedPipe(pipe: isize, overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(pipe: isize) -> i32;
    fn ReadFile(
        file: isize,
        buffer: *mut u8,
        length: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(process: u32) -> i32;
}

/// ユーザーごとの、受け口の名前。開発中のビルドは、普段使う方と混ざらないように分ける。
pub fn pipe_name() -> String {
    let user = env::var("USERNAME").unwrap_or_default();
    let build = if cfg!(debug_assertions) { "-debug" } else { "" };
    format!(r"\\.\pipe\pdf-viewer{build}-{user}")
}

/// 最初の起動なら、後から起動した方が渡すPDFの受け取り口を返す。
/// そうでなければ`paths`を渡し終えて`None`を返す。
///
/// 渡せないときは、開けないよりよいので、別のウィンドウとして続ける。
pub fn claim(
    name: &str,
    paths: &[PathBuf],
    received: impl Fn() + Send + 'static,
) -> Option<Receiver<Vec<PathBuf>>> {
    let (sender, receiver) = mpsc::channel();
    for _ in 0..RETRIES {
        if let Some(pipe) = create(name) {
            thread::spawn(move || {
                loop {
                    let paths = decode(&accept(pipe));
                    if sender.send(paths).is_err() {
                        return;
                    }
                    received();
                }
            });
            return Some(receiver);
        }
        if send(name, paths).is_ok() {
            return None;
        }
        thread::sleep(RETRY_INTERVAL);
    }
    Some(receiver)
}

/// 受け口を作る。すでにあれば`None`。
fn create(name: &str) -> Option<isize> {
    const ACCESS_INBOUND: u32 = 0x1;
    const FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const REJECT_REMOTE_CLIENTS: u32 = 0x8;
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            ACCESS_INBOUND | FIRST_PIPE_INSTANCE,
            REJECT_REMOTE_CLIENTS,
            1,
            0,
            BUFFER,
            0,
            ptr::null(),
        )
    };
    (pipe != INVALID_HANDLE).then_some(pipe)
}

/// 次の相手を待ち、送られたものを最後まで読む。
fn accept(pipe: isize) -> Vec<u8> {
    let mut message = Vec::new();
    let mut buffer = vec![0; BUFFER as usize];
    unsafe {
        // 待つ前に相手がつないでいると失敗を返すが、そのまま読める。
        ConnectNamedPipe(pipe, ptr::null_mut());
        let mut read = 0;
        while ReadFile(
            pipe,
            buffer.as_mut_ptr(),
            BUFFER,
            &mut read,
            ptr::null_mut(),
        ) != 0
        {
            message.extend_from_slice(&buffer[..read as usize]);
        }
        DisconnectNamedPipe(pipe);
    }
    message
}

fn send(name: &str, paths: &[PathBuf]) -> io::Result<()> {
    let mut pipe = OpenOptions::new().write(true).open(name)?;
    // 今操作されたのはこちらなので、相手のウィンドウが前に出ることを許す。
    const ANY_PROCESS: u32 = u32::MAX;
    unsafe { AllowSetForegroundWindow(ANY_PROCESS) };
    pipe.write_all(&encode(paths))
}

/// パスをUTF-16のまま、0で区切って並べる。相手とは今のフォルダが違うので、絶対パスにする。
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    let absolute = |path: &PathBuf| std::path::absolute(path).unwrap_or_else(|_| path.clone());
    let wide = |path: PathBuf| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let units = paths.iter().map(absolute).flat_map(wide);
    units.flat_map(u16::to_le_bytes).collect()
}

fn decode(message: &[u8]) -> Vec<PathBuf> {
    let units: Vec<_> = message
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let paths = units.split(|unit| *unit == 0);
    paths
        .filter(|path| !path.is_empty())
        .map(|path| Path::new(&OsString::from_wide(path)).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_name(test: &str) -> String {
        format!(r"\\.\pipe\pdf-viewer-test-{}-{test}", std::process::id())
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn 後から起動した方のpdfを先の方が受け取る() {
        let name = test_name("pass");
        let first = claim(&name, &[], || {}).expect("最初の起動");
        let paths = [r"C:\資料\論文 1.pdf", r"C:\b.pdf"].map(PathBuf::from);
        assert!(claim(&name, &paths, || {}).is_none());
        assert_eq!(first.recv_timeout(WAIT).unwrap(), paths);
        // PDFなしの起動も、ウィンドウを前に出すために知らせる。
        assert!(claim(&name, &[], || {}).is_none());
        assert!(first.recv_timeout(WAIT).unwrap().is_empty());
    }

    #[test]
    fn 同時に起動しても受け口は1つで取りこぼさない() {
        const COUNT: usize = 12;
        let name = test_name("race");
        let threads: Vec<_> = (0..COUNT)
            .map(|index| {
                let name = name.clone();
                let path = PathBuf::from(format!(r"C:\{index}.pdf"));
                thread::spawn(move || (claim(&name, std::slice::from_ref(&path), || {}), path))
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        let first: Vec<_> = results.iter().filter(|(r, _)| r.is_some()).collect();
        assert_eq!(first.len(), 1);
        let receiver = first[0].0.as_ref().unwrap();
        let mut paths = vec![first[0].1.clone()];
        while paths.len() < COUNT {
            paths.extend(receiver.recv_timeout(WAIT).expect("全部届く"));
        }
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), COUNT);
    }
}
