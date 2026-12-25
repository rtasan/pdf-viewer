//! 測定に使う3種類のPDF。乱数の種を固定し、いつ作っても同じ内容にする。

use std::fmt::Write;

use jpeg_encoder::{ColorType, Encoder};

use crate::pdf::{Image, PAGE, Pdf, Pixels};

const MARGIN: f64 = 50.0;

/// 高解像度の画像が多いPDF。5ページごとに1枚は、JPEGではなく可逆圧縮にする。
/// 使い回しで速く見えないように、画像はページごとに変える。
pub fn images(pages: u32, (width, height): (u16, u16)) -> Vec<u8> {
    let mut pdf = Pdf::default();
    let mut rng = Rng(1);
    for page in 0..pages {
        let rgb = picture(&mut rng, width, height);
        let pixels = if page % 5 == 4 {
            Pixels::Rgb(rgb)
        } else {
            let mut jpeg = Vec::new();
            Encoder::new(&mut jpeg, 90)
                .encode(&rgb, width, height, ColorType::Rgb)
                .expect("画像の大きさは正しい");
            Pixels::Jpeg(jpeg)
        };
        let w = PAGE.0 - MARGIN * 2.0;
        let h = w * f64::from(height) / f64::from(width);
        let y = PAGE.1 - MARGIN - h;
        let mut content = format!("q {w} 0 0 {h} {MARGIN} {y} cm /Im1 Do Q\n");
        column(&mut content, &mut rng, MARGIN, y - 20.0, 95);
        pdf.add_page(
            &content,
            Some(Image {
                width,
                height,
                pixels,
            }),
        );
    }
    pdf.finish()
}

/// 半透明の点を大量に並べた散布図のPDF。1ページにつき1つの図を置く。
pub fn scatter(points_per_page: &[u32]) -> Vec<u8> {
    let mut pdf = Pdf::default();
    let mut rng = Rng(2);
    for &points in points_per_page {
        let mut content = format!(
            "BT /F1 12 Tf {MARGIN} 760 Td ({points} points) Tj ET\n/G1 gs 0.3 w 0 0 0.4 RG\n"
        );
        for _ in 0..points {
            let x = MARGIN + rng.unit() * (PAGE.0 - MARGIN * 2.0);
            // 中央ほど密にして、重なりを作る。
            let y = MARGIN + (rng.unit() + rng.unit()) / 2.0 * (PAGE.1 - MARGIN * 2.0);
            circle(&mut content, x, y, 1.5, rng.unit());
        }
        pdf.add_page(&content, None);
    }
    pdf.finish()
}

/// 2段組の文字だけが続くPDF。
pub fn text(pages: u32) -> Vec<u8> {
    let mut pdf = Pdf::default();
    let mut rng = Rng(3);
    for _ in 0..pages {
        let mut content = String::new();
        for x in [MARGIN, PAGE.0 / 2.0 + 10.0] {
            column(&mut content, &mut rng, x, PAGE.1 - MARGIN, 45);
        }
        pdf.add_page(&content, None);
    }
    pdf.finish()
}

/// なだらかな模様に弱いノイズを足す。強くすると、実際の論文の図よりJPEGがずっと大きくなる。
fn picture(rng: &mut Rng, width: u16, height: u16) -> Vec<u8> {
    let phase = rng.unit() * 6.0;
    let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
    for y in 0..height {
        let v = f64::from(y) / f64::from(height);
        for x in 0..width {
            let u = f64::from(x) / f64::from(width);
            let wave = ((u * 9.0 + phase).sin() * (v * 7.0 - phase).cos() + 1.0) * 110.0;
            let noise = rng.unit() * 2.0;
            rgb.extend([
                (wave + noise) as u8,
                (v * 220.0 + noise) as u8,
                (u * 220.0 + noise) as u8,
            ]);
        }
    }
    rgb
}

fn circle(out: &mut String, x: f64, y: f64, r: f64, red: f64) {
    let k = r * 0.5523;
    let (l, rr, b, t) = (x - r, x + r, y - r, y + r);
    let (xl, xr, yb, yt) = (x - k, x + k, y - k, y + k);
    writeln!(
        out,
        "{red:.2} 0.4 0.8 rg {rr:.2} {y:.2} m \
         {rr:.2} {yt:.2} {xr:.2} {t:.2} {x:.2} {t:.2} c \
         {xl:.2} {t:.2} {l:.2} {yt:.2} {l:.2} {y:.2} c \
         {l:.2} {yb:.2} {xl:.2} {b:.2} {x:.2} {b:.2} c \
         {xr:.2} {b:.2} {rr:.2} {yb:.2} {rr:.2} {y:.2} c b"
    )
    .expect("文字列への書き込みは失敗しない");
}

/// `top`から下の余白まで、でたらめな単語の行で埋める。
fn column(out: &mut String, rng: &mut Rng, x: f64, top: f64, chars: usize) {
    *out += &format!("BT /F1 10 Tf 12 TL {x} {top} Td\n");
    let lines = ((top - MARGIN) / 12.0) as u32;
    for _ in 0..lines {
        let mut line = String::new();
        while line.len() < chars {
            for _ in 0..2 + rng.next() % 8 {
                line.push((b'a' + (rng.next() % 26) as u8) as char);
            }
            line.push(' ');
        }
        *out += &format!("({}) Tj T*\n", line.trim_end());
    }
    *out += "ET\n";
}

/// xorshift64。種は0以外にする。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// 0以上1未満。
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> [(Vec<u8>, usize); 3] {
        [
            (images(5, (64, 40)), 5),
            (scatter(&[10, 20]), 2),
            (text(3), 3),
        ]
    }

    #[test]
    fn 何度作っても同じ内容になる() {
        assert!(samples() == samples());
    }

    #[test]
    fn ページ数が正しい() {
        for (pdf, pages) in samples() {
            assert!(find(&pdf, format!("/Count {pages} ").as_bytes()).is_some());
        }
    }

    #[test]
    fn 相互参照表が各オブジェクトの先頭を指す() {
        for (pdf, _) in samples() {
            let tail = &pdf[pdf.len() - 40..];
            let tail = String::from_utf8_lossy(tail);
            let xref: usize = tail
                .lines()
                .rev()
                .nth(1)
                .and_then(|line| line.parse().ok())
                .expect("startxrefの値がある");
            let table = String::from_utf8_lossy(&pdf[xref..]);
            let mut lines = table.lines();
            assert_eq!(lines.next(), Some("xref"));
            let entries: Vec<_> = lines.filter(|line| line.ends_with(" n ")).collect();
            assert!(!entries.is_empty());
            for (i, entry) in entries.iter().enumerate() {
                let offset: usize = entry[..10].parse().expect("10桁の位置");
                assert!(pdf[offset..].starts_with(format!("{} 0 obj", i + 1).as_bytes()));
            }
        }
    }

    #[test]
    fn 画像はjpegと可逆圧縮の両方を含む() {
        let pdf = images(5, (64, 40));
        assert!(find(&pdf, b"/Filter /DCTDecode").is_some());
        assert!(find(&pdf, b"/BitsPerComponent 8 /Filter /FlateDecode").is_some());
    }

    fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
        data.windows(needle.len()).position(|w| w == needle)
    }
}
