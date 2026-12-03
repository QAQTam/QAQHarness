# Windows NSIS 安装包支线（cargo-packager）。
# 与 `just package`（scripts/package.py：zip/tar.gz + install.ps1/install.sh）并存，
# 但两者装配口径必须一致：只交付 `qaqh` + `qaqh-gpui` 两个原生二进制，绝不含任何
# shell/cmd 过渡包装脚本（ADR-0062 §2.6 / ADR-0063 §2.1）。
#
# 步骤（任一步失败即中止，Fail-Closed）：
#   1. 前置检查 cargo-packager（缺则给出安装命令）
#   2. `just build-core <profile>`   → <core-target>/<profile>/qaqh(.exe)
#   3. `just build-desktop <profile>`→ <desktop-target>/<profile>/qaqh-gpui(.exe)
#   4. 把 qaqh 暂存进 desktop target（cargo-packager 只认 out_dir 下的裸名）
#   5. cargo packager --formats nsis 装配，最后按产物发现而不是猜输出路径
param(
    [string]$Profile = "release",
    [string]$Formats = "nsis"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = Split-Path -Parent $PSScriptRoot
$CoreTarget = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Repo 'core/target' }
$DesktopTarget = if ($env:QAQH_GPUI_TARGET_DIR) { $env:QAQH_GPUI_TARGET_DIR } else { Join-Path $Repo 'desktop/target' }
$Suffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }

if (-not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
    throw "cargo-packager 未安装。先执行：cargo install cargo-packager --locked（或用 `just package` 走 zip/tar.gz 口径）"
}

Write-Host "[nsis] 1/4 编译核心（$Profile）"
& just build-core $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-core $Profile 失败" }

Write-Host "[nsis] 2/4 编译桌面端（$Profile）"
& just build-desktop $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-desktop $Profile 失败" }

$coreBin = Join-Path $CoreTarget "$Profile/qaqh$Suffix"
$desktopBin = Join-Path $DesktopTarget "$Profile/qaqh-gpui$Suffix"
foreach ($bin in @($coreBin, $desktopBin)) {
    if (-not (Test-Path $bin)) { throw "缺少构建产物：$bin" }
}

$reported = (& $coreBin --version).Trim()
if ($reported -notmatch '^qaqh \d') { throw "qaqh --version 输出形状不符：$reported" }
Write-Host "[nsis] 核心自报版本：$reported"

Write-Host "[nsis] 3/4 暂存 qaqh 到 desktop target（cargo-packager 只认 out_dir 裸名）"
$staged = Join-Path $DesktopTarget "$Profile/qaqh$Suffix"
if ($staged -ne $coreBin) {
    Copy-Item -Force $coreBin $staged
}

Write-Host "[nsis] 4/4 cargo packager --formats $Formats"
$before = Get-Date
Push-Location (Join-Path $Repo 'desktop/crates/qaqh-gpui')
try {
    & cargo packager --formats $Formats --release
    if ($LASTEXITCODE -ne 0) { throw "cargo packager 失败（exit=$LASTEXITCODE）" }
} finally {
    Pop-Location
}

$artifacts = Get-ChildItem -Path $DesktopTarget -Recurse -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Extension -eq '.exe' -and $_.LastWriteTime -ge $before -and $_.Name -match 'setup|install' } |
    Sort-Object LastWriteTime
if (-not $artifacts) {
    throw "cargo packager 报告成功但未在 $DesktopTarget 下发现 NSIS 安装包（*.exe / setup|install）"
}
Write-Host "[nsis] 产物："
$artifacts | ForEach-Object { Write-Host "  $($_.FullName)  ($([math]::Round($_.Length / 1MB, 1)) MiB)" }

foreach ($artifact in $artifacts) {
    $digest = (Get-FileHash -Algorithm SHA256 $artifact.FullName).Hash.ToLower()
    Write-Host "  sha256  $digest  $($artifact.Name)"
}