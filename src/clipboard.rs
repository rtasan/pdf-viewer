//! Windowsのクリップボード。文字だけを扱う。

use std::{ffi::c_void, ptr, thread, time::Duration};

use eframe::egui::{Context, Event, OutputCommand};

type Handle = *mut c_void;

const UNICODE_TEXT: u32 = 13;
/// eguiの内部のクリップボードに入れておく印。空だと、eguiが`Ctrl+V`を知らせてくれない。
const MARK: &str = "\0";

#[link(name = "user32")]
unsafe extern "system" {
    fn GetActiveWindow() -> Handle;
    fn OpenClipboard(owner: Handle) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> Handle;
    fn SetClipboardData(format: u32, memory: Handle) -> Handle;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
    fn GlobalFree(memory: Handle) -> Handle;
    fn GlobalLock(memory: Handle) -> *mut c_void;
    fn GlobalUnlock(memory: Handle) -> i32;
    fn GlobalSize(memory: Handle) -> usize;
}

/// 開いている間だけ存在する。使い終わると閉じる。
struct Opened;

impl Opened {
    /// ほかのアプリが使っている間は、少し待ってやり直す。
    fn new() -> Option<Self> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(GetActiveWindow()) } != 0 {
                return Some(Self);
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

/// Windowsの形（改行は`\r\n`、最後に0）に直す。
fn encode(text: &str) -> Vec<u16> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    text.encode_utf16().chain([0]).collect()
}

fn decode(units: &[u16]) -> String {
    let text = units.split(|unit| *unit == 0).next().unwrap_or(&[]);
    String::from_utf16_lossy(text).replace("\r\n", "\n")
}

fn read() -> Option<String> {
    let _opened = Opened::new()?;
    unsafe {
        let memory = GetClipboardData(UNICODE_TEXT);
        if memory.is_null() {
            return None;
        }
        let start = GlobalLock(memory);
        if start.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(start.cast::<u16>(), GlobalSize(memory) / 2);
        let text = decode(units);
        GlobalUnlock(memory);
        Some(text)
    }
}

fn write(text: &str) {
    const MOVEABLE: u32 = 2;
    let units = encode(text);
    let Some(_opened) = Opened::new() else {
        return;
    };
    unsafe {
        let memory = GlobalAlloc(MOVEABLE, units.len() * 2);
        if memory.is_null() {
            return;
        }
        let start = GlobalLock(memory);
        if !start.is_null() {
            ptr::copy_nonoverlapping(units.as_ptr(), start.cast(), units.len());
            GlobalUnlock(memory);
            EmptyClipboard();
            // 渡せたら、メモリはWindowsのものになる。
            if !SetClipboardData(UNICODE_TEXT, memory).is_null() {
                return;
            }
        }
        GlobalFree(memory);
    }
}

/// 起動したときに1回呼ぶ。
pub fn prepare(ctx: &Context) {
    ctx.copy_text(MARK.to_owned());
}

/// 貼り付ける文字を、Windowsのクリップボードのものに替える。
pub fn paste(events: &mut Vec<Event>) {
    events.retain_mut(|event| {
        let Event::Paste(text) = event else {
            return true;
        };
        let found = read().filter(|text| !text.is_empty());
        found.map(|found| *text = found).is_some()
    });
}

/// このフレームでコピーされた文字を、Windowsのクリップボードに入れる。
pub fn copy(ctx: &Context) {
    let copied = ctx.output(|output| {
        let mut commands = output.commands.iter().rev();
        commands.find_map(|command| match command {
            OutputCommand::CopyText(text) if text != MARK => Some(text.clone()),
            _ => None,
        })
    });
    if let Some(text) = copied {
        write(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 日本語と改行がwindowsの形と行き来できる() {
        let text = "日本語𠮷\nabc";
        let units = encode(text);
        assert_eq!(units.last(), Some(&0));
        assert!(units.windows(2).any(|pair| pair == [13, 10]));
        // 後ろにごみが付いていても、0までを読む。
        assert_eq!(decode(&[units, vec![0x41, 0x42]].concat()), text);
        assert_eq!(decode(&[]), "");
    }
}
