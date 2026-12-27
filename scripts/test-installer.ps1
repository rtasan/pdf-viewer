# インストーラーで入れる、上から入れ直す、取り除く、を試す。使っている環境を変えるので、GitHub Actionsでだけ動かす。
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'GitHub Actionsでだけ動かす' }
$setup = Get-Item "$PSScriptRoot/../target/package/*-setup.exe"
$dir = "$env:LOCALAPPDATA\Programs\pdf-viewer"
$exe = "$dir\pdf-viewer.exe"
$key = 'HKCU:\Software\Classes\Applications\pdf-viewer.exe'
$folderKeys = [ordered]@{
    'HKCU:\Software\Classes\Directory\shell\pdf-viewer' = '%1'
    'HKCU:\Software\Classes\Directory\Background\shell\pdf-viewer' = '%V'
}
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'pdf-viewer.lnk'
$apps = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
$record = "$env:APPDATA\pdf-viewer\history.json"

function Assert($ok, [string]$what) {
    if (-not $ok) { throw "違う: $what" }
    Write-Host "OK: $what"
}
function Invoke-Quiet([string]$path) {
    $process = Start-Process $path '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
    Assert ($process.ExitCode -eq 0) "$(Split-Path $path -Leaf) が成功する"
}

$null = New-Item -ItemType Directory -Force (Split-Path $record)
Set-Content $record '{}'
foreach ($time in '初めて', '上から') {
    Invoke-Quiet $setup.FullName
    foreach ($file in $exe, "$dir\pdfium.dll", "$dir\使い方.txt", "$dir\licenses\rust-packages.txt", $link) {
        Assert (Test-Path $file) "$time：$file がある"
    }
    $command = (Get-Item "$key\shell\open\command").GetValue('')
    Assert ($command -eq "`"$exe`" `"%1`"") "$time：「プログラムから開く」の登録 $command"
    Assert ((Get-Item "$key\SupportedTypes").GetValueNames() -contains '.pdf') "$time：PDFに対応している"
    foreach ($folderKey in $folderKeys.Keys) {
        $command = (Get-Item "$folderKey\command").GetValue('')
        Assert ($command -eq "`"$exe`" `"$($folderKeys[$folderKey])`"") "$time：フォルダの右クリックの登録 $command"
        Assert ((Get-Item $folderKey).GetValue('') -eq 'pdf-viewerで開く') "$time：フォルダの右クリックに出る名前"
    }
    # 登録だけでなく、Windowsが作るメニューに本当に入るか。
    $verbs = (New-Object -ComObject Shell.Application).Namespace($dir).Self.Verbs() | ForEach-Object Name
    Assert ($verbs -contains 'pdf-viewerで開く') "$time：フォルダのメニューの項目 $($verbs -join '、')"
    $listed = @(Get-ItemProperty $apps -ErrorAction Ignore | Where-Object DisplayName -Like 'pdf-viewer*')
    Assert ($listed.Count -eq 1) "$time：アプリの一覧に1つだけ出る"
}
# 引数の間違いを知らせて終わる所まで動けば、必要なDLLはそろっている。
$process = Start-Process $exe '--bench' -Wait -PassThru
Assert ($process.ExitCode -eq 2) 'アプリが動き始める'

Invoke-Quiet "$dir\unins000.exe"
# 取り除くアプリは、自分を消すために、終わった後も少し動く。
foreach ($wait in 1..20) { if (Test-Path $dir) { Start-Sleep -Milliseconds 500 } }
foreach ($path in @($dir, $key) + $folderKeys.Keys + $link) { Assert (-not (Test-Path $path)) "$path が消える" }
Assert (Test-Path $record) '履歴と設定は残る'
