//! PDFiumとMuPDFの描画速度を、`docs/benchmark.md`の手順で比べる。
//!
//! `enginebench [--rounds N] PDF...`: 測定して表を出す
//! `enginebench --save 出力先 PDF ページ`: 描いた画像をPPMで保存し、見た目を比べる

mod pdfium;

use std::{collections::BTreeMap, env, fs, path::Path, process::Command, time::Instant};

use mupdf::{Colorspace, Device, Document, IRect, Matrix, Pixmap, Rect};
use pdfium::Pdfium;
use rayon::prelude::*;

const ENGINES: [&str; 3] = ["pdfium", "mupdf", "mupdf-8"];
const WIDTHS: [u32; 3] = [960, 1920, 3840];
const MAX_PAGES: usize = 21;
const THREADS: usize = 8;
/// 横帯の数。16に増やすと、同じ文字や図形の処理が重なり、かえって遅かった。
const BANDS: i32 = 8;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--child") => child(&args[1], &args[2], args[3].parse().unwrap()),
        Some("--save") => save(&args[1], &args[2], args[3].parse().unwrap()),
        Some("--rounds") => compare(args[1].parse().unwrap(), &args[2..]),
        _ => compare(5, &args),
    }
}

/// 1回分の測定。「open ミリ秒」「page ミリ秒」「mem MB」を1行ずつ出す。
fn child(engine: &str, path: &str, width: u32) {
    let data: &'static [u8] = fs::read(path).expect("PDFを読めない").leak();
    let start = Instant::now();
    let ms = |start: Instant| start.elapsed().as_secs_f64() * 1e3;
    if engine == "pdfium" {
        let doc = Pdfium::open(data);
        let pages = doc.page_count();
        println!("open {}", ms(start));
        for page in 0..pages.min(MAX_PAGES) {
            let start = Instant::now();
            doc.render(page, width, |_, _, _, _| {});
            println!("page {}", ms(start));
        }
    } else {
        let doc = Document::from_bytes(data, "application/pdf").expect("PDFを開けない");
        let pages = doc.page_count().unwrap() as usize;
        println!("open {}", ms(start));
        rayon::ThreadPoolBuilder::new()
            .num_threads(THREADS)
            .build_global()
            .unwrap();
        for page in 0..pages.min(MAX_PAGES) {
            let start = Instant::now();
            if engine == "mupdf" {
                mupdf_page(&doc, page, width);
            } else {
                mupdf_bands(&doc, page, width);
            }
            println!("page {}", ms(start));
        }
    }
    println!("mem {}", peak_memory_mb());
}

fn mupdf_page(doc: &Document, page: usize, width: u32) -> Pixmap {
    let page = doc.load_page(page as i32).unwrap();
    let scale = width as f32 / page.bounds().unwrap().width();
    let rgb = Colorspace::device_rgb();
    page.to_pixmap(&Matrix::new_scale(scale, scale), &rgb, false, true)
        .unwrap()
}

/// 描画命令を1スレッドで集め、横帯ごとに複数スレッドで描く。
fn mupdf_bands(doc: &Document, page: usize, width: u32) -> Vec<Band> {
    let page = doc.load_page(page as i32).unwrap();
    let bounds = page.bounds().unwrap();
    let scale = width as f32 / bounds.width();
    let height = (bounds.height() * scale).round() as i32;
    let list = page.to_display_list(true).unwrap();
    let matrix = Matrix::new_scale(scale, scale);
    (0..BANDS)
        .into_par_iter()
        .map(|band| {
            let (top, bottom) = (height * band / BANDS, height * (band + 1) / BANDS);
            let area = IRect::new(0, top, width as i32, bottom);
            let mut pixmap = Pixmap::new_with_rect(&Colorspace::device_rgb(), area, false).unwrap();
            pixmap.clear_with(255).unwrap();
            let device = Device::from_pixmap(&pixmap).unwrap();
            let clip = Rect::new(0.0, top as f32, width as f32, bottom as f32);
            list.run(&device, &matrix, clip).unwrap();
            drop(device);
            Band(pixmap)
        })
        .collect()
}

/// 描き終えた画像を、作ったスレッドの外へ渡すための包み。
struct Band(Pixmap);
// 描画が終わった後は、1つのスレッドからしか触らない。
unsafe impl Send for Band {}

fn save(dir: &str, path: &str, page: usize) {
    let data: &'static [u8] = fs::read(path).unwrap().leak();
    let write = |name: &str, w: u32, h: u32, rgb: &[u8]| {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        out.extend(rgb);
        fs::write(Path::new(dir).join(name), out).unwrap();
    };
    Pdfium::open(data).render(page, 960, |pixels, w, h, stride| {
        let rgb: Vec<u8> = pixels
            .chunks(stride)
            .flat_map(|row| row[..w as usize * 4].chunks(4))
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        write("pdfium.ppm", w, h, &rgb);
    });
    let doc = Document::from_bytes(data, "application/pdf").unwrap();
    let whole = mupdf_page(&doc, page, 960);
    write("mupdf.ppm", whole.width(), whole.height(), whole.samples());
    let bands = mupdf_bands(&doc, page, 960);
    let height = bands.iter().map(|band| band.0.height()).sum();
    let rgb: Vec<u8> = bands.iter().flat_map(|b| b.0.samples()).copied().collect();
    write("mupdf-8.ppm", 960, height, &rgb);
}

fn compare(rounds: usize, paths: &[String]) {
    let exe = env::current_exe().unwrap();
    println!("| PDF | 幅 | エンジン | 開く | 描画の中央値 | 描画の最悪値 | メモリ |");
    println!("|---|---|---|---|---|---|---|");
    for path in paths {
        for width in WIDTHS {
            let mut runs: BTreeMap<&str, Vec<Run>> = BTreeMap::new();
            for _ in 0..rounds {
                for engine in ENGINES {
                    let out = Command::new(&exe)
                        .args(["--child", engine, path, &width.to_string()])
                        .output()
                        .unwrap();
                    assert!(out.status.success(), "{engine}: {out:?}");
                    runs.entry(engine)
                        .or_default()
                        .push(Run::parse(&String::from_utf8_lossy(&out.stdout)));
                }
            }
            for engine in ENGINES {
                let runs = &runs[engine];
                let open = median(runs.iter().map(|run| run.open).collect());
                let pages: Vec<f64> = (0..runs[0].pages.len())
                    .map(|page| median(runs.iter().map(|run| run.pages[page]).collect()))
                    .collect();
                let worst = pages.iter().copied().fold(0.0, f64::max);
                let memory = runs.iter().map(|run| run.memory).fold(0.0, f64::max);
                let name = Path::new(path).file_name().unwrap().to_string_lossy();
                println!(
                    "| {name} | {width} | {engine} | {open:.1} ms | {:.1} ms | {worst:.1} ms | {memory:.0} MB |",
                    median(pages)
                );
            }
        }
    }
}

#[derive(Default)]
struct Run {
    open: f64,
    pages: Vec<f64>,
    memory: f64,
}

impl Run {
    fn parse(out: &str) -> Self {
        let mut run = Self::default();
        for line in out.lines() {
            let (key, value) = line.split_once(' ').unwrap();
            let value = value.parse().unwrap();
            match key {
                "open" => run.open = value,
                "page" => run.pages.push(value),
                "mem" => run.memory = value,
                _ => panic!("知らない行: {line}"),
            }
        }
        run
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

/// プロセスの最大ワーキングセット。
fn peak_memory_mb() -> f64 {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        rest: [usize; 7],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, size: u32) -> i32;
    }
    let size = size_of::<Counters>() as u32;
    let mut counters = Counters {
        size,
        ..Counters::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    assert!(ok != 0, "メモリ使用量を取得できない");
    counters.peak_working_set as f64 / 1e6
}
