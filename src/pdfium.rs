//! PDFエンジン。PDFiumに触るのはこのファイルだけにし、ほかのエンジンへ替えられるようにする。
//!
//! PDFiumはスレッドセーフではない。`Document`は作ったスレッドだけで使う（`Send`ではない）。

use std::{
    env,
    ffi::{c_char, c_int, c_void},
    ptr,
};

use libloading::Library;

use crate::layout::Region;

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

#[repr(C)]
#[derive(Default)]
struct SizeF {
    width: f32,
    height: f32,
}

/// 使う関数だけを集めた表。`_lib`より長く使ってはいけない。
struct Api {
    load_page: unsafe extern "C" fn(Handle, c_int) -> Handle,
    close_page: unsafe extern "C" fn(Handle),
    create_bitmap: unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> Handle,
    destroy_bitmap: unsafe extern "C" fn(Handle),
    render: unsafe extern "C" fn(Handle, Handle, c_int, c_int, c_int, c_int, c_int, c_int),
    close_document: unsafe extern "C" fn(Handle),
    _lib: Library,
}

pub struct Document {
    api: Api,
    handle: Handle,
    sizes: Vec<PageSize>,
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
                _lib: lib,
            };

            init();
            let handle = load(data.as_ptr(), data.len(), ptr::null());
            if handle.is_null() {
                return Err(format!("PDFを開けない（PDFiumのエラー{}）", last_error()));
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
                api,
                handle,
                sizes,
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
        unsafe {
            let page = (self.api.load_page)(self.handle, page as c_int);
            let bitmap =
                (self.api.create_bitmap)(w, h, FORMAT_BGRA, rgba.as_mut_ptr().cast(), w * 4);
            if !page.is_null() && !bitmap.is_null() {
                let flags = DRAW_ANNOTATIONS | REVERSE_BYTE_ORDER;
                (self.api.render)(
                    bitmap,
                    page,
                    left,
                    top,
                    width as c_int,
                    height as c_int,
                    0,
                    flags,
                );
            }
            if !bitmap.is_null() {
                (self.api.destroy_bitmap)(bitmap);
            }
            if !page.is_null() {
                (self.api.close_page)(page);
            }
        }
        Raster {
            width: region.x.len(),
            rgba,
        }
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        unsafe { (self.api.close_document)(self.handle) }
    }
}
