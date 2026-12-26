//! 実行ファイルの隣に`pdfium.dll`を置き、アイコンを描いて実行ファイルに入れる。

use std::{env, fs, path::Path};

/// 角の丸い四角形。64×64のます目での左、上、右、下と、角の丸み、色。
type Shape = ([f32; 4], f32, [u8; 3]);

const BLUE: [u8; 3] = [0x0E, 0x6E, 0x9C];
const PAPER: [u8; 3] = [0xFF, 0xFF, 0xFF];
const LINE: [u8; 3] = [0xA9, 0xBC, 0xC8];
const LIGHT: [u8; 3] = [0xFF, 0xC8, 0x00];

/// 左右に並んだページと、右のページで光っている参照先。後のものほど手前。
const ICON: &[Shape] = &[
    ([2.0, 2.0, 62.0, 62.0], 13.0, BLUE),
    ([10.0, 12.0, 30.5, 52.0], 2.5, PAPER),
    ([33.5, 12.0, 54.0, 52.0], 2.5, PAPER),
    ([14.0, 18.0, 26.5, 20.5], 1.0, LINE),
    ([14.0, 24.5, 26.5, 27.0], 1.0, LINE),
    ([14.0, 31.0, 26.5, 33.5], 1.0, LINE),
    ([14.0, 37.5, 26.5, 40.0], 1.0, LINE),
    ([14.0, 44.0, 22.0, 46.5], 1.0, LINE),
    ([37.0, 18.0, 50.5, 33.5], 1.5, LIGHT),
    ([37.5, 37.5, 50.0, 40.0], 1.0, LINE),
    ([37.5, 44.0, 45.0, 46.5], 1.0, LINE),
];

/// 実行ファイルに入れる大きさ。
const SIZES: [usize; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
/// タスクバーとウィンドウに使う大きさ。`main.rs`と合わせる。
const WINDOW_SIZE: usize = 64;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR").expect("cargoが設定する");
    let out = Path::new(&out);
    let dll = ".deps/pdfium/bin/pdfium.dll";
    println!("cargo:rerun-if-changed={dll}");
    // 自動チェックでは不要なので、なければ何もしない。
    if Path::new(dll).exists() {
        fs::copy(dll, out.join("../../../pdfium.dll")).expect("pdfium.dllをコピーできない");
    }
    fs::write(out.join("icon.rgba"), draw(WINDOW_SIZE)).expect("アイコンを書き出せない");
    let resource = out.join("icon.res");
    fs::write(&resource, resources()).expect("アイコンを書き出せない");
    println!("cargo:rustc-link-arg-bins={}", resource.display());
}

/// 1辺`size`ピクセルの絵を、上の行から順にRGBAで返す。
fn draw(size: usize) -> Vec<u8> {
    // 1ピクセルを細かく分けて平均し、縁をなめらかにする。
    let fine = if size < 64 { 8 } else { 4 };
    let unit = 64.0 / (size * fine) as f32;
    let color = |x: usize, y: usize| {
        let (x, y) = ((x as f32 + 0.5) * unit, (y as f32 + 0.5) * unit);
        let mut shapes = ICON.iter().rev();
        shapes.find(|shape| contains(shape, x, y)).map(|own| own.2)
    };
    let mut pixels = Vec::new();
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut count) = ([0; 3], 0);
            for part in 0..fine * fine {
                let (left, top) = (x * fine + part % fine, y * fine + part / fine);
                if let Some(color) = color(left, top) {
                    count += 1;
                    (0..3).for_each(|c| sum[c] += usize::from(color[c]));
                }
            }
            pixels.extend(sum.map(|sum| (sum / count.max(1)) as u8));
            pixels.push((count * 255 / (fine * fine)) as u8);
        }
    }
    pixels
}

fn contains(([left, top, right, bottom], round, _): &Shape, x: f32, y: f32) -> bool {
    let across = (left + round - x).max(x - (right - round)).max(0.0);
    let down = (top + round - y).max(y - (bottom - round)).max(0.0);
    across * across + down * down <= round * round
}

/// Windowsの`.res`ファイルの形にしたアイコン。
fn resources() -> Vec<u8> {
    const ICON_TYPE: u16 = 3;
    const GROUP_TYPE: u16 = 14;
    let mut file = resource(0, 0, &[]);
    let mut group = [0_u16, 1, SIZES.len() as u16]
        .map(u16::to_le_bytes)
        .concat();
    for (index, size) in SIZES.into_iter().enumerate() {
        let id = index as u16 + 1;
        let image = bitmap(size);
        file.extend(resource(ICON_TYPE, id, &image));
        // 256は0と書く。
        group.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        group.extend((image.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    file.extend(resource(GROUP_TYPE, 1, &group));
    file
}

fn resource(kind: u16, id: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(32_u32.to_le_bytes());
    // 名前の代わりに番号を使う印。
    for number in [kind, id] {
        bytes.extend([0xFF, 0xFF]);
        bytes.extend(number.to_le_bytes());
    }
    bytes.resize(32, 0);
    bytes.extend(data);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

/// アイコンの中の1枚の画像。下の行から順に並べ、最後に使わないマスクを付ける。
fn bitmap(size: usize) -> Vec<u8> {
    let mask = size.div_ceil(32) * 4 * size;
    let mut bytes = Vec::new();
    // 高さは、マスクの分も合わせて2倍で書く。
    for value in [40, size as u32, size as u32 * 2] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend([1, 0, 32, 0]);
    bytes.resize(40, 0);
    for row in draw(size).chunks(size * 4).rev() {
        for pixel in row.chunks(4) {
            bytes.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    bytes.resize(bytes.len() + mask, 0);
    bytes
}
