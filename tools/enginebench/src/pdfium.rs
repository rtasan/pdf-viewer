//! PDFiumのC APIを直接呼ぶ。スレッドセーフではないので、1スレッドだけで使う。

use std::{ffi::c_void, os::raw::c_int, ptr};

use libloading::Library;

type Handle = *mut c_void;

pub struct Pdfium {
    lib: Library,
    doc: Handle,
}

impl Pdfium {
    /// `data`は、返り値を使い終わるまで残す。
    pub fn open(data: &'static [u8]) -> Self {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.deps/pdfium/bin/pdfium.dll"
        );
        unsafe {
            let lib = Library::new(path).expect("pdfium.dllを読み込めない");
            let init = lib
                .get::<unsafe extern "C" fn()>(b"FPDF_InitLibrary\0")
                .unwrap();
            init();
            let load = lib
                .get::<unsafe extern "C" fn(*const u8, usize, *const i8) -> Handle>(
                    b"FPDF_LoadMemDocument64\0",
                )
                .unwrap();
            let doc = load(data.as_ptr(), data.len(), ptr::null());
            assert!(!doc.is_null(), "PDFを開けない");
            Self { lib, doc }
        }
    }

    pub fn page_count(&self) -> usize {
        unsafe {
            let count = self
                .lib
                .get::<unsafe extern "C" fn(Handle) -> c_int>(b"FPDF_GetPageCount\0")
                .unwrap();
            count(self.doc) as usize
        }
    }

    /// 白地にページ全体を描き、`inspect`に（BGRx、幅、高さ、1行のバイト数）を渡す。
    pub fn render(&self, page: usize, width: u32, inspect: impl FnOnce(&[u8], u32, u32, usize)) {
        type LoadPage = unsafe extern "C" fn(Handle, c_int) -> Handle;
        type PageSize = unsafe extern "C" fn(Handle) -> f32;
        type Create = unsafe extern "C" fn(c_int, c_int, c_int, Handle, c_int) -> Handle;
        type Fill = unsafe extern "C" fn(Handle, c_int, c_int, c_int, c_int, u32);
        type Render =
            unsafe extern "C" fn(Handle, Handle, c_int, c_int, c_int, c_int, c_int, c_int);
        const BGRX: c_int = 3;
        const ANNOT: c_int = 1;
        unsafe {
            let load = self.lib.get::<LoadPage>(b"FPDF_LoadPage\0").unwrap();
            let get_w = self.lib.get::<PageSize>(b"FPDF_GetPageWidthF\0").unwrap();
            let get_h = self.lib.get::<PageSize>(b"FPDF_GetPageHeightF\0").unwrap();
            let create = self.lib.get::<Create>(b"FPDFBitmap_CreateEx\0").unwrap();
            let fill = self.lib.get::<Fill>(b"FPDFBitmap_FillRect\0").unwrap();
            let draw = self.lib.get::<Render>(b"FPDF_RenderPageBitmap\0").unwrap();
            let buffer = self
                .lib
                .get::<unsafe extern "C" fn(Handle) -> *const u8>(b"FPDFBitmap_GetBuffer\0")
                .unwrap();
            let stride = self
                .lib
                .get::<unsafe extern "C" fn(Handle) -> c_int>(b"FPDFBitmap_GetStride\0")
                .unwrap();
            let free = self
                .lib
                .get::<unsafe extern "C" fn(Handle)>(b"FPDFBitmap_Destroy\0")
                .unwrap();
            let close = self
                .lib
                .get::<unsafe extern "C" fn(Handle)>(b"FPDF_ClosePage\0")
                .unwrap();

            let page = load(self.doc, page as c_int);
            assert!(!page.is_null(), "ページを開けない");
            let height = (width as f32 * get_h(page) / get_w(page)).round() as u32;
            let (w, h) = (width as c_int, height as c_int);
            let bitmap = create(w, h, BGRX, ptr::null_mut(), 0);
            assert!(!bitmap.is_null(), "画像を確保できない");
            fill(bitmap, 0, 0, w, h, 0xFFFF_FFFF);
            draw(bitmap, page, 0, 0, w, h, 0, ANNOT);
            let stride = stride(bitmap) as usize;
            let pixels = std::slice::from_raw_parts(buffer(bitmap), stride * height as usize);
            inspect(pixels, width, height, stride);
            free(bitmap);
            close(page);
        }
    }
}
