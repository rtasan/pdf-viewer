# pdf-viewer（仮名）

Windows用の、自分専用の軽いPDF閲覧アプリ。1つのウィンドウの中で、VSCodeのようにタブと画面分割を使える。

- TeXのビルド中に開いていてもPDFをロックしない
- 重い資料でもスクロールが滑らか
- 図や文献への参照を、本文の横に並べて見られる
- 最近開いたPDFをフォルダ別に表示する

最初に決めた機能は一通り入っている。仕様は[docs/spec.md](docs/spec.md)を参照。「（案）」の項目は、使いながら決める。

## 使い始める

最初に1回だけ、PDFを描く部品（PDFium）を取得する。

```powershell
pwsh scripts/get-pdfium.ps1
```

組み立てて、普段使う場所に入れる。更新するときも同じ。

```powershell
pwsh scripts/install.ps1
```

PDFの「プログラムから開く」と、スタートメニューに出る。前の版に戻す方法と、取り除く方法は、[スクリプト](scripts/install.ps1)の先頭にある。

## 主な操作

| したいこと | 操作 |
|---|---|
| 参照先へ飛ぶ、戻る | リンクをクリック、`Alt+←` |
| 参照先を横に出す、閉じる | リンクを`Ctrl+クリック`、`Esc` |
| 言葉を探す | `Ctrl+F`、`Enter`で次、`Shift+Enter`で前 |
| ページ番号で移る | `Ctrl+G` |
| 拡大、縮小、幅に合わせる | `Ctrl+ホイール`、`Ctrl++`、`Ctrl+-`、`Ctrl+0` |
| 選んだ文字をコピー | `Ctrl+C`、場所とページも付けるなら`Ctrl+Shift+C` |
| 画面を分ける | タブを端へドラッグ、`Ctrl+\`で右に分ける |
| タブを閉じる、開き直す | `Ctrl+W`、`Ctrl+Shift+T` |
| 隣のタブへ移る | `Ctrl+PageUp`、`Ctrl+PageDown` |
| 履歴と目次を出す、隠す | `Ctrl+B` |
| 設定を変える | サイドバーの一番下 |

## 開発

- これからやること: [Issues](https://github.com/rtasan/pdf-viewer/issues)
- やったことの記録: [Pull requests](https://github.com/rtasan/pdf-viewer/pulls?q=is%3Apr)
- 大きな決定の理由: [docs/decisions](docs/decisions/)
- AIに守らせるルール: [CLAUDE.md](CLAUDE.md)

入れずに動かすときは、次のコマンドを使う。

```powershell
cargo run --release -- "PDFの場所"
```

チェックは`pwsh scripts/check.ps1`で実行する。GitHub Actionsでも同じものが動く。
