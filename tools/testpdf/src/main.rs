//! 速度の測定に使うPDFを作る。使い方: `cargo run --release -p testpdf -- [出力先]`

mod docs;
mod pdf;

use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let dir = env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("target/testpdf"), PathBuf::from);
    fs::create_dir_all(&dir)?;

    let files = [
        ("images.pdf", docs::images(21, (4050, 2360))),
        ("scatter.pdf", docs::scatter(&[5_000, 20_000, 100_000])),
        ("text.pdf", docs::text(200)),
    ];
    for (name, data) in files {
        let path = dir.join(name);
        fs::write(&path, &data)?;
        println!("{} ({:.1} MB)", path.display(), data.len() as f64 / 1e6);
    }
    Ok(())
}
