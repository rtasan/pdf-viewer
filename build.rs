//! 実行ファイルの隣に`pdfium.dll`を置く。`.deps`がなければ何もしない（自動チェックでは不要なため）。

use std::{env, fs, path::Path};

fn main() {
    let dll = "../../../pdfium.dll";
    let source = ".deps/pdfium/bin/pdfium.dll";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed=build.rs");
    if Path::new(source).exists() {
        let out = Path::new(&env::var("OUT_DIR").expect("cargoが設定する")).join(dll);
        fs::copy(source, out).expect("pdfium.dllをコピーできない");
    }
}
