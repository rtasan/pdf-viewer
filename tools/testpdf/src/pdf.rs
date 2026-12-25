//! 測定用PDFを書き出すための、最小限のPDFライター。

use std::io::Write;

use flate2::{Compression, write::ZlibEncoder};

/// USレター（pt）。
pub const PAGE: (f64, f64) = (612.0, 792.0);

const CATALOG: usize = 1;
const PAGES: usize = 2;
const FONT: usize = 3;
const ALPHA: usize = 4;

pub enum Pixels {
    Jpeg(Vec<u8>),
    /// 圧縮前のRGB。Flateで圧縮して入れる。
    Rgb(Vec<u8>),
}

pub struct Image {
    pub width: u16,
    pub height: u16,
    pub pixels: Pixels,
}

/// 本文では、フォントを`/F1`、半透明の設定を`/G1`、画像を`/Im1`で参照する。
pub struct Pdf {
    buf: Vec<u8>,
    offsets: Vec<usize>,
    pages: Vec<usize>,
}

impl Default for Pdf {
    fn default() -> Self {
        let mut pdf = Self {
            buf: b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec(),
            offsets: vec![0; ALPHA],
            pages: Vec::new(),
        };
        pdf.write_object(CATALOG, b"<< /Type /Catalog /Pages 2 0 R >>");
        pdf.write_object(
            FONT,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>",
        );
        pdf.write_object(ALPHA, b"<< /Type /ExtGState /ca 0.5 /CA 0.5 >>");
        pdf
    }
}

impl Pdf {
    pub fn add_page(&mut self, content: &str, image: Option<Image>) {
        let image_ref = image
            .map(|image| format!("/XObject << /Im1 {} 0 R >>", self.add_image(image)))
            .unwrap_or_default();
        let content = self.add_stream("/Filter /FlateDecode", &deflate(content.as_bytes()));
        let (w, h) = PAGE;
        let page = self.add_object(
            format!(
                "<< /Type /Page /Parent {PAGES} 0 R /MediaBox [0 0 {w} {h}] \
                 /Contents {content} 0 R /Resources << /Font << /F1 {FONT} 0 R >> \
                 /ExtGState << /G1 {ALPHA} 0 R >> {image_ref} >> >>"
            )
            .as_bytes(),
        );
        self.pages.push(page);
    }

    pub fn finish(mut self) -> Vec<u8> {
        let kids: String = self.pages.iter().map(|id| format!("{id} 0 R ")).collect();
        let count = self.pages.len();
        self.write_object(
            PAGES,
            format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>").as_bytes(),
        );

        let xref = self.buf.len();
        let size = self.offsets.len() + 1;
        let mut tail = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for offset in &self.offsets {
            tail += &format!("{offset:010} 00000 n \n");
        }
        tail +=
            &format!("trailer\n<< /Size {size} /Root {CATALOG} 0 R >>\nstartxref\n{xref}\n%%EOF\n");
        self.buf.extend(tail.as_bytes());
        self.buf
    }

    fn add_image(&mut self, image: Image) -> usize {
        let (filter, data) = match image.pixels {
            Pixels::Jpeg(data) => ("/DCTDecode", data),
            Pixels::Rgb(data) => ("/FlateDecode", deflate(&data)),
        };
        let dict = format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter {filter}",
            image.width, image.height
        );
        self.add_stream(&dict, &data)
    }

    fn add_stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend(data);
        body.extend(b"\nendstream");
        self.add_object(&body)
    }

    fn add_object(&mut self, body: &[u8]) -> usize {
        self.offsets.push(0);
        let id = self.offsets.len();
        self.write_object(id, body);
        id
    }

    fn write_object(&mut self, id: usize, body: &[u8]) {
        self.offsets[id - 1] = self.buf.len();
        self.buf.extend(format!("{id} 0 obj\n").as_bytes());
        self.buf.extend(body);
        self.buf.extend(b"\nendobj\n");
    }
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .and_then(|()| encoder.finish())
        .expect("メモリへの書き込みは失敗しない")
}
