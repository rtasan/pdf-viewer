# 普段使う場所に入れ、PDFの「プログラムから開く」、フォルダの右クリック、スタートメニューに出す。管理者の権限はいらない。
#
#   pwsh scripts/install.ps1                               今のソースを組み立てて入れる
#   pwsh scripts/install.ps1 -From target/versions/PR43    組み立て済みの版を入れる。前の版に戻すときに使う
#   pwsh scripts/install.ps1 -Remove                       取り除く。履歴と設定は残す
param(
    [string]$From,
    [switch]$Remove,
    # 下の3つは、このスクリプトを試すときだけ変える。
    [string]$To = "$env:LOCALAPPDATA\Programs\pdf-viewer",
    [string]$Classes = 'HKCU:\Software\Classes',
    [string]$Menu = [Environment]::GetFolderPath('Programs')
)
$ErrorActionPreference = 'Stop'
$files = 'pdf-viewer.exe', 'pdfium.dll'
$exe = Join-Path $To $files[0]
$key = "$Classes\Applications\pdf-viewer.exe"
# フォルダの右クリックと、フォルダを開いた中の何もない所の右クリック。
$folderKeys = [ordered]@{
    "$Classes\Directory\shell\pdf-viewer" = '%1'
    "$Classes\Directory\Background\shell\pdf-viewer" = '%V'
}
$link = Join-Path $Menu 'pdf-viewer.lnk'

# 動いている間は、実行ファイルを入れ替えられない。
if (Get-Process pdf-viewer -ErrorAction Ignore | Where-Object Path -EQ $exe) {
    Write-Host 'pdf-viewerを閉じてから、もう一度実行してください。'
    exit 1
}

if ($Remove) {
    $old = @($key) + $folderKeys.Keys + $link + ($files | ForEach-Object { Join-Path $To $_ })
    $old | Where-Object { Test-Path $_ } | Remove-Item -Recurse
    # ほかのファイルを巻き込まないように、空のときだけ消す。
    if ((Test-Path $To) -and -not (Get-ChildItem $To -Force)) {
        Remove-Item $To
    }
    Write-Host "取り除きました。履歴と設定は $env:APPDATA\pdf-viewer に残っています。"
    exit
}

if (-not $From) {
    cargo build --release --locked --manifest-path "$PSScriptRoot/../Cargo.toml"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $From = "$PSScriptRoot/../target/release"
}
# 片方だけが入れ替わらないように、先に両方あるかを確かめる。
$sources = $files | ForEach-Object { Get-Item (Join-Path $From $_) }
$null = New-Item -ItemType Directory -Force $To
$sources | Copy-Item -Destination $To

$null = New-Item "$key\shell\open\command" -Force -Value "`"$exe`" `"%1`""
$null = New-Item "$key\SupportedTypes" -Force
$null = New-ItemProperty "$key\SupportedTypes" -Name '.pdf' -Value ''
$null = New-ItemProperty $key -Name FriendlyAppName -Value 'pdf-viewer' -Force

foreach ($folderKey in $folderKeys.Keys) {
    $null = New-Item "$folderKey\command" -Force -Value "`"$exe`" `"$($folderKeys[$folderKey])`""
    Set-Item $folderKey -Value 'pdf-viewerで開く'
    $null = New-ItemProperty $folderKey -Name Icon -Value "`"$exe`"" -Force
}

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
$shortcut.TargetPath = $exe
$shortcut.Save()

Write-Host "$To に入れました。"
Write-Host 'PDFを右クリックし、「プログラムから開く」で「pdf-viewer」を選ぶと使えます。'
Write-Host '見つからなければ、「別のプログラムを選択」の一覧から選んでください。'
