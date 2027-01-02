//! PDFエンジン。PDFiumに触るのはこのファイルだけにし、ほかのエンジンへ替えられるようにする。
//!
//! PDFiumはスレッドセーフではない。`Document`は作ったスレッドだけで使う（`Send`ではない）。

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    env,
    ffi::{CString, c_char, c_int, c_void},
    ptr,
    rc::Rc,
};

use libloading::Library;

use crate::{
    layout::Region,
    outline::Heading,
    target::{Area, Destination, Link, Spotlight, Target, column, estimate, gap},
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
/// ページに置かれているもののうち、文字のかたまり。
const TEXT: c_int = 1;
/// 埋め込んだ図（Form XObject）の入れ子をたどる深さの上限。
const MAX_FORM_DEPTH: usize = 32;

/// 壊れたページで割り算やレイアウト計算が壊れないようにする。
fn sanitize_size(width: f32, height: f32) -> PageSize {
    let length = |value: f32| {
        if value.is_finite() {
            value.max(1.0)
        } else {
            1.0
        }
    };
    PageSize {
        width: length(width),
        height: length(height),
    }
}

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

/// PDFの座標（左下が原点）での範囲。左、上、右、下の順。
type Rect = [f64; 4];

/// 両方を囲む範囲。
fn union(a: Rect, b: Rect) -> Rect {
    [
        a[0].min(b[0]),
        a[1].max(b[1]),
        a[2].max(b[2]),
        a[3].min(b[3]),
    ]
}

/// 重なる部分。重ならなければ、左右か上下が逆になる。
fn overlap(a: Rect, b: Rect) -> Rect {
    [
        a[0].max(b[0]),
        a[1].min(b[1]),
        a[2].min(b[2]),
        a[3].max(b[3]),
    ]
}

/// 点をすべて囲む範囲。
fn around(points: impl IntoIterator<Item = (f32, f32)>) -> Option<Rect> {
    let points = points.into_iter().map(|(x, y)| (x.into(), y.into()));
    points.map(|(x, y)| [x, y, x, y]).reduce(union)
}

/// 座標の変え方。PDFiumの`FS_MATRIX`と同じ並び。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Matrix {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Matrix {
    const SAME: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn point(self, (x, y): (f32, f32)) -> (f32, f32) {
        (
            x * self.a + y * self.c + self.e,
            x * self.b + y * self.d + self.f,
        )
    }

    /// 先に`self`で変え、その後に`next`で変える。
    fn then(self, next: Self) -> Self {
        let (e, f) = next.point((self.e, self.f));
        let turn = Self {
            e: 0.0,
            f: 0.0,
            ..next
        };
        let ((a, b), (c, d)) = (turn.point((self.a, self.b)), turn.point((self.c, self.d)));
        Self { a, b, c, d, e, f }
    }
}

/// 使う関数だけを集めた表。`_lib`より長く使ってはいけない。
struct Api {
    load_document: unsafe extern "C" fn(*const u8, usize, *const c_char) -> Handle,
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
    ink_box: unsafe extern "C" fn(Handle, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int,
    char_object: unsafe extern "C" fn(Handle, c_int) -> Handle,
    is_generated: unsafe extern "C" fn(Handle, c_int) -> c_int,
    page_box: unsafe extern "C" fn(Handle, *mut RectF) -> c_int,
    count_objects: unsafe extern "C" fn(Handle) -> c_int,
    get_object: unsafe extern "C" fn(Handle, c_int) -> Handle,
    object_type: unsafe extern "C" fn(Handle) -> c_int,
    object_bounds: unsafe extern "C" fn(Handle, *mut f32, *mut f32, *mut f32, *mut f32) -> c_int,
    object_matrix: unsafe extern "C" fn(Handle, *mut Matrix) -> c_int,
    count_inner: unsafe extern "C" fn(Handle) -> c_int,
    get_inner: unsafe extern "C" fn(Handle, u32) -> Handle,
    get_clip: unsafe extern "C" fn(Handle) -> Handle,
    count_clips: unsafe extern "C" fn(Handle) -> c_int,
    count_segments: unsafe extern "C" fn(Handle, c_int) -> c_int,
    get_segment: unsafe extern "C" fn(Handle, c_int, c_int) -> Handle,
    segment_point: unsafe extern "C" fn(Handle, *mut f32, *mut f32) -> c_int,
    next_link: unsafe extern "C" fn(Handle, *mut c_int, *mut Handle) -> c_int,
    link_rect: unsafe extern "C" fn(Handle, *mut RectF) -> c_int,
    link_dest: unsafe extern "C" fn(Handle, Handle) -> Handle,
    link_action: unsafe extern "C" fn(Handle) -> Handle,
    link_annot: unsafe extern "C" fn(Handle, Handle) -> Handle,
    close_annot: unsafe extern "C" fn(Handle),
    annot_has: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    annot_color:
        unsafe extern "C" fn(Handle, c_int, *mut u32, *mut u32, *mut u32, *mut u32) -> c_int,
    action_type: unsafe extern "C" fn(Handle) -> u32,
    action_dest: unsafe extern "C" fn(Handle, Handle) -> Handle,
    action_url: unsafe extern "C" fn(Handle, Handle, *mut c_void, u32) -> u32,
    first_bookmark: unsafe extern "C" fn(Handle, Handle) -> Handle,
    next_bookmark: unsafe extern "C" fn(Handle, Handle) -> Handle,
    bookmark_title: unsafe extern "C" fn(Handle, *mut c_void, u32) -> u32,
    page_label: unsafe extern "C" fn(Handle, c_int, *mut c_void, u32) -> u32,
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
    handle: RefCell<Option<Handle>>,
    password: Option<CString>,
    sizes: Vec<PageSize>,
    /// 開いたままのページ。最後に使ったものほど後ろにある。
    pages: RefCell<Vec<Rc<Page>>>,
    /// PDFiumが読み続けるので、文書を閉じるまで残す。
    _data: Vec<u8>,
}

impl Document {
    /// `password`は、パスワードが要るPDFのときだけ使われる。
    pub fn open(data: Vec<u8>, password: Option<&str>) -> Result<Self, Trouble> {
        // 途中に0を含むパスワードはないので、違っているものとして扱う。
        let password = password.map(CString::new).transpose();
        let password = password.map_err(|_| Trouble::Locked)?;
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
            let load_document: unsafe extern "C" fn(*const u8, usize, *const c_char) -> Handle =
                symbol!(b"FPDF_LoadMemDocument64\0");
            let last_error: unsafe extern "C" fn() -> u32 = symbol!(b"FPDF_GetLastError\0");
            let page_count: unsafe extern "C" fn(Handle) -> c_int = symbol!(b"FPDF_GetPageCount\0");
            let page_size: unsafe extern "C" fn(Handle, c_int, *mut SizeF) -> c_int =
                symbol!(b"FPDF_GetPageSizeByIndexF\0");
            let api = Api {
                load_document,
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
                ink_box: symbol!(b"FPDFText_GetCharBox\0"),
                char_object: symbol!(b"FPDFText_GetTextObject\0"),
                is_generated: symbol!(b"FPDFText_IsGenerated\0"),
                page_box: symbol!(b"FPDF_GetPageBoundingBox\0"),
                count_objects: symbol!(b"FPDFPage_CountObjects\0"),
                get_object: symbol!(b"FPDFPage_GetObject\0"),
                object_type: symbol!(b"FPDFPageObj_GetType\0"),
                object_bounds: symbol!(b"FPDFPageObj_GetBounds\0"),
                object_matrix: symbol!(b"FPDFPageObj_GetMatrix\0"),
                count_inner: symbol!(b"FPDFFormObj_CountObjects\0"),
                get_inner: symbol!(b"FPDFFormObj_GetObject\0"),
                get_clip: symbol!(b"FPDFPageObj_GetClipPath\0"),
                count_clips: symbol!(b"FPDFClipPath_CountPaths\0"),
                count_segments: symbol!(b"FPDFClipPath_CountPathSegments\0"),
                get_segment: symbol!(b"FPDFClipPath_GetPathSegment\0"),
                segment_point: symbol!(b"FPDFPathSegment_GetPoint\0"),
                next_link: symbol!(b"FPDFLink_Enumerate\0"),
                link_rect: symbol!(b"FPDFLink_GetAnnotRect\0"),
                link_dest: symbol!(b"FPDFLink_GetDest\0"),
                link_action: symbol!(b"FPDFLink_GetAction\0"),
                link_annot: symbol!(b"FPDFLink_GetAnnot\0"),
                close_annot: symbol!(b"FPDFPage_CloseAnnot\0"),
                annot_has: symbol!(b"FPDFAnnot_HasKey\0"),
                annot_color: symbol!(b"FPDFAnnot_GetColor\0"),
                action_type: symbol!(b"FPDFAction_GetType\0"),
                action_dest: symbol!(b"FPDFAction_GetDest\0"),
                action_url: symbol!(b"FPDFAction_GetURIPath\0"),
                first_bookmark: symbol!(b"FPDFBookmark_GetFirstChild\0"),
                next_bookmark: symbol!(b"FPDFBookmark_GetNextSibling\0"),
                bookmark_title: symbol!(b"FPDFBookmark_GetTitle\0"),
                page_label: symbol!(b"FPDF_GetPageLabel\0"),
                bookmark_dest: symbol!(b"FPDFBookmark_GetDest\0"),
                bookmark_action: symbol!(b"FPDFBookmark_GetAction\0"),
                dest_page: symbol!(b"FPDFDest_GetDestPageIndex\0"),
                dest_view: symbol!(b"FPDFDest_GetView\0"),
                dest_location: symbol!(b"FPDFDest_GetLocationInPage\0"),
                _lib: lib,
            };

            init();
            let handle = (api.load_document)(
                data.as_ptr(),
                data.len(),
                password.as_ref().map_or(ptr::null(), |own| own.as_ptr()),
            );
            if handle.is_null() {
                return Err(reason(last_error()));
            }
            let sizes = (0..page_count(handle))
                .map(|page| {
                    let mut size = SizeF::default();
                    if page_size(handle, page, &mut size) == 0 {
                        sanitize_size(0.0, 0.0)
                    } else {
                        sanitize_size(size.width, size.height)
                    }
                })
                .collect();
            Ok(Self {
                api: Rc::new(api),
                handle: RefCell::new(Some(handle)),
                password,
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
        let (rw, rh) = (region.x.len(), region.y.len());
        let empty = || Raster {
            width: 0,
            rgba: Vec::new(),
        };
        let Some(bytes) = rw.checked_mul(rh).and_then(|n| n.checked_mul(4)) else {
            return empty();
        };
        let (Ok(w), Ok(h), Ok(full_w), Ok(full_h), Ok(x0), Ok(y0)) = (
            c_int::try_from(rw),
            c_int::try_from(rh),
            c_int::try_from(width),
            c_int::try_from(height),
            c_int::try_from(region.x.start),
            c_int::try_from(region.y.start),
        ) else {
            return empty();
        };
        let Some(stride) = w.checked_mul(4) else {
            return empty();
        };
        if w == 0 || h == 0 || full_w == 0 || full_h == 0 {
            return empty();
        }
        let mut rgba = vec![0xFF; bytes];
        let (left, top) = (-x0, -y0);
        if let Some(page) = self.page(page) {
            unsafe {
                let bitmap =
                    (self.api.create_bitmap)(w, h, FORMAT_BGRA, rgba.as_mut_ptr().cast(), stride);
                if !bitmap.is_null() {
                    let flags = DRAW_ANNOTATIONS | REVERSE_BYTE_ORDER;
                    (self.api.render)(bitmap, page.handle, left, top, full_w, full_h, 0, flags);
                    (self.api.destroy_bitmap)(bitmap);
                }
            }
        }
        Raster { width: rw, rgba }
    }
}

/// 開いているページ。使い終わると閉じる。`Document`より長く使ってはいけない。
struct Page {
    api: Rc<Api>,
    index: usize,
    handle: Handle,
    size: PageSize,
    seen: OnceCell<Seen>,
}

/// ページに置かれているもののうち、切り抜かれずに見えている範囲。
/// ほかの紙面から図を切り抜いて載せたPDFには、見えない部分も丸ごと入っている。
#[derive(Default)]
struct Seen {
    /// 文字以外のもの（画像、線、埋め込んだ図）。
    shapes: Vec<Rect>,
    /// 一部か全部が見えない文字のかたまりと、見えている範囲。
    clips: HashMap<Handle, Rect>,
}

impl Seen {
    /// `object`に含まれる、`rect`にある文字が見えないか。
    fn hides(&self, object: Handle, [left, top, right, bottom]: Rect) -> bool {
        let (x, y) = (f64::midpoint(left, right), f64::midpoint(top, bottom));
        let clip = self.clips.get(&object);
        clip.is_some_and(|clip| {
            !(clip[0]..=clip[2]).contains(&x) || !(clip[3]..=clip[1]).contains(&y)
        })
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { (self.api.close_page)(self.handle) }
    }
}

/// ページの文字。使い終わると閉じる。
struct Text<'a> {
    api: &'a Api,
    seen: &'a Seen,
    handle: Handle,
}

struct Letter {
    char: char,
    /// 字の形にかかわらず、行の高さいっぱいの枠。
    rect: Rect,
    /// PDFにはなく、PDFiumが補った空白や改行か。
    generated: bool,
    /// 切り抜かれて見えないか。
    hidden: bool,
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
    fn areas(&self, rects: &[Rect]) -> Vec<Area> {
        let area = |[left, top, right, bottom]: &Rect| self.area(*left, *top, *right, *bottom);
        rects.iter().map(area).collect()
    }

    fn text(&self) -> Option<Text<'_>> {
        let handle = unsafe { (self.api.load_text)(self.handle) };
        (!handle.is_null()).then(|| Text {
            api: &self.api,
            seen: self.seen(),
            handle,
        })
    }

    /// 文字以外（画像、線、埋め込んだ図）の、見えている範囲。
    fn shapes(&self) -> Vec<Area> {
        self.areas(&self.seen().shapes)
    }

    fn seen(&self) -> &Seen {
        self.seen.get_or_init(|| {
            let mut seen = Seen::default();
            // 読めなければこのまま残り、どこも切り抜かれていないことになる。
            let mut page = RectF {
                left: f32::MIN,
                top: f32::MAX,
                right: f32::MAX,
                bottom: f32::MIN,
            };
            unsafe {
                (self.api.page_box)(self.handle, &mut page);
                let page = [page.left, page.top, page.right, page.bottom].map(f64::from);
                for index in 0..(self.api.count_objects)(self.handle) {
                    let object = (self.api.get_object)(self.handle, index);
                    let rect = self.look(object, Matrix::SAME, page, &mut seen.clips, 0);
                    if (self.api.object_type)(object) != TEXT {
                        seen.shapes.extend(rect);
                    }
                }
            }
            seen
        })
    }

    /// `object`の見えている範囲。埋め込んだ図は、中のものを1つずつ調べる。
    /// `place`は、`object`の座標からページの座標への変え方。`limit`は、外側の切り抜きの枠。
    unsafe fn look(
        &self,
        object: Handle,
        place: Matrix,
        limit: Rect,
        clips: &mut HashMap<Handle, Rect>,
        depth: usize,
    ) -> Option<Rect> {
        const FORM: c_int = 5;
        if object.is_null() {
            return None;
        }
        unsafe {
            let kind = (self.api.object_type)(object);
            if kind == FORM && depth >= MAX_FORM_DEPTH {
                return None;
            }
            let limit = self.clip(object, place, limit);
            if kind == FORM {
                let mut own = Matrix::SAME;
                (self.api.object_matrix)(object, &mut own);
                let place = own.then(place);
                let inner = (0..(self.api.count_inner)(object)).filter_map(|index| {
                    let inner = (self.api.get_inner)(object, index as u32);
                    self.look(inner, place, limit, clips, depth + 1)
                });
                return inner.reduce(union);
            }
            let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
            if (self.api.object_bounds)(object, &mut l, &mut b, &mut r, &mut t) == 0 {
                return None;
            }
            let whole = around([(l, b), (l, t), (r, b), (r, t)].map(|to| place.point(to)))?;
            let rect = overlap(whole, limit);
            if kind == TEXT && rect != whole {
                clips.insert(object, limit);
            }
            (rect[0] <= rect[2] && rect[3] <= rect[1]).then_some(rect)
        }
    }

    /// `limit`を、`object`の切り抜きの枠で狭める。四角形でない枠は、囲む四角形とみなす。
    unsafe fn clip(&self, object: Handle, place: Matrix, limit: Rect) -> Rect {
        /// これより複雑な枠は、読むのに時間がかかるので、ないものとみなす。
        const COMPLEX: c_int = 64;
        unsafe {
            let clip = (self.api.get_clip)(object);
            let corners = |path| {
                let count = (self.api.count_segments)(clip, path);
                let point = move |index| {
                    let (mut x, mut y) = (0.0, 0.0);
                    let segment = (self.api.get_segment)(clip, path, index);
                    (self.api.segment_point)(segment, &mut x, &mut y);
                    place.point((x, y))
                };
                let count = if count > COMPLEX { 0 } else { count };
                around((0..count).map(point))
            };
            let paths = 0..(self.api.count_clips)(clip);
            paths.filter_map(corners).fold(limit, overlap)
        }
    }
}

impl Text<'_> {
    fn count(&self) -> c_int {
        unsafe { (self.api.count_chars)(self.handle) }.max(0)
    }

    /// PDFにはなく、PDFiumが補った空白や改行か。
    fn is_generated(&self, index: c_int) -> bool {
        unsafe { (self.api.is_generated)(self.handle, index) == 1 }
    }

    fn is_hidden(&self, index: c_int, rect: Rect) -> bool {
        self.seen
            .hides(unsafe { (self.api.char_object)(self.handle, index) }, rect)
    }

    /// 見えている文字のかたまり（1つの命令で書かれた文字）ごとに、字の形を囲む範囲を返す。
    fn rects(&self) -> Vec<Rect> {
        /// これより小さいものは、字の形がない。
        const EMPTY: f64 = 0.01;
        let mut found: Vec<(Handle, Rect)> = Vec::new();
        for index in 0..self.count() {
            let [mut l, mut t, mut r, mut b] = [0.0; 4];
            let object = unsafe {
                (self.api.ink_box)(self.handle, index, &mut l, &mut r, &mut b, &mut t);
                (self.api.char_object)(self.handle, index)
            };
            let empty = r - l < EMPTY || t - b < EMPTY;
            if empty || self.is_generated(index) || self.seen.hides(object, [l, t, r, b]) {
                continue;
            }
            match found.last_mut() {
                Some((last, rect)) if *last == object => *rect = union(*rect, [l, t, r, b]),
                _ => found.push((object, [l, t, r, b])),
            }
        }
        found.into_iter().map(|(_, rect)| rect).collect()
    }

    /// 文字を、PDFに書かれた順に読む。
    fn letters(&self) -> Vec<Letter> {
        let code = |index| unsafe { (self.api.get_char)(self.handle, index) };
        let codes: Vec<_> = (0..self.count()).map(code).collect();
        let mut hidden = false;
        let letter = |(index, char)| {
            let mut rect = RectF::default();
            let index = index as c_int;
            unsafe { (self.api.char_box)(self.handle, index, &mut rect) };
            let rect = [rect.left, rect.top, rect.right, rect.bottom].map(f64::from);
            let generated = self.is_generated(index);
            // 補われた空白や改行は、前の文字に合わせる。
            if !generated {
                hidden = self.is_hidden(index, rect);
            }
            Letter {
                char,
                rect,
                generated,
                hidden,
            }
        };
        characters(&codes).into_iter().map(letter).collect()
    }

    /// 選んだり検索したりする文字。見えない文字は改行にして、前後の文字をつなげない。
    fn glyphs(&self, page: &Page) -> Vec<Glyph> {
        let glyph = |letter: Letter| {
            let [left, top, right, bottom] = letter.rect;
            Glyph {
                char: if letter.hidden { '\n' } else { letter.char },
                area: page.area(left, top, right, bottom),
                generated: letter.generated || letter.hidden,
            }
        };
        self.letters().into_iter().map(glyph).collect()
    }

    /// 見えている文字と、その枠。左右は字の形に合わせ、全角かっこなど端の字も拾う。
    fn boxes(&self) -> Vec<(char, Rect)> {
        let code = |index| unsafe { (self.api.get_char)(self.handle, index) };
        let codes: Vec<_> = (0..self.count()).map(code).collect();
        let mut hidden = false;
        let mut found = Vec::new();
        for (index, char) in characters(&codes) {
            let index = index as c_int;
            let mut loose = RectF::default();
            let [mut l, mut t, mut r, mut b] = [0.0; 4];
            unsafe {
                (self.api.char_box)(self.handle, index, &mut loose);
                (self.api.ink_box)(self.handle, index, &mut l, &mut r, &mut b, &mut t);
            }
            let loose = [loose.left, loose.top, loose.right, loose.bottom].map(f64::from);
            let generated = self.is_generated(index);
            if !generated {
                hidden = self.is_hidden(index, loose);
            }
            if !hidden {
                found.push((char, read_box(loose, [l, t, r, b], generated)));
            }
        }
        found
    }
}

/// 文字を読む判定に使う枠。字の形があれば左右だけそれに合わせ、全角かっこなど端の字も拾う。
fn read_box(loose: Rect, ink: Rect, generated: bool) -> Rect {
    const EMPTY: f64 = 0.01;
    let [l, t, r, b] = ink;
    if !generated && r - l >= EMPTY && t - b >= EMPTY {
        [l, loose[1], r, loose[3]]
    } else {
        loose
    }
}

/// 四角形の中の、最初の何文字かを読む。
fn read(boxes: &[(char, Rect)], rect: Rect) -> String {
    const LIMIT: usize = 64;
    let [left, top, right, bottom] = rect;
    let height = f64::midpoint(top, bottom);
    // 文字の枠は、字の形にかかわらず行の高さいっぱいにある。
    let inside = |(_, [l, t, r, b]): &&(char, Rect)| {
        (left..=right).contains(&f64::midpoint(*l, *r)) && (*b..=*t).contains(&height)
    };
    let chars = boxes.iter().filter(inside).map(|(char, _)| char);
    chars.take(LIMIT).collect()
}

/// PDFを開けない理由。
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// パスワードがないか、違っている。
    Locked,
    Other(String),
}

impl From<String> for Trouble {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

/// PDFを開けなかった理由。番号は、PDFiumの`fpdfview.h`に合わせてある。
fn reason(code: u32) -> Trouble {
    let text = match code {
        4 => return Trouble::Locked,
        3 => "PDFとして読めない。壊れているか、書き出しの途中".to_owned(),
        5 => "対応していない方式で暗号化されているので、開けない".to_owned(),
        _ => format!("PDFを開けない（PDFiumのエラー{code}）"),
    };
    Trouble::Other(text)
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
            let page = self.load(index)?;
            if pages.len() >= KEEP {
                pages.remove(0);
            }
            Rc::new(page)
        };
        pages.push(Rc::clone(&page));
        Some(page)
    }

    fn doc_handle(&self) -> Option<Handle> {
        if let Some(handle) = *self.handle.borrow() {
            return Some(handle);
        }
        let password = self
            .password
            .as_ref()
            .map_or(ptr::null(), |own| own.as_ptr());
        let handle =
            unsafe { (self.api.load_document)(self._data.as_ptr(), self._data.len(), password) };
        (!handle.is_null()).then(|| {
            *self.handle.borrow_mut() = Some(handle);
            handle
        })
    }

    fn load(&self, index: usize) -> Option<Page> {
        let size = *self.sizes.get(index)?;
        let doc = self.doc_handle()?;
        let handle = unsafe { (self.api.load_page)(doc, index as c_int) };
        (!handle.is_null()).then(|| Page {
            api: Rc::clone(&self.api),
            index,
            handle,
            size,
            seen: OnceCell::new(),
        })
    }

    /// 開いたままのページを閉じて、メモリを返す。
    pub fn rest(&self) {
        self.pages.borrow_mut().clear();
    }

    /// 開いたままのページとPDFiumの文書を閉じ、展開済みのキャッシュも返す。
    /// PDFのバイト列は残すので、次に使うときにディスクを読まずに開き直せる。
    pub fn sleep(&self) {
        self.rest();
        debug_assert!(self.pages.borrow().is_empty());
        if let Some(handle) = self.handle.borrow_mut().take() {
            unsafe { (self.api.close_document)(handle) };
        }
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
        self.page(page)
            .map_or_else(Vec::new, |page| self.links_on(&page))
    }

    /// `links`と同じ。見ているページを開いたままにしておくために、読んだらすぐ閉じる。
    pub fn links_aside(&self, page: usize) -> Vec<Link> {
        let open = self.pages.borrow().iter().any(|own| own.index == page);
        if open {
            return self.links(page);
        }
        self.load(page)
            .map_or_else(Vec::new, |page| self.links_on(&page))
    }

    fn links_on(&self, page: &Page) -> Vec<Link> {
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
                    let color = self.color(page.handle, link);
                    links.push(Link {
                        area,
                        target,
                        color,
                    });
                }
            }
        }
        links
    }

    /// 目次の見出し。ページを読み込まずに済ませるので、位置はおおよその値になる。
    pub fn outline(&self) -> Vec<Heading> {
        let Some(doc) = self.doc_handle() else {
            return Vec::new();
        };
        let heading = |(bookmark, level)| unsafe {
            let place = self.bookmark_dest(bookmark).and_then(|dest| {
                let page = usize::try_from((self.api.dest_page)(doc, dest)).ok()?;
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
        let Some(doc) = self.doc_handle() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let first = |parent| unsafe { (self.api.first_bookmark)(doc, parent) };
        // 各階層で、次に見る見出し。
        let mut nexts = vec![first(ptr::null_mut())];
        while let Some(next) = nexts.last_mut() {
            let bookmark = *next;
            if bookmark.is_null() || found.len() >= MOST {
                nexts.pop();
                continue;
            }
            *next = unsafe { (self.api.next_bookmark)(doc, bookmark) };
            found.push((bookmark, nexts.len() - 1));
            if nexts.len() < DEEPEST {
                nexts.push(first(bookmark));
            }
        }
        found
    }

    unsafe fn bookmark_dest(&self, bookmark: Handle) -> Option<Handle> {
        let doc = self.doc_handle()?;
        unsafe {
            let mut dest = (self.api.bookmark_dest)(doc, bookmark);
            let action = (self.api.bookmark_action)(bookmark);
            if dest.is_null() && !action.is_null() && (self.api.action_type)(action) == GOTO {
                dest = (self.api.action_dest)(doc, action);
            }
            (!dest.is_null()).then_some(dest)
        }
    }

    unsafe fn title(&self, bookmark: Handle) -> String {
        let read = self.api.bookmark_title;
        words(|buffer, length| unsafe { read(bookmark, buffer, length) })
    }

    /// 各ページに印刷された番号。どのページも先頭から数えた番号と同じなら、空にする。
    pub fn labels(&self) -> Vec<String> {
        let Some(doc) = self.doc_handle() else {
            return Vec::new();
        };
        let read = self.api.page_label;
        let label = |page| words(|buffer, length| unsafe { read(doc, page, buffer, length) });
        let labels: Vec<_> = (0..self.sizes.len() as c_int).map(label).collect();
        let mut pages = labels.iter().zip(1..);
        let same = pages.all(|(label, page)| label.is_empty() || *label == page.to_string());
        if same { Vec::new() } else { labels }
    }

    /// リンクの枠の色。書かれていなければ`None`。
    unsafe fn color(&self, page: Handle, link: Handle) -> Option<[u8; 3]> {
        const FRAME: c_int = 0;
        let api = &self.api;
        unsafe {
            let annot = (api.link_annot)(page, link);
            if annot.is_null() {
                return None;
            }
            let [mut r, mut g, mut b, mut a] = [0; 4];
            // 書かれていないと、PDFiumが決めた色が返るので、先に確かめる。
            let found = (api.annot_has)(annot, c"C".as_ptr()) != 0
                && (api.annot_color)(annot, FRAME, &mut r, &mut g, &mut b, &mut a) != 0;
            (api.close_annot)(annot);
            found.then_some([r, g, b].map(|part| part.min(255) as u8))
        }
    }

    unsafe fn target(&self, link: Handle) -> Option<Target> {
        const URI: u32 = 3;
        let doc = self.doc_handle()?;
        unsafe {
            let mut dest = (self.api.link_dest)(doc, link);
            let action = (self.api.link_action)(link);
            if dest.is_null() && !action.is_null() {
                match (self.api.action_type)(action) {
                    GOTO => dest = (self.api.action_dest)(doc, action),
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
        let doc = self.doc_handle()?;
        unsafe {
            let read = self.api.action_url;
            let length = read(doc, action, ptr::null_mut(), 0);
            let mut bytes = vec![0; length as usize];
            read(doc, action, bytes.as_mut_ptr().cast(), length);
            // 最後の0を除く。
            bytes.pop();
            String::from_utf8(bytes).ok()
        }
    }

    unsafe fn destination(&self, dest: Handle) -> Option<Destination> {
        let doc = self.doc_handle()?;
        unsafe {
            let page = usize::try_from((self.api.dest_page)(doc, dest)).ok()?;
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
        let text = page.text();
        let rects = text.as_ref().map(|text| text.rects()).unwrap_or_default();
        let areas = page.areas(&rects);
        let found = y.and_then(|y| {
            let boxes = text.as_ref()?.boxes();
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
        let area = found.map_or(band, |found| found.area);
        Some(Spotlight {
            page: to.page,
            area,
            title: found.and_then(|found| found.title),
            band: found.is_none(),
            gap: gap(area, &areas),
            lane: None,
            margin: areas.iter().map(|text| text.left).min_by(f32::total_cmp),
        })
    }

    /// 参照している所`area`を、参照先と同じように光らせるための範囲。
    pub fn origin(&self, page: usize, area: Area) -> Option<Spotlight> {
        self.sizes.get(page)?;
        // 文の途中なので、同じ行の文字にも重ならないように、行の間から着ける。
        let text = self.text(page);
        let track = text.track(area, false);
        Some(Spotlight {
            page,
            area,
            title: None,
            band: false,
            gap: track.map_or(area.bottom, |track| track.y),
            lane: track.and_then(|track| track.lane),
            margin: text.sides().map(|(left, _)| left),
        })
    }

    /// 参照先の範囲を、同じ段の文章の左右の端まで広げる。`down`は、上端から調べる高さ。
    pub fn column(&self, page: usize, area: Area, down: f32) -> Area {
        let texts = self
            .page(page)
            .and_then(|page| Some(page.areas(&page.text()?.rects())));
        column(area, down, &texts.unwrap_or_default())
    }
}

/// PDFiumから文字列を受け取り、改行などを空白1つに直す。`read`は、書き込む場所と大きさ（バイト）を
/// 渡すと、必要な大きさを返す。
fn words(read: impl Fn(*mut c_void, u32) -> u32) -> String {
    let length = read(ptr::null_mut(), 0);
    let mut units = vec![0_u16; (length as usize).div_ceil(2)];
    read(units.as_mut_ptr().cast(), length);
    // 最後の0も除く。
    let text = String::from_utf16_lossy(&units);
    let words = text.split(|c: char| c.is_control() || c.is_whitespace());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

impl Drop for Document {
    fn drop(&mut self) {
        self.sleep();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 開けない理由を言葉で知らせる() {
        let says = |code, part| matches!(reason(code), Trouble::Other(text) if text.contains(part));
        assert!(says(3, "PDFとして読めない"));
        assert!(says(5, "暗号化"));
        assert!(says(1, "エラー1"));
        assert_eq!(reason(4), Trouble::Locked);
    }

    /// 元の紙面の、`(20, 20)`から`(120, 80)`までだけを切り抜いて、1ページ目に載せたPDF。
    /// 線は切り抜きの外まで続き、「hidden」の行は切り抜きの外にある。
    fn clipped() -> Vec<u8> {
        let page = "BT /F 10 Tf 20 150 Td (before) Tj ET \
                    q 20 20 100 60 re W n 1 0 0 1 10 0 cm /X Do Q \
                    BT /F 10 Tf 20 5 Td (after) Tj ET";
        let inner = "0 50 m 400 50 l S BT /F 10 Tf 20 60 Td (shown) Tj 0 60 Td (hidden) Tj ET";
        let font = "/Resources << /Font << /F 5 0 R >> /XObject << /X 6 0 R >> >>";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] {font} /Contents 4 0 R >>"
            ),
            format!("<< /Length {} >> stream\n{page}\nendstream", page.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 400 400] {font} /Length {} >> stream\n{inner}\nendstream",
                inner.len()
            ),
        ];
        file(&objects, "")
    }

    /// `himitsu`で開く、白紙1ページのPDF。
    fn locked() -> Vec<u8> {
        const OWNER: &str = "2ecd56a7296fab0bf1687c64aa43f7bee02a7e764e93abf407139654e80916f2";
        const USER: &str = "f927c014c474d05255d419f58648bbfeffd0be4c58a8c2f5cebc8bd9068d35f2";
        const ID: &str = "30313233343536373839616263646566";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>".to_owned(),
            format!("<< /Filter /Standard /V 1 /R 2 /O <{OWNER}> /U <{USER}> /P -4 >>"),
        ];
        file(&objects, &format!("/Encrypt 4 0 R /ID [<{ID}> <{ID}>]"))
    }

    /// 部品を並べて、1つのPDFにする。
    fn file(objects: &[String], trailer: &str) -> Vec<u8> {
        let mut file = "%PDF-1.7\n".to_owned();
        let mut places = String::new();
        for (index, object) in objects.iter().enumerate() {
            places += &format!("{:010} 00000 n \n", file.len());
            file += &format!("{} 0 obj {object} endobj\n", index + 1);
        }
        let (count, start) = (objects.len() + 1, file.len());
        file += &format!("xref\n0 {count}\n0000000000 65535 f \n{places}");
        file += &format!(
            "trailer << /Size {count} /Root 1 0 R {trailer} >>\nstartxref\n{start}\n%%EOF"
        );
        file.into_bytes()
    }

    /// PDFiumを使えるようにする。なければ`false`。
    fn prepare() -> bool {
        // 2つのテストが同時にコピーしないようにする。
        static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *READY.get_or_init(|| {
            let dll = ".deps/pdfium/bin/pdfium.dll";
            if !std::path::Path::new(dll).exists() {
                println!("PDFiumがないので、確かめない");
                return false;
            }
            let beside = env::current_exe().unwrap().with_file_name("pdfium.dll");
            if !beside.exists() {
                std::fs::copy(dll, beside).unwrap();
            }
            true
        })
    }

    /// `depth`段だけ入れ子になったForm XObjectの中に線分を1本置いたPDF。
    fn nested_forms(depth: usize) -> Vec<u8> {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /X 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
            "<< /Length 5 >> stream\n/X Do\nendstream".to_owned(),
        ];
        for level in 0..depth {
            let next_id = 6 + level;
            let (resources, body) = if level + 1 < depth {
                (
                    format!("/Resources << /XObject << /X {next_id} 0 R >> >>"),
                    "/X Do",
                )
            } else {
                (String::new(), "10 50 m 190 50 l S")
            };
            objects.push(format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 200 200] {resources} /Length {} >> stream\n{body}\nendstream",
                body.len()
            ));
        }
        file(&objects, "")
    }

    #[test]
    fn 切り抜かれて見えない部分と正しいパスワード() {
        // PDFiumは同時に1つしか使えないので、1つのテストにまとめる。
        if prepare() {
            hides_clipped();
            opens_with_password();
            cuts_off_deep_forms();
            sleeps_and_reopens_from_memory();
        }
    }

    fn sleeps_and_reopens_from_memory() {
        let region = Region {
            x: crate::layout::Span { start: 0, end: 80 },
            y: crate::layout::Span { start: 0, end: 80 },
        };
        let document = Document::open(clipped(), None).unwrap();
        let before_text = document.text(0).copy(0..usize::MAX);
        let before_raster = document.render(0, 80, 80, region);
        assert!(document.handle.borrow().is_some());
        assert!(!document.pages.borrow().is_empty());

        document.sleep();
        assert!(document.handle.borrow().is_none());
        assert!(document.pages.borrow().is_empty());
        assert_eq!(document.sizes().len(), 1);

        assert_eq!(document.text(0).copy(0..usize::MAX), before_text);
        let after_raster = document.render(0, 80, 80, region);
        assert_eq!(after_raster.rgba, before_raster.rgba);
        assert!(document.handle.borrow().is_some());

        // パスワード付きのPDFも、休止後にメモリ上のデータとパスワードで開き直せる。
        let secret = Document::open(locked(), Some("himitsu")).unwrap();
        secret.sleep();
        assert!(secret.handle.borrow().is_none());
        let rendered = secret.render(0, 80, 120, region);
        assert_eq!(rendered.width, 80);
        assert!(secret.handle.borrow().is_some());
    }

    fn cuts_off_deep_forms() {
        let shallow = Document::open(nested_forms(2), None).unwrap();
        assert_eq!(shallow.page(0).unwrap().shapes().len(), 1);
        let at_limit = Document::open(nested_forms(MAX_FORM_DEPTH), None).unwrap();
        assert_eq!(at_limit.page(0).unwrap().shapes().len(), 1);
        let over_limit = Document::open(nested_forms(MAX_FORM_DEPTH + 1), None).unwrap();
        assert!(over_limit.page(0).unwrap().shapes().is_empty());
        let deep = Document::open(nested_forms(40), None).unwrap();
        assert!(deep.page(0).unwrap().shapes().is_empty());

        // 極端な縦横比や0サイズのページも開けて有限な大きさになる。
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 3 14400] >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 0 0] >>".to_owned(),
        ];
        let extreme = Document::open(file(&objects, ""), None).unwrap();
        assert_eq!(
            extreme.sizes()[0],
            PageSize {
                width: 3.0,
                height: 14_400.0,
            }
        );
        assert!(extreme.sizes()[1].width.is_finite() && extreme.sizes()[1].width >= 1.0);
        assert!(extreme.sizes()[1].height.is_finite() && extreme.sizes()[1].height >= 1.0);
    }

    #[test]
    fn 壊れたページサイズを有限の正の数に直す() {
        let ok = sanitize_size(595.0, 842.0);
        assert_eq!(
            ok,
            PageSize {
                width: 595.0,
                height: 842.0,
            }
        );
        for (w, h) in [
            (f32::INFINITY, 842.0),
            (595.0, f32::INFINITY),
            (f32::NEG_INFINITY, f32::NAN),
            (0.0, -5.0),
            (0.5, 0.25),
        ] {
            let size = sanitize_size(w, h);
            assert!(
                size.width.is_finite() && size.width >= 1.0,
                "{w} {h}: {size:?}"
            );
            assert!(
                size.height.is_finite() && size.height >= 1.0,
                "{w} {h}: {size:?}"
            );
        }
        assert_eq!(
            sanitize_size(f32::INFINITY, f32::NAN),
            PageSize {
                width: 1.0,
                height: 1.0,
            }
        );
    }

    fn opens_with_password() {
        let open = |password| Document::open(locked(), password).map(|own| own.sizes().to_vec());
        for wrong in [None, Some(""), Some("Himitsu"), Some("himitsu\0")] {
            assert_eq!(open(wrong).unwrap_err(), Trouble::Locked, "{wrong:?}");
        }
        assert_eq!(open(Some("himitsu")).unwrap()[0].height, 300.0);
        // 要らないPDFに渡しても、開ける。
        assert!(Document::open(clipped(), Some("himitsu")).is_ok());
    }

    fn hides_clipped() {
        let document = Document::open(clipped(), None).unwrap();
        assert_eq!(document.text(0).copy(0..usize::MAX), "before\nshown\nafter");
        let page = document.page(0).unwrap();
        let shapes = page.shapes();
        let [line] = shapes.as_slice() else {
            panic!("図形が1つではない: {shapes:?}");
        };
        // 切り抜きの枠は、左上を原点にすると、上から120～180にある。
        assert!((line.left - 20.0).abs() < 0.1 && (line.right - 120.0).abs() < 0.1);
        assert!(line.top > 120.0 && line.bottom < 180.0, "{line:?}");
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
    fn 端に寄った全角かっこも四角形の中から読める() {
        // 全角の「（」「）」は、文字枠の半分に余白があり、字の形（ink）は内側に寄る。
        let glyphs = [
            ('（', [0.0, 12.0, 10.0, 0.0], [6.0, 11.0, 9.0, 1.0], false),
            (
                '１',
                [10.0, 12.0, 20.0, 0.0],
                [12.0, 11.0, 18.0, 1.0],
                false,
            ),
            (
                '）',
                [20.0, 12.0, 30.0, 0.0],
                [21.0, 11.0, 24.0, 1.0],
                false,
            ),
        ];
        let rect = [6.0, 11.0, 24.0, 1.0];
        let boxes: Vec<_> = glyphs
            .into_iter()
            .map(|(c, loose, ink, generated)| (c, read_box(loose, ink, generated)))
            .collect();
        assert_eq!(read(&boxes, rect), "（１）");
        // 字の形がない空白は、文字枠のまま保つ。
        let space = [
            ('図', [0.0, 12.0, 10.0, 0.0], [1.0, 11.0, 9.0, 1.0], false),
            (' ', [10.0, 12.0, 15.0, 0.0], [0.0, 0.0, 0.0, 0.0], true),
            (
                '３',
                [15.0, 12.0, 25.0, 0.0],
                [17.0, 11.0, 23.0, 1.0],
                false,
            ),
        ];
        let boxes: Vec<_> = space
            .into_iter()
            .map(|(c, loose, ink, generated)| (c, read_box(loose, ink, generated)))
            .collect();
        assert_eq!(read(&boxes, [1.0, 11.0, 23.0, 1.0]), "図 ３");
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
