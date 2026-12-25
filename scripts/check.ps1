# 手元とGitHub Actionsで同じチェックを実行する。1つでも失敗したら止まる。
$ErrorActionPreference = 'Stop'
$steps = @(
    @('fmt', '--check'),
    @('clippy', '--all-targets', '--locked', '--', '-D', 'warnings'),
    @('test', '--locked')
)
foreach ($step in $steps) {
    Write-Host "==> cargo $step"
    & cargo @step
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
