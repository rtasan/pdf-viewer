# PDFiumを取得して`.deps/pdfium/`に展開する。版を上げるときは、下の2つを一緒に変える。
$ErrorActionPreference = 'Stop'
$version = 'chromium/8230'
$sha256 = '87e9e231c61305fb571cd18e2fa19f9d95a2f3604bd2214a82153da9bfaebdfa'

$dir = Join-Path $PSScriptRoot '../.deps/pdfium'
$archive = Join-Path $dir 'pdfium-win-x64.tgz'
New-Item -ItemType Directory -Force $dir | Out-Null
$tag = [uri]::EscapeDataString($version)
Invoke-WebRequest "https://github.com/bblanchon/pdfium-binaries/releases/download/$tag/pdfium-win-x64.tgz" -OutFile $archive
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne $sha256) {
    Remove-Item $archive
    throw 'ダウンロードしたファイルのハッシュが一致しない'
}
# Git付属の`tar`は`C:`をホスト名と解釈して失敗するので、Windows標準のものを使う。
& "$env:SystemRoot/System32/tar.exe" -xzf $archive -C $dir
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host "PDFium $version を $dir に展開した"
