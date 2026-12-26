//! PDFエンジン。PDFiumに触るのはこのファイルだけにし、ほかのエンジンへ替えられるようにする。
//!
//! PDFiumはスレッドセーフではない。`Document`は作ったスレッドだけで使う（`Send`ではない）。

use std::{
    cell::RefCell,
    env,
    ffi::{c_char, c_int, c_void},
    ptr,
    rc::Rc,
};

use libloading::Library;

use crate::{
    layout::Region,
    outline::Heading,
    target::{Area, Destination, Link, Spotlight, Target, column, estimate},
    text::{Glyph, PageText, kanji},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

pub struct Raster {
    pub width: usize,
    pub rgba: Vec<u8>,
}

type Handle = *mut c_void;

/// 文書の中へ飛ぶアクション。
const GOTO: u32 = 1;

#[repr(C)]
#[derive(Default)]
struct SizeF {
    width: f32,
    height: f32,
}

#[repr(C)]
#[derive(Default)]
struct RectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

/// 使う関数だけを集めた表。`_lib`より長く使ってはいけない。
struct Api {
    load_page: unsafe extern "C" fn(Handle, c_int) -> Handle,
    close_page: unsafe extern "C" fn(Handle),
    create_bitmap: unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> Handle,
    destroy_bitmap: unsafe extern "C" fn(Handle),
    render: unsafe extern "C" fn(Handle, Handle, c_int, c_int, c_int, c_int, c_int, c_int),
    close_document: unsafe extern "C" fn(Handle),
    to_device: unsafe extern "C" fn(
        Handle,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        f64,
        f64,
        *mut c_int,
        *mut c_int,
    ) -> c_int,
    load_text: unsafe extern "C" fn(Handle) -> Handle,
    close_text: unsafe extern "C" fn(Handle),
    count_chars: unsafe extern "C" fn(Handle) -> c_int,
    get_char: unsafe extern "C" fn(Handle, c_int) -> u32,
    char_box: unsafe extern "C" fn(Handle, c_int, *mut RectF) -> c_int,
    is_generated: unsafe extern "C" fn(Handle, c_int) -> c_int,
    count_rects: unsafe extern "C" fn(Handle, c_int, c_int) -> c_int,
    get_rect: unsafe extern "C" fn(Handle, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int,
    count_objects: unsafe extern "C" fn(Handle) -> c_int,
    get_object: unsafe extern "C" fn(Handle, c_int) -> Handle,
    object_type: unsafe extern "C" fn(Handle) -> c_int,
    object_bounds: unsafe extern "C" fn(Handle, *mut f32, *mut f32, *mut f32, *mut f32) -> c_int,
    next_link: unsafe extern "C" fn(Handle, *mut c_int, *mut Handle) -> c_int,
    link_rect: unsafe extern "C" fn(Handle, *mut RectF) -> c_int,
    link_dest: unsafe extern "C" fn(Handle, Handle) -> Handle,
    link_action: unsafe extern "C" fn(Handle) -> Handle,
    action_type: unsafe extern "C" fn(Handle) -> u32,
    action_dest: unsafe extern "C" fn(Handle, Handle) -> Handle,
    action_url: unsafe extern "C" fn(Handle, Handle, *mut c_void, u32) -> u32,
    first_bookmark: unsafe extern "C" fn(Handle, Handle) -> Handle,
    next_bookmark: unsafe extern "C" fn(Handle, Handle) -> Handle,
    bookmark_title: unsafe extern "C" fn(Handle, *mut c_void, u32) -> u32,
    bookmark_dest: unsafe extern "C" fn(Handle, Handle) -> Handle,
    bookmark_action: unsafe extern "C" fn(Handle) -> Handle,
    dest_page: unsafe extern "C" fn(Handle, Handle) -> c_int,
    dest_view: unsafe extern "C" fn(Handle, *mut u32, *mut f32) -> u32,
    dest_location: unsafe extern "C" fn(
        Handle,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut f32,
        *mut f32,
        *mut f32,
    ) -> c_int,
    _lib: Library,
}

pub struct Document {
    api: Rc<Api>,
    handle: Handle,
    sizes: Vec<PageSize>,
    /// 開いたままのページ。最後に使ったものほど後ろにある。
    pages: RefCell<Vec<Rc<Page>>>,
    /// PDFiumが読み続けるので、文書を閉じるまで残す。
    _data: Vec<u8>,
}

impl Document {
    pub fn open(data: Vec<u8>) -> Result<Self, String> {
        let path = env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("pdfium.dll");
        // 関数の型は、PDFiumの`fpdfview.h`に合わせてある。
        unsafe {
            let lib = Library::new(&path)
                .map_err(|e| format!("{}を読み込めない: {e}", path.display()))?;
            macro_rules! symbol {
                ($name:literal) => {
                    *lib.get($name).map_err(|e| e.to_string())?
                };
            }
            let init: unsafe extern "C" fn() = symbol!(b"FPDF_InitLibrary\0");
            let load: unsafe extern "C" fn(*const u8, usize, *const c_char) -> Handle =
                symbol!(b"FPDF_LoadMemDocument64\0");
            let last_error: unsafe extern "C" fn() -> u32 = symbol!(b"FPDF_GetLastError\0");
            let page_count: unsafe extern "C" fn(Handle) -> c_int = symbol!(b"FPDF_GetPageCount\0");
            let page_size: unsafe extern "C" fn(Handle, c_int, *mut SizeF) -> c_int =
                symbol!(b"FPDF_GetPageSizeByIndexF\0");
            let api = Api {
                load_page: symbol!(b"FPDF_LoadPage\0"),
                close_page: symbol!(b"FPDF_ClosePage\0"),
                create_bitmap: symbol!(b"FPDFBitmap_CreateEx\0"),
                destroy_bitmap: symbol!(b"FPDFBitmap_Destroy\0"),
                render: symbol!(b"FPDF_RenderPageBitmap\0"),
                close_document: symbol!(b"FPDF_CloseDocument\0"),
                to_device: symbol!(b"FPDF_PageToDevice\0"),
                load_text: symbol!(b"FPDFText_LoadPage\0"),
                close_text: symbol!(b"FPDFText_ClosePage\0"),
                count_chars: symbol!(b"FPDFText_CountChars\0"),
                get_char: symbol!(b"FPDFText_GetUnicode\0"),
                char_box: symbol!(b"FPDFText_GetLooseCharBox\0"),
                is_generated: symbol!(b"FPDFText_IsGenerated\0"),
                count_rects: symbol!(b"FPDFText_CountRects\0"),
                get_rect: symbol!(b"FPDFText_GetRect\0"),
                count_objects: symbol!(b"FPDFPage_CountObjects\0"),
                get_object: symbol!(b"FPDFPage_GetObject\0"),
                object_type: symbol!(b"FPDFPageObj_GetType\0"),
                object_bounds: symbol!(b"FPDFPageObj_GetBounds\0"),
                next_link: symbol!(b"FPDFLink_Enumerate\0"),
                link_rect: symbol!(b"FPDFLink_GetAnnotRect\0"),
                link_dest: symbol!(b"FPDFLink_GetDest\0"),
                link_action: symbol!(b"FPDFLink_GetAction\0"),
                action_type: symbol!(b"FPDFAction_GetType\0"),
                action_dest: symbol!(b"FPDFAction_GetDest\0"),
                action_url: symbol!(b"FPDFAction_GetURIPath\0"),
                first_bookmark: symbol!(b"FPDFBookmark_GetFirstChild\0"),
                next_bookmark: symbol!(b"FPDFBookmark_GetNextSibling\0"),
                bookmark_title: symbol!(b"FPDFBookmark_GetTitle\0"),
                bookmark_dest: symbol!(b"FPDFBookmark_GetDest\0"),
                bookmark_action: symbol!(b"FPDFBookmark_GetAction\0"),
                dest_page: symbol!(b"FPDFDest_GetDestPageIndex\0"),
                dest_view: symbol!(b"FPDFDest_GetView\0"),
                dest_location: symbol!(b"FPDFDest_GetLocationInPage\0"),
                _lib: lib,
            };

            init();
            let handle = load(data.as_ptr(), data.len(), ptr::null());
            if handle.is_null() {
                return Err(reason(last_error()));
            }
            let sizes = (0..page_count(handle))
                .map(|page| {
                    let mut size = SizeF::default();
                    page_size(handle, page, &mut size);
                    // 壊れたページで割り算が壊れないようにする。
                    PageSize {
                        width: size.width.max(1.0),
                        height: size.height.max(1.0),
                    }
                })
                .collect();
            Ok(Self {
                api: Rc::new(api),
                handle,
                sizes,
                pages: RefCell::default(),
                _data: data,
            })
        }
    }

    pub fn sizes(&self) -> &[PageSize] {
        &self.sizes
    }

    /// ページを`width`×`height`にしたときの、`region`の部分だけを白地に描く。
    /// 描けないページは白いまま返す。
    pub fn render(&self, page: usize, width: usize, height: usize, region: Region) -> Raster {
        const FORMAT_BGRA: c_int = 4;
        const DRAW_ANNOTATIONS: c_int = 0x01;
        const REVERSE_BYTE_ORDER: c_int = 0x10;
        let mut rgba = vec![0xFF; region.x.len() * region.y.len() * 4];
        let (w, h) = (region.x.len() as c_int, region.y.len() as c_int);
        let (left, top) = (-(region.x.start as c_int), -(region.y.start as c_int));
        if let Some(page) = self.page(page) {
            unsafe {
                let bitmap =
                    (self.api.create_bitmap)(w, h, FORMAT_BGRA, rgba.as_mut_ptr().cast(), w * 4);
                if !bitmap.is_null() {
                    let flags = DRAW_ANNOTATIONS | REVERSE_BYTE_ORDER;
                    (self.api.render)(
                        bitmap,
                        page.handle,
                        left,
                        top,
                        width as c_int,
                        height as c_int,
                        0,
                        flags,
                    );
                    (self.api.destroy_bitmap)(bitmap);
                }
            }
        }
        Raster {
            width: region.x.len(),
            rgba,
        }
    }
}

/// 開いているページ。使い終わると閉じる。`Document`より長く使ってはいけない。
struct Page {
    api: Rc<Api>,
    index: usize,
    handle: Handle,
    size: PageSize,
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { (self.api.close_page)(self.handle) }
    }
}

/// ページの文字。使い終わると閉じる。
struct Text<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Text<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.close_text)(self.handle) }
    }
}

impl Page {
    /// PDFの座標を、左上を原点としたポイントに直す。回転や余白の切り取りも反映する。
    fn point(&self, x: f64, y: f64) -> (f32, f32) {
        // 結果が整数で返るので、細かくしてから戻す。
        const FINE: f32 = 64.0;
        let size = |length: f32| (length * FINE) as c_int;
        let (width, height) = (size(self.size.width), size(self.size.height));
        let (mut right, mut down) = (0, 0);
        unsafe {
            let page = self.handle;
            (self.api.to_device)(page, 0, 0, width, height, 0, x, y, &mut right, &mut down);
        }
        (right as f32 / FINE, down as f32 / FINE)
    }

    fn area(&self, left: f64, top: f64, right: f64, bottom: f64) -> Area {
        let (a, b) = (self.point(left, top), self.point(right, bottom));
        Area {
            left: a.0.min(b.0),
            top: a.1.min(b.1),
            right: a.0.max(b.0),
            bottom: a.1.max(b.1),
        }
    }

    /// PDFiumの四角形を、左上が原点の範囲に直す。
    fn areas(&self, rects: &[[f64; 4]]) -> Vec<Area> {
        let area = |[left, top, right, bottom]: &[f64; 4]| self.area(*left, *top, *right, *bottom);
        rects.iter().map(area).collect()
    }

    fn text(&self) -> Option<Text<'_>> {
        let handle = unsafe { (self.api.load_text)(self.handle) };
        (!handle.is_null()).then_some(Text {
            api: &self.api,
            handle,
        })
    }

    /// 文字以外（画像、線、埋め込んだ図）の範囲。
    fn shapes(&self) -> Vec<Area> {
        const TEXT: c_int = 1;
        let count = unsafe { (self.api.count_objects)(self.handle) };
        let shape = |index| unsafe {
            let object = (self.api.get_object)(self.handle, index);
            if object.is_null() || (self.api.object_type)(object) == TEXT {
                return None;
            }
            let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
            let found = (self.api.object_bounds)(object, &mut l, &mut b, &mut r, &mut t);
            (found != 0).then(|| self.area(l.into(), t.into(), r.into(), b.into()))
        };
        (0..count).filter_map(shape).collect()
    }
}

impl Text<'_> {
    /// 文字のかたまりの範囲。PDFの座標のまま、左、上、右、下の順で返す。
    fn rects(&self) -> Vec<[f64; 4]> {
        let count = unsafe { (self.api.count_rects)(self.handle, 0, -1) };
        let rect = |index| unsafe {
            let [mut l, mut t, mut r, mut b] = [0.0; 4];
            let found = (self.api.get_rect)(self.handle, index, &mut l, &mut t, &mut r, &mut b);
            (found != 0).then_some([l, t, r, b])
        };
        (0..count).filter_map(rect).collect()
    }

    /// 文字を、PDFに書かれた順に読む。
    fn glyphs(&self, page: &Page) -> Vec<Glyph> {
        let count = unsafe { (self.api.count_chars)(self.handle) }.max(0);
        let codes: Vec<_> = (0..count)
            .map(|index| unsafe { (self.api.get_char)(self.handle, index) })
            .collect();
        let glyph = |(index, char)| {
            let mut rect = RectF::default();
            let generated = unsafe {
                (self.api.char_box)(self.handle, index as c_int, &mut rect);
                (self.api.is_generated)(self.handle, index as c_int) == 1
            };
            let [l, t, r, b] = [rect.left, rect.top, rect.right, rect.bottom].map(f64::from);
            Glyph {
                char,
                area: page.area(l, t, r, b),
                generated,
            }
        };
        characters(&codes).into_iter().map(glyph).collect()
    }

    /// 文字と、その枠。PDFの座標のまま、左、上、右、下の順で返す。
    fn boxes(&self) -> Vec<(char, [f64; 4])> {
        let count = unsafe { (self.api.count_chars)(self.handle) }.max(0);
        let code = |index| unsafe { (self.api.get_char)(self.handle, index) };
        let codes: Vec<_> = (0..count).map(code).collect();
        let own = |(index, char)| {
            let mut rect = RectF::default();
            unsafe { (self.api.char_box)(self.handle, index as c_int, &mut rect) };
            let sides = [rect.left, rect.top, rect.right, rect.bottom];
            (char, sides.map(f64::from))
        };
        characters(&codes).into_iter().map(own).collect()
    }
}

/// 四角形の中の、最初の何文字かを読む。`rect`も`boxes`も、PDFの座標の左、上、右、下。
fn read(boxes: &[(char, [f64; 4])], rect: [f64; 4]) -> String {
    const LIMIT: usize = 64;
    let [left, top, right, bottom] = rect;
    let height = f64::midpoint(top, bottom);
    // 文字の枠は、字の形にかかわらず行の高さいっぱいにある。
    let inside = |(_, [l, t, r, b]): &&(char, [f64; 4])| {
        (left..=right).contains(&f64::midpoint(*l, *r)) && (*b..=*t).contains(&height)
    };
    let chars = boxes.iter().filter(inside).map(|(char, _)| char);
    chars.take(LIMIT).collect()
}

/// PDFを開けなかった理由。番号は、PDFiumの`fpdfview.h`に合わせてある。
fn reason(code: u32) -> String {
    match code {
        3 => "PDFとして読めない。壊れているか、書き出しの途中".to_owned(),
        4 => "パスワードが必要なPDFなので、開けない".to_owned(),
        5 => "対応していない方式で暗号化されているので、開けない".to_owned(),
        _ => format!("PDFを開けない（PDFiumのエラー{code}）"),
    }
}

/// 2つに分かれた文字（サロゲートペア）を1つにし、部首の記号を漢字に直す。元の番号と一緒に返す。
fn characters(codes: &[u32]) -> Vec<(usize, char)> {
    let mut found = Vec::new();
    let mut high = None;
    for (index, code) in codes.iter().copied().enumerate() {
        match (high.take(), code) {
            (_, 0xD800..=0xDBFF) => high = Some(code),
            (Some(high), 0xDC00..=0xDFFF) => {
                let code = 0x10000 + ((high - 0xD800) << 10) + (code - 0xDC00);
                found.extend(char::from_u32(code).map(|char| (index, kanji(char))));
            }
            _ => found.extend(char::from_u32(code).map(|char| (index, kanji(char)))),
        }
    }
    found
}

/// 文字、リンクの飛び先、参照先の範囲。
impl Document {
    /// ページを開く。画像の多いページや複雑な図は開き直すのに時間がかかるので、
    /// 最後に使った何枚かは開いたままにして使い回す。
    fn page(&self, index: usize) -> Option<Rc<Page>> {
        /// 拡大しても、画面に入るのは2ページまで。
        const KEEP: usize = 2;
        let mut pages = self.pages.borrow_mut();
        let page = if let Some(at) = pages.iter().position(|page| page.index == index) {
            pages.remove(at)
        } else {
            let size = *self.sizes.get(index)?;
            let handle = unsafe { (self.api.load_page)(self.handle, index as c_int) };
            if handle.is_null() {
                return None;
            }
            if pages.len() >= KEEP {
                pages.remove(0);
            }
            let api = Rc::clone(&self.api);
            Rc::new(Page {
                api,
                index,
                handle,
                size,
            })
        };
        pages.push(Rc::clone(&page));
        Some(page)
    }

    /// 開いたままのページを閉じて、メモリを返す。
    pub fn rest(&self) {
        self.pages.borrow_mut().clear();
    }

    /// ページの文字。読めなければ空にする。
    pub fn text(&self, page: usize) -> PageText {
        let Some(page) = self.page(page) else {
            return PageText::default();
        };
        let glyphs = page.text().map(|text| text.glyphs(&page));
        PageText::new(glyphs.unwrap_or_default())
    }

    /// ページにあるリンク。
    pub fn links(&self, page: usize) -> Vec<Link> {
        let Some(page) = self.page(page) else {
            return Vec::new();
        };
        let mut links = Vec::new();
        let (mut position, mut link) = (0, ptr::null_mut());
        unsafe {
            while (self.api.next_link)(page.handle, &mut position, &mut link) != 0 {
                let mut rect = RectF::default();
                if (self.api.link_rect)(link, &mut rect) == 0 {
                    continue;
                }
                if let Some(target) = self.target(link) {
                    let [l, t, r, b] =
                        [rect.left, rect.top, rect.right, rect.bottom].map(f64::from);
                    let area = page.area(l, t, r, b);
                    links.push(Link { area, target });
                }
            }
        }
        links
    }

    /// 目次の見出し。ページを読み込まずに済ませるので、位置はおおよその値になる。
    pub fn outline(&self) -> Vec<Heading> {
        let heading = |(bookmark, level)| unsafe {
            let place = self.bookmark_dest(bookmark).and_then(|dest| {
                let page = usize::try_from((self.api.dest_page)(self.handle, dest)).ok()?;
                let height = self.sizes.get(page)?.height;
                let y = self.point(dest).1.map_or(0.0, |y| height - y);
                Some((page, y.clamp(0.0, height)))
            });
            Heading {
                title: self.title(bookmark),
                level,
                place,
            }
        };
        self.bookmarks().into_iter().map(heading).collect()
    }

    /// `outline`の`index`番目の見出しの、正確な位置。
    pub fn heading(&self, index: usize) -> Option<Destination> {
        let (bookmark, _) = *self.bookmarks().get(index)?;
        unsafe { self.destination(self.bookmark_dest(bookmark)?) }
    }

    /// 目次の見出しと階層を、上から順に並べる。
    fn bookmarks(&self) -> Vec<(Handle, usize)> {
        /// 壊れたPDFで終わらなくなるのを防ぐ。
        const MOST: usize = 20_000;
        const DEEPEST: usize = 32;
        let mut found = Vec::new();
        let first = |parent| unsafe { (self.api.first_bookmark)(self.handle, parent) };
        // 各階層で、次に見る見出し。
        let mut nexts = vec![first(ptr::null_mut())];
        while let Some(next) = nexts.last_mut() {
            let bookmark = *next;
            if bookmark.is_null() || found.len() >= MOST {
                nexts.pop();
                continue;
            }
            *next = unsafe { (self.api.next_bookmark)(self.handle, bookmark) };
            found.push((bookmark, nexts.len() - 1));
            if nexts.len() < DEEPEST {
                nexts.push(first(bookmark));
            }
        }
        found
    }

    unsafe fn bookmark_dest(&self, bookmark: Handle) -> Option<Handle> {
        unsafe {
            let mut dest = (self.api.bookmark_dest)(self.handle, bookmark);
            let action = (self.api.bookmark_action)(bookmark);
            if dest.is_null() && !action.is_null() && (self.api.action_type)(action) == GOTO {
                dest = (self.api.action_dest)(self.handle, action);
            }
            (!dest.is_null()).then_some(dest)
        }
    }

    unsafe fn title(&self, bookmark: Handle) -> String {
        unsafe {
            let read = self.api.bookmark_title;
            let length = read(bookmark, ptr::null_mut(), 0) as usize;
            let mut units = vec![0_u16; length.div_ceil(2)];
            read(bookmark, units.as_mut_ptr().cast(), length as u32);
            // 最後の0と、改行などを除く。
            let title = String::from_utf16_lossy(&units);
            let words = title.split(|c: char| c.is_control() || c.is_whitespace());
            let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
            words.join(" ")
        }
    }

    unsafe fn target(&self, link: Handle) -> Option<Target> {
        const URI: u32 = 3;
        unsafe {
            let mut dest = (self.api.link_dest)(self.handle, link);
            let action = (self.api.link_action)(link);
            if dest.is_null() && !action.is_null() {
                match (self.api.action_type)(action) {
                    GOTO => dest = (self.api.action_dest)(self.handle, action),
                    URI => return self.url(action).map(Target::Url),
                    _ => {}
                }
            }
            if dest.is_null() {
                return None;
            }
            self.destination(dest).map(Target::Place)
        }
    }

    unsafe fn url(&self, action: Handle) -> Option<String> {
        unsafe {
            let read = self.api.action_url;
            let length = read(self.handle, action, ptr::null_mut(), 0);
            let mut bytes = vec![0; length as usize];
            read(self.handle, action, bytes.as_mut_ptr().cast(), length);
            // 最後の0を除く。
            bytes.pop();
            String::from_utf8(bytes).ok()
        }
    }

    unsafe fn destination(&self, dest: Handle) -> Option<Destination> {
        unsafe {
            let page = usize::try_from((self.api.dest_page)(self.handle, dest)).ok()?;
            let (x, y) = self.point(dest);
            (page < self.sizes.len()).then_some(Destination { page, x, y })
        }
    }

    /// 飛び先に書かれている横と縦の位置。PDFの座標（左下が原点）のまま返す。
    unsafe fn point(&self, dest: Handle) -> (Option<f32>, Option<f32>) {
        const FIT_H: u32 = 3;
        const FIT_R: u32 = 5;
        const FIT_BH: u32 = 7;
        unsafe {
            let (mut count, mut view) = (0, [0.0; 4]);
            match (self.api.dest_view)(dest, &mut count, view.as_mut_ptr()) {
                FIT_H | FIT_BH if count > 0 => (None, Some(view[0])),
                FIT_R => (Some(view[0]), Some(view[3])),
                _ => {
                    let (mut has_x, mut has_y, mut has_zoom) = (0, 0, 0);
                    let (mut x, mut y, mut zoom) = (0.0, 0.0, 0.0);
                    (self.api.dest_location)(
                        dest,
                        &mut has_x,
                        &mut has_y,
                        &mut has_zoom,
                        &mut x,
                        &mut y,
                        &mut zoom,
                    );
                    ((has_x != 0).then_some(x), (has_y != 0).then_some(y))
                }
            }
        }
    }

    /// 飛び先で光らせる範囲。推定できなければ、その高さの横帯にする。
    pub fn spotlight(&self, to: Destination) -> Option<Spotlight> {
        /// 横帯の、飛び先より上と下の高さ（ポイント）。
        const BAND: (f32, f32) = (2.0, 16.0);
        /// 行の書き出しとして読む、文字のかたまりの数。
        const PARTS: usize = 6;
        let page = self.page(to.page)?;
        let point = page.point(to.x.unwrap_or(0.0).into(), to.y.unwrap_or(0.0).into());
        let x = to.x.map(|_| point.0.clamp(0.0, page.size.width));
        let y = to.y.map(|_| point.1.clamp(0.0, page.size.height));
        let found = y.and_then(|y| {
            let text = page.text()?;
            let rects = text.rects();
            let areas = page.areas(&rects);
            let boxes = text.boxes();
            // 推定では行にまとめた範囲を渡されるので、その中のかたまりを左から順に読む。
            let read = |line: Area| {
                let inside = rects.iter().zip(&areas).filter(|(_, area)| {
                    line.contains(
                        (area.left + area.right) / 2.0,
                        (area.top + area.bottom) / 2.0,
                    )
                });
                let mut inside: Vec<_> = inside.collect();
                inside.sort_by(|a, b| a.1.left.total_cmp(&b.1.left));
                let parts = inside.iter().take(PARTS);
                let parts: Vec<_> = parts.map(|(rect, _)| read(&boxes, **rect)).collect();
                parts.join(" ")
            };
            estimate(x, y, &areas, &page.shapes(), read)
        });
        let y = y.unwrap_or(0.0);
        let band = Area {
            left: 0.0,
            top: (y - BAND.0).max(0.0),
            right: page.size.width,
            bottom: (y + BAND.1).min(page.size.height),
        };
        Some(Spotlight {
            page: to.page,
            area: found.unwrap_or(band),
            band: found.is_none(),
        })
    }

    /// 参照先の範囲を、同じ段の文章の左右の端まで広げる。`down`は、上端から調べる高さ。
    pub fn column(&self, spotlight: Spotlight, down: f32) -> Area {
        let texts = self
            .page(spotlight.page)
            .and_then(|page| Some(page.areas(&page.text()?.rects())));
        column(spotlight.area, down, &texts.unwrap_or_default())
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        // 文書より先に閉じる。
        self.rest();
        unsafe { (self.api.close_document)(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 開けない理由を言葉で知らせる() {
        assert!(reason(3).contains("PDFとして読めない"));
        assert!(reason(4).contains("パスワード"));
        assert!(reason(5).contains("暗号化"));
        assert!(reason(1).contains("エラー1"));
    }

    #[test]
    fn 四角形の中の文字だけを順に読む() {
        let row = |text: &str, bottom: f64| {
            let own = |(index, char): (usize, char)| {
                let left = index as f64 * 10.0;
                (char, [left, bottom + 12.0, left + 10.0, bottom - 2.0])
            };
            text.chars().enumerate().map(own).collect::<Vec<_>>()
        };
        let boxes = [row("Fig. 1", 100.0), row("本文", 86.0)].concat();
        // 高さの低い文字だけのかたまりでも読める。
        assert_eq!(read(&boxes, [0.0, 107.0, 40.0, 100.0]), "Fig.");
        assert_eq!(read(&boxes, [30.0, 101.0, 40.0, 100.0]), ".");
        assert_eq!(read(&boxes, [0.0, 95.0, 20.0, 86.0]), "本文");
    }

    #[test]
    fn 部首の記号は同じ形の漢字として読む() {
        // 順に「⽂字、⼾、⿊、⻑」。
        let codes = [0x2F42, 0x5B57, 0x2F3E, 0x2FCA, 0x2ED1];
        let text: String = characters(&codes).iter().map(|(_, char)| char).collect();
        assert_eq!(text, "文字戸黒長");
    }

    #[test]
    fn 二つに分かれた文字を一つにまとめる() {
        let codes = [0x91CE, 0xD842, 0xDFB7, 0xDFB7, 0x41];
        assert_eq!(characters(&codes), [(0, '野'), (2, '𠮷'), (4, 'A')]);
    }
}
