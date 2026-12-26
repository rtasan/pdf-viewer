# 0001: PDFエンジンはPDFiumにする

## 決めたこと

PDFiumを使う。画面側とは分離し、後から差し替えられるようにする。

## 比べた案

- **PDFium**: Chromiumの162.0.8230（[pdfium-binaries](https://github.com/bblanchon/pdfium-binaries)のビルド済みDLL）
- **MuPDF**: 1.27.2（`mupdf`クレート0.8.0）。1スレッドと、8本の横帯に分けて8スレッドで描く方法

## 理由

画面幅いっぱい（1920 px）で1ページを初めて描く時間。中央値 / 最悪値。

| PDF | PDFium | MuPDF 1スレッド | MuPDF 8スレッド |
|---|---|---|---|
| 実際の論文 | 28 / 86 ms | 30 / 82 ms | **16 / 43 ms** |
| 高解像度の画像 | 56 / **104 ms** | 36 / 135 ms | **26** / 116 ms |
| 点の多い散布図 | **220 / 1009 ms** | 955 / 4881 ms | 472 / 2555 ms |
| 文字だけ | 16 / 29 ms | **7 / 11 ms** | 25 / 26 ms |

- 普段の論文では、並列にしたMuPDFのほうが約2倍速い。ただしPDFiumも最悪86 msで、別スレッドでの先読みで隠せる見込みがある。
- 先読みでも隠しにくいのは、1ページに秒単位でかかる図である。そこではPDFiumが、並列にしたMuPDFの2倍以上速い。
- PDFiumはDLLを1つ置けば使える。MuPDFはlibclangと約1分半のビルドが要り、型定義も1つ補う必要があった。
- ライセンスは、PDFiumが緩く、MuPDFはAGPL。自分で使うだけなら差は小さいが、配布するときはPDFiumのほうが楽。

## 弱い点

- PDFiumは、同じプロセスの中では並列に描けない。必要になればプロセスを分ける方法があるが、まだ試していない。
- 普段の論文だけを見れば、MuPDFの並列描画が速い。

## 見直す条件

スクロールの試作（#5）で、実際の論文を一気にスクロールして引っかかり、先読みやタイル分割でも直らないとき。その場合はMuPDFの並列描画に替える。

## 測定の条件

`docs/benchmark.md`の手順で5回ずつ、エンジンを交互に実行した（2026-12-26）。

- Core Ultra 7 255H（16コア）、メモリ15 GB（Windowsの認識値）、Windows 11（26300）、電源接続、電源プランは「バランス」
- 「実際の論文」は手元の21ページのPDF。リポジトリには入れていない。
- 散布図は合成したもので、実際の資料でここまで重いものがどれくらいあるかは分からない。
- 出力形式はPDFiumがBGRx、MuPDFがRGB。画面に出すための変換時間は含まない。
- MuPDFの横帯は8本と16本を試し、速かった8本を使った。
- 論文と散布図を1ページずつ並べて見比べ、目立つ欠けはなかった。全ページは見ていない。細い線はPDFiumのほうが濃く出る。
- バッテリー駆動では約2倍遅い値が出た。途中で止まったので、この表には使っていない。

## 全結果

`mupdf`は1スレッド、`mupdf-8`は8スレッド。

| PDF | 幅 | エンジン | 開く | 描画の中央値 | 描画の最悪値 | メモリ |
|---|---|---|---|---|---|---|
| 実際の論文 | 960 | pdfium | 5.5 ms | 16.7 ms | 64.8 ms | 98 MB |
| 実際の論文 | 960 | mupdf | 3.2 ms | 16.8 ms | 48.7 ms | 61 MB |
| 実際の論文 | 960 | mupdf-8 | 3.2 ms | 11.4 ms | 37.7 ms | 63 MB |
| 実際の論文 | 1920 | pdfium | 5.5 ms | 27.6 ms | 85.5 ms | 120 MB |
| 実際の論文 | 1920 | mupdf | 3.2 ms | 29.6 ms | 81.5 ms | 127 MB |
| 実際の論文 | 1920 | mupdf-8 | 3.3 ms | 16.2 ms | 42.8 ms | 127 MB |
| 実際の論文 | 3840 | pdfium | 6.3 ms | 84.0 ms | 127.1 ms | 190 MB |
| 実際の論文 | 3840 | mupdf | 3.2 ms | 75.4 ms | 286.8 ms | 391 MB |
| 実際の論文 | 3840 | mupdf-8 | 3.2 ms | 34.0 ms | 87.5 ms | 373 MB |
| images.pdf | 960 | pdfium | 6.1 ms | 39.2 ms | 85.7 ms | 152 MB |
| images.pdf | 960 | mupdf | 14.9 ms | 14.8 ms | 118.1 ms | 202 MB |
| images.pdf | 960 | mupdf-8 | 14.9 ms | 12.5 ms | 109.9 ms | 205 MB |
| images.pdf | 1920 | pdfium | 5.7 ms | 56.2 ms | 103.6 ms | 172 MB |
| images.pdf | 1920 | mupdf | 14.6 ms | 35.5 ms | 135.4 ms | 315 MB |
| images.pdf | 1920 | mupdf-8 | 14.5 ms | 25.8 ms | 116.1 ms | 315 MB |
| images.pdf | 3840 | pdfium | 6.1 ms | 109.2 ms | 155.0 ms | 241 MB |
| images.pdf | 3840 | mupdf | 14.5 ms | 115.1 ms | 166.4 ms | 439 MB |
| images.pdf | 3840 | mupdf-8 | 14.6 ms | 68.9 ms | 125.6 ms | 433 MB |
| scatter.pdf | 960 | pdfium | 7.2 ms | 165.2 ms | 736.4 ms | 106 MB |
| scatter.pdf | 960 | mupdf | 2.8 ms | 488.9 ms | 2457.8 ms | 25 MB |
| scatter.pdf | 960 | mupdf-8 | 2.7 ms | 483.5 ms | 2528.7 ms | 90 MB |
| scatter.pdf | 1920 | pdfium | 6.9 ms | 220.0 ms | 1008.9 ms | 106 MB |
| scatter.pdf | 1920 | mupdf | 2.6 ms | 955.4 ms | 4880.7 ms | 36 MB |
| scatter.pdf | 1920 | mupdf-8 | 2.6 ms | 472.4 ms | 2554.7 ms | 91 MB |
| scatter.pdf | 3840 | pdfium | 6.5 ms | 350.7 ms | 1575.7 ms | 161 MB |
| scatter.pdf | 3840 | mupdf | 2.6 ms | 2069.9 ms | 10175.0 ms | 79 MB |
| scatter.pdf | 3840 | mupdf-8 | 2.6 ms | 627.4 ms | 3505.4 ms | 116 MB |
| text.pdf | 960 | pdfium | 5.8 ms | 4.4 ms | 12.1 ms | 18 MB |
| text.pdf | 960 | mupdf | 1.1 ms | 2.4 ms | 6.1 ms | 15 MB |
| text.pdf | 960 | mupdf-8 | 1.1 ms | 23.8 ms | 26.9 ms | 16 MB |
| text.pdf | 1920 | pdfium | 5.4 ms | 15.7 ms | 29.2 ms | 32 MB |
| text.pdf | 1920 | mupdf | 1.1 ms | 6.5 ms | 11.1 ms | 25 MB |
| text.pdf | 1920 | mupdf-8 | 1.3 ms | 24.5 ms | 26.1 ms | 27 MB |
| text.pdf | 3840 | pdfium | 5.4 ms | 83.3 ms | 89.1 ms | 90 MB |
| text.pdf | 3840 | mupdf | 1.0 ms | 18.6 ms | 21.0 ms | 68 MB |
| text.pdf | 3840 | mupdf-8 | 1.1 ms | 27.1 ms | 28.2 ms | 69 MB |
