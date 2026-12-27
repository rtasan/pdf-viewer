# pdf-viewer

論文や資料を読むための、軽いWindows用PDFビューワー。図や文献への参照を、本文の横に並べて見られる。

![本文の「図2」をCtrl+クリックすると、右の区画にグラフが出て、線でつながる](docs/images/demo-reference.gif)

## できること

### 参照先を横に出す

「図2」や「[2]」を`Ctrl+クリック`すると、右の区画に参照先が出る（上の画像）。図、表、式、文献の範囲を光らせ、本文と線でつなぐ。普通にクリックすると、その場で参照先へ飛び、`Alt+←`で戻る。

### 触れるだけで小窓に出す

リンクにポインターを合わせると、参照先を小窓に出す。小窓の中でも、スクロールと拡大縮小ができる。要らなければ、サイドバーの一番下の「設定」でオフにできる。

逆に、図の題名の「図2」や式の番号に触れると、それを参照している本文が小窓に出る。何か所もあれば、触れたままホイールを回して順に見られる。`Ctrl+クリック`で横に出すと、`Enter`で次の参照へ移れる。

![式、文献、グラフが順に小窓に出て、小窓の中でグラフを拡大する](docs/images/demo-peek.gif)

### タブと画面分割

1つのウィンドウの中でタブを並べ、画面を上下左右に分けられる。同じPDFの別の場所も並べられる。

![タブを右端へドラッグして画面を分け、境目を動かす](docs/images/demo-split.gif)

### 検索と目次

| 検索 | 目次 |
|---|---|
| ![「飛距離」を探し、見つかった所に色が付いた画面](docs/images/demo-search.png) | ![目次から選んだ見出しが、本文で光っている画面](docs/images/demo-outline.png) |

### ほかにも

- **TeXの邪魔をしない**: 開いたままでもPDFをロックしない。書き出し直すと、見ていた位置のまま新しい中身になる。
- **リンクの枠**: 図表や文献へのリンクを、色の付いた枠で囲める。参照している本文をたどれる番号には、紫の枠が付く。「設定」でオンにする。
- **スライド**: 横長のPDFは1枚の全体を画面に入れ、ホイールの1目盛りで1枚ずつ送る。右クリックで切り替えられる。
- **フォルダ**: 開いたフォルダの中のPDFを、サブフォルダも含めて一覧から選べる。
- **履歴と復元**: 開いたPDFをフォルダ別に並べる。次に起動すると、前回のタブと分割が戻る。
- **コピー**: 選んだ文字に、PDFの場所とページを付けてコピーできる。
- **パスワード付きのPDF**: 開くときに入力する。パスワードは保存しない。

## 使い始める

1. [Releases](https://github.com/rtasan/pdf-viewer/releases/latest)から、`pdf-viewer-…-setup.exe`をダウンロードして開く。
2. PDFを右クリックし、「プログラムから開く」で「pdf-viewer」を選ぶ。スタートメニューから開いて、PDFをドラッグしてもよい。

フォルダの中のPDFを一覧に出すには、次のどれかで開く。

- エクスプローラーで、フォルダか、フォルダの中の何もない所を`Shift`を押しながら右クリックし、「pdf-viewerで開く」を選ぶ。
- フォルダをウィンドウにドラッグする。
- サイドバーの「フォルダ」で「フォルダを選ぶ」を押す。

ダブルクリックで開きたいときは、「プログラムから開く」→「別のプログラムを選択」で「pdf-viewer」を選び、「常に使う」を押す。

動作は、Windows 11（64ビット）で確かめている。やめるときは、Windowsの設定の「アプリ」から取り除く。履歴と設定は`%APPDATA%\pdf-viewer`に残る。

入れずに使うなら、`pdf-viewer-…-windows-x64.zip`を展開して、中の`pdf-viewer.exe`を開く。

## 主な操作

| したいこと | 操作 |
|---|---|
| 参照先へ飛ぶ、戻る | リンクをクリック、`Alt+←` |
| 参照先を横に出す、閉じる | リンクを`Ctrl+クリック`、`Esc` |
| 言葉を探す | `Ctrl+F`、`Enter`で次、`Shift+Enter`で前 |
| ページ番号で移る | `Ctrl+G` |
| 拡大、縮小、元の大きさに戻す | `Ctrl+ホイール`、`Ctrl++`、`Ctrl+-`、`Ctrl+0` |
| スライドを1枚ずつ送る | ホイール、`Space`、`↓`、`→` |
| スライド表示を切り替える | 右クリックして「スライド表示にする」「スライド表示をやめる」 |
| 選んだ文字をコピー | `Ctrl+C`、場所とページも付けるなら`Ctrl+Shift+C` |
| 画面を分ける | タブを端へドラッグ、`Ctrl+\`で右に分ける |
| タブを閉じる、開き直す | `Ctrl+W`、`Ctrl+Shift+T` |
| 隣のタブへ移る | `Ctrl+PageUp`、`Ctrl+PageDown` |
| フォルダの中のPDFを一覧に出す | フォルダを`Shift+右クリック`して「pdf-viewerで開く」 |
| 履歴、フォルダ、目次を出す、隠す | `Ctrl+B` |
| 設定を変える | サイドバーの一番下 |

## ソースから組み立てる

[Rust](https://www.rust-lang.org/ja/tools/install)と[PowerShell 7](https://learn.microsoft.com/ja-jp/powershell/scripting/install/installing-powershell-on-windows)が要る。最初に1回だけ、PDFを描く部品（PDFium）を取得する。

```powershell
pwsh scripts/get-pdfium.ps1
```

入れずに動かす。

```powershell
cargo run --release -- "PDFの場所"
```

組み立てて、普段使う場所に入れる。「プログラムから開く」とスタートメニューにも出る。更新するときも同じ。前の版に戻す方法と、取り除く方法は、[スクリプト](scripts/install.ps1)の先頭にある。

```powershell
pwsh scripts/install.ps1
```

## 開発

- 仕様: [docs/spec.md](docs/spec.md)。「（案）」の項目は、使いながら決める
- 大きな決定の理由: [docs/decisions](docs/decisions/)
- これからやること: [Issues](https://github.com/rtasan/pdf-viewer/issues)
- AIに守らせるルール: [CLAUDE.md](CLAUDE.md)。コードの多くは、AI（Claude Code）と一緒に書いている

チェックは`pwsh scripts/check.ps1`で実行する。GitHub Actionsでも同じものが動く。

新しい版を配るときは、`Cargo.toml`の`version`を上げてmainに入れ、同じ番号のタグ（`v0.1.0`など）を付ける。GitHub Actionsが、インストーラーとzipを付けたリリースの下書きを作る。中身を確かめてから公開する。

## ライセンス

[MIT](LICENSE)。使っている部品のライセンス文は、アプリと同じ場所の`licenses`フォルダに入れている。PDFの表示には[PDFium](https://pdfium.googlesource.com/pdfium/)、画面には[egui](https://github.com/emilk/egui)を使っている。
