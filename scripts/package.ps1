# 配るためのzipとインストーラーを`target/package/`に作る。先に`scripts/get-pdfium.ps1`でPDFiumを取得しておく。
# インストーラーを作るにはInno Setup 6が要る。なければzipだけを作る。
# 手元で作ると、実行ファイルの中に、このPCのユーザー名を含む場所が残る。配るものは、GitHub Actionsで作る。
$ErrorActionPreference = 'Stop'
# cargoはUTF-8で書き出す。日本語のWindowsの初期値のまま読むと、文字が化ける。
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$root = (Resolve-Path "$PSScriptRoot/..").Path
$manifest = "$root/Cargo.toml"
$target = 'x86_64-pc-windows-msvc'

cargo build --release --locked --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$metadata = cargo metadata --locked --format-version 1 --filter-platform $target --manifest-path $manifest | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$tree = cargo tree --locked --prefix none -e normal --target $target -p pdf-viewer -f '{p}' --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$version = ($metadata.packages | Where-Object name -EQ 'pdf-viewer').version
$name = "pdf-viewer-$version-windows-x64"
$out = "$root/target/package"
$dir = "$out/$name"
if (Test-Path $dir) { Remove-Item $dir -Recurse }
$null = New-Item -ItemType Directory -Force "$dir/licenses/pdfium"

$pdfium = "$root/.deps/pdfium"
Copy-Item "$root/target/release/pdf-viewer.exe", "$pdfium/bin/pdfium.dll" $dir
Copy-Item "$root/LICENSE" "$dir/LICENSE.txt"
Copy-Item "$root/docs/usage.txt" "$dir/使い方.txt"
Copy-Item "$pdfium/LICENSE" "$dir/licenses/pdfium/pdfium-binaries.txt"
Copy-Item "$pdfium/licenses/*" "$dir/licenses/pdfium"

# 部品の配布物にライセンス文が入っていないものは、`licenses/`に置いた文を使う。
$kept = @{ accesskit = 'accesskit.txt'; profiling = 'profiling.txt' }
'ecolor', 'eframe', 'egui', 'egui-winit', 'egui_glow', 'emath', 'epaint', 'epaint_default_fonts' |
    ForEach-Object { $kept[$_] = 'egui.txt' }
$used = $tree | ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique
# 同じ文は1つにまとめ、使っている部品の名前を並べる。
$texts = [ordered]@{}
function Add-Text([string]$owner, [string]$path) {
    $text = [IO.File]::ReadAllText($path).Replace("`r`n", "`n").Trim()
    if (-not $texts.Contains($text)) { $texts[$text] = [Collections.Generic.List[string]]::new() }
    if (-not $texts[$text].Contains($owner)) { $texts[$text].Add($owner) }
}
Add-Text 'Rustの標準ライブラリ' "$root/licenses/rust.txt"
foreach ($package in $metadata.packages | Sort-Object name) {
    $owner = "$($package.name) $($package.version)"
    if (-not $package.source -or $used -notcontains "$($package.name) v$($package.version)") { continue }
    $source = Split-Path $package.manifest_path
    $files = @(Get-ChildItem $source -File | Where-Object Name -Match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)')
    if ($files.Count -eq 0) {
        if (-not $kept[$package.name]) { throw "$owner のライセンス文が見つからない。licenses/に置く" }
        $files = @(Get-Item "$root/licenses/$($kept[$package.name])")
    }
    # 組み込まれる文字の形（フォント）には、別のライセンスがある。
    if ($package.name -eq 'epaint_default_fonts') { $files += Get-ChildItem $source -File -Recurse -Filter *.txt }
    foreach ($file in $files) { Add-Text $owner $file.FullName }
}
$line = '=' * 72
$parts = $texts.GetEnumerator() | ForEach-Object { "$line`n$($_.Value -join "`n")`n$line`n`n$($_.Key)`n" }
[IO.File]::WriteAllText("$dir/licenses/rust-packages.txt", ($parts -join "`n"))

$zip = "$out/$name.zip"
Compress-Archive $dir $zip -Force
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (Test-Path $iscc) {
    & $iscc /Qp "/DVersion=$version" "/DSource=$dir" "/O$out" "$PSScriptRoot/installer.iss"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} elseif ($env:GITHUB_ACTIONS) {
    throw 'Inno Setupがない'
} else {
    Write-Host 'Inno Setupがないので、インストーラーは作らない'
}
Write-Host "$zip を作った（$([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB、部品 $($used.Count - 1) 個）"
