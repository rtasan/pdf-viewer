//! URLを、いつものブラウザやメールのアプリで開く。

use std::ptr;

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        window: isize,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        folder: *const u16,
        show: i32,
    ) -> isize;
}

/// 開いてよいURLか。PDFの作者が、パソコンの中のファイルやアプリを開かせられないようにする。
pub fn is_safe(url: &str) -> bool {
    let start = |scheme: &str| {
        let head = url.get(..scheme.len());
        head.is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    };
    ["http://", "https://", "mailto:"].into_iter().any(start)
}

/// ブラウザに渡すとき、URLの途中で区切られる文字を`%`の形に直す。
fn escape(url: &str) -> String {
    let mut escaped = String::new();
    for c in url.chars() {
        if c.is_ascii_control() || matches!(c, ' ' | '"' | '<' | '>' | '\\' | '^' | '`') {
            escaped += &format!("%{:02X}", c as u32);
        } else {
            escaped.push(c);
        }
    }
    escaped
}

pub fn open(url: &str) {
    const SHOW_NORMAL: i32 = 1;
    if !is_safe(url) {
        return;
    }
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let (verb, file) = (wide("open"), wide(&escape(url)));
    unsafe {
        let none = ptr::null();
        ShellExecuteW(0, verb.as_ptr(), file.as_ptr(), none, none, SHOW_NORMAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ウェブとメール以外は開かない() {
        assert!(is_safe("https://example.com/a"));
        assert!(is_safe("HTTP://example.com"));
        assert!(is_safe("mailto:a@example.com"));
        for url in ["file:///C:/a.exe", r"C:\a.exe", "ms-settings:", "", "日本"] {
            assert!(!is_safe(url), "{url}");
        }
    }

    #[test]
    fn 区切りになる文字を直す() {
        let url = "https://example.com/a b\" --x?q=日本&r=%20";
        let expected = "https://example.com/a%20b%22%20--x?q=日本&r=%20";
        assert_eq!(escape(url), expected);
    }
}
