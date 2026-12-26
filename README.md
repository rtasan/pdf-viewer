# pdf-viewer（仮名）

Windows用の、自分専用の軽いPDF閲覧アプリ。1つのウィンドウの中で、VSCodeのようにタブと画面分割を使える。

- TeXのビルド中に開いていてもPDFをロックしない
- 重い資料でもスクロールが滑らか
- 最近開いたPDFをフォルダ別に表示する

現在は開発中で、PDFの表示、ズーム、タブ、分割、自動再読込、前回の状態の復元、開いたPDFの一覧ができる。仕様は[docs/spec.md](docs/spec.md)を参照。

## 開発

- これからやること: [Issues](https://github.com/rtasan/pdf-viewer/issues)
- やったことの記録: [Pull requests](https://github.com/rtasan/pdf-viewer/pulls?q=is%3Apr)
- 大きな決定の理由: [docs/decisions](docs/decisions/)
- AIに守らせるルール: [CLAUDE.md](CLAUDE.md)

最初に1回だけ`pwsh scripts/get-pdfium.ps1`でPDFiumを取得する。その後は次のコマンドで動かす。

```powershell
cargo run --release -- "PDFの場所"
```

チェックは`pwsh scripts/check.ps1`で実行する。GitHub Actionsでも同じものが動く。
