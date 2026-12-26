# pdf-viewer

Windows用の自分専用PDFビューワー。何を作るかは`docs/spec.md`が正。仕様が変わる変更では、同じPRで`docs/spec.md`も直す。「（案）」の項目を確定扱いにしない。

## コマンド

- 全チェック（CIと同じ）: `pwsh scripts/check.ps1`
- テストを1つだけ: `cargo test テスト名`
- 操作と見た目の確認（画面を使わない）: `pwsh scripts/stage.ps1 台本 出力先`。台本の書き方は、スクリプトの先頭にある
- 速度の測定: `docs/benchmark.md`に従い、必ず`--release`で行う
- 測定用PDFを作る: `cargo run --release -p testpdf`

## 進め方

- 1 Issue = 1ブランチ = 1 PR。着手前にIssueの完了条件を読み、曖昧なら実装前に聞く。誤字などの小さな修正はIssueなしでよい。
- 大きな変更は、先に計画をIssueに書いて了承を得る。PRは小さく保つ。
- バグ修正は、先に再現する失敗テストを書く。
- PRには実行した結果を証拠として書き、確認できていないことも書く。画面の変更にはスクリーンショットを付ける。
- PRのマージは本人の了承後に行う。mainへ直接pushしない。
- 大きな決定は`docs/decisions/`に残す。
- Issue、PR、コミット、文書は日本語。コミットは`feat:` `fix:` `docs:` `chore:`で始める。
- 個人の資料のPDFや、その中身が写る画像をリポジトリに入れない。テスト用PDFは合成して作る。
