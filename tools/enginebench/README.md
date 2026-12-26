# enginebench

PDFiumとMuPDFの描画速度を、`docs/benchmark.md`の手順で比べる。エンジンを決めるための道具で、本体は使わない。MuPDFのビルドに準備が要るので、ワークスペースと自動チェックから外している。

## 準備

リポジトリ直下の`.deps/`（Git管理外）に置く。

- `.deps/pdfium/`: [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8230)の`pdfium-win-x64.tgz`を展開する
- `.deps/libclang/`: [libclang 18.1.1](https://pypi.org/project/libclang/18.1.1/)のwheelを展開する
- `.deps/libclang/max_align.h`: `typedef double max_align_t;`の1行を書く。wheelにはclang付属のヘッダーがなく、この型が見つからないため

## 実行

リポジトリ直下で実行する。最初のビルドは約1分半、測定は4つのPDFで約6分かかる。

```powershell
$d = "$PWD/.deps/libclang" -replace '\\', '/'
$env:LIBCLANG_PATH = "$d/libclang-18.1.1.data/platlib/clang/native"
$env:BINDGEN_EXTRA_CLANG_ARGS = "-include $d/max_align.h"
cargo build --release --manifest-path tools/enginebench/Cargo.toml
cargo run --release -p testpdf
tools/enginebench/target/release/enginebench.exe target/testpdf/images.pdf target/testpdf/scatter.pdf target/testpdf/text.pdf
```

`--save 出力先 PDF ページ`（ページは0から）で、描いた画像を保存して見た目を比べられる。
