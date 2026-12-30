# 画面を出さずに台本どおりに操作し、見た目をPNGに残す。
#
#   pwsh scripts/stage.ps1 台本.txt 出力先のフォルダ [記録のフォルダ]
#
# 台本は1行に1つの命令を書く。位置と大きさは、ウィンドウの中のピクセル（1920×1111、125%）。
# 行の終わりに ctrl、shift、alt を付けると、押しながら行う。
#
#   open C:\資料\a.pdf        開く
#   restore                   記録のフォルダから、前回のタブを戻す
#   move 300 200              ポインターを動かす
#   click 300 200 [right|middle|double]
#   drag 300 200 500 260
#   wheel 900 600 -3          ホイールの目盛り。下へ動かすなら負
#   key Left alt              キーの名前はeguiのもの（Enter、Escape、F3、PageDown、Aなど）
#   text 図                   文字を入力する
#   wait 500                  ミリ秒。描画を待つ間も、本物と同じように動く
#   shot 名前 [左 上 幅 高さ]
#   size 1200 720             ウィンドウの大きさを変える
#   glide 300 200 600         600ミリ秒かけてポインターを動かす
#   press、release            その場でボタンを押す、離す
#   film                      動きを写し始める
#   cut 名前                  写し終え、「名前-000」からの画像と、時刻とポインターの一覧を残す
#   time 説明                 前のtimeからのフレーム数と、1フレームの計算の時間を出す
param(
    [Parameter(Mandatory)][string]$Script,
    [Parameter(Mandatory)][string]$Out,
    [string]$Data
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$null = New-Item -ItemType Directory -Force $Out
$env:STAGE_SCRIPT = (Resolve-Path $Script).Path
$env:STAGE_OUT = (Resolve-Path $Out).Path
if (-not $Data) {
    # 本人の記録には触れない。
    $Data = Join-Path $env:STAGE_OUT 'data'
}
$env:PDF_VIEWER_DATA = $Data
cargo test --release --locked --quiet -- --ignored --exact --nocapture 'stage::台本どおりに操作して写す' |
    Where-Object { $_ -and $_ -notmatch '^(running|test result|\.$)' }
$failed = $LASTEXITCODE
Add-Type -AssemblyName System.Drawing
foreach ($file in Get-ChildItem $env:STAGE_OUT -Filter *.bmp) {
    $image = [Drawing.Image]::FromFile($file.FullName)
    $image.Save([IO.Path]::ChangeExtension($file.FullName, 'png'), [Drawing.Imaging.ImageFormat]::Png)
    $image.Dispose()
    Remove-Item $file.FullName
}
exit $failed
