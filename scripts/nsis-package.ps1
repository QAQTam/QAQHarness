# Windows NSIS 安装包支线（cargo-packager）。
# 与 `just package`（scripts/package.py：zip/tar.gz + install.ps1/install.sh）并存，
# 但两者装配口径必须一致：只交付 `qaqh` + `qaqh-gpui` 两个原生二进制，绝不含任何
# shell/cmd 过渡包装脚本（ADR-0062 §2.6 / ADR-0063 §2.1）。
#
# 步骤（任一步失败即中止，Fail-Closed）：
#   1. 前置检查 cargo-packager：已就绪直接用；缺失则自动 `cargo install cargo-packager`
#      （装机失败才中止，并把 `just package` 作为替代口径提示出来）
#   2. `just build-core <profile>`   → <core-target>/<profile>/qaqh(.exe)
#   3. `just build-desktop <profile>`→ <desktop-target>/<profile>/qaqh-gpui(.exe)
#   4. 把 qaqh 暂存进 desktop target（cargo-packager 只认 out_dir 下的裸名）
#   5. cargo packager --formats nsis 装配，最后按产物发现而不是猜输出路径
param(
    [string]$Profile = "release",
    [string]$Formats = "nsis"
)

Set-StrictMode -Version Latest
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch { }
$ErrorActionPreference = 'Stop'

$Repo = Split-Path -Parent $PSScriptRoot
$CoreTarget = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Repo 'core/target' }
$DesktopTarget = if ($env:QAQH_GPUI_TARGET_DIR) { $env:QAQH_GPUI_TARGET_DIR } else { Join-Path $Repo 'desktop/target' }
$TuiTarget = if ($env:QAQH_TUI_TARGET_DIR) { $env:QAQH_TUI_TARGET_DIR } else { Join-Path $Repo 'tui/target' }
$PetTarget = if ($env:QAQH_PET_TARGET_DIR) { $env:QAQH_PET_TARGET_DIR } else { Join-Path $Repo 'pets/target' }
$Suffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }

function Resolve-CargoPackager {
    $existing = Get-Command cargo-packager -ErrorAction SilentlyContinue
    if ($existing) {
        Write-Host "[nsis] 0/4 cargo-packager 已就绪：$($existing.Source)"
        return $existing.Source
    }

    $homeDir = if ($env:USERPROFILE) { $env:USERPROFILE } else { $HOME }
    $candidates = @()
    if ($env:CARGO_HOME) { $candidates += (Join-Path $env:CARGO_HOME 'bin/cargo-packager.exe') }
    $candidates += (Join-Path $homeDir '.cargo/bin/cargo-packager.exe')
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) {
            Write-Host "[nsis] 0/4 cargo-packager 已就绪（不在 PATH，直接用绝对路径）：$candidate"
            return $candidate
        }
    }

    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "未找到 cargo，无法自动安装 cargo-packager；请先装 Rust 工具链"
    }

    $installArgs = @('install', 'cargo-packager', '--locked')
    if ($env:QAQH_JOBS) { $installArgs += "-j$($env:QAQH_JOBS)" }
    Write-Host "[nsis] 0/4 未检测到 cargo-packager，自动安装：cargo $($installArgs -join ' ')（首次需数分钟，可用 QAQH_JOBS 限并发）"
    & cargo @installArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo install cargo-packager 失败（exit=$LASTEXITCODE）；也可改用 just package 走 zip/tar.gz 口径"
    }

    $installed = Get-Command cargo-packager -ErrorAction SilentlyContinue
    if ($installed) {
        Write-Host "[nsis] 0/4 cargo-packager 安装完成：$($installed.Source)"
        return $installed.Source
    }
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) {
            Write-Host "[nsis] 0/4 cargo-packager 安装完成（当前会话 PATH 未刷新，用绝对路径）：$candidate"
            return $candidate
        }
    }
    throw "cargo install 报告成功，但在 PATH 与 ~/.cargo/bin 都找不到 cargo-packager"
}

$packager = Resolve-CargoPackager
& $packager --version
if ($LASTEXITCODE -ne 0) { throw "cargo-packager --version 失败（exit=$LASTEXITCODE）" }

Write-Host "[nsis] 1/4 编译核心（$Profile）"
& just build-core $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-core $Profile 失败" }

Write-Host "[nsis] 2/4 编译桌面端（$Profile）"
& just build-desktop $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-desktop $Profile 失败" }

Write-Host "[nsis] 2b/5 编译独立 TUI（$Profile）"
& just build-tui $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-tui $Profile 失败" }

Write-Host "[nsis] 2c/5 编译独立桌宠（$Profile）"
& just build-pet $Profile
if ($LASTEXITCODE -ne 0) { throw "just build-pet $Profile 失败" }

$coreBin = Join-Path $CoreTarget "$Profile/qaqh$Suffix"
$desktopBin = Join-Path $DesktopTarget "$Profile/qaqh-gpui$Suffix"
$tuiBin = Join-Path $TuiTarget "$Profile/qaqh-tui$Suffix"
$petBin = Join-Path $PetTarget "$Profile/qaqh-pet$Suffix"
foreach ($bin in @($coreBin, $desktopBin, $tuiBin, $petBin)) {
    if (-not (Test-Path $bin)) { throw "缺少构建产物：$bin" }
}

$reported = (& $coreBin --version).Trim()
if ($reported -notmatch '^qaqh \d') { throw "qaqh --version 输出形状不符：$reported" }
Write-Host "[nsis] 核心自报版本：$reported"

Write-Host "[nsis] 3/5 暂存 qaqh / qaqh-tui / qaqh-pet 到 desktop target（cargo-packager 只认 out_dir 裸名）"
foreach ($pair in @(
    @{ Src = $coreBin; Dst = (Join-Path $DesktopTarget "$Profile/qaqh$Suffix") },
    @{ Src = $tuiBin;  Dst = (Join-Path $DesktopTarget "$Profile/qaqh-tui$Suffix") },
    @{ Src = $petBin;  Dst = (Join-Path $DesktopTarget "$Profile/qaqh-pet$Suffix") }
)) {
    if ($pair.Dst -ne $pair.Src) {
        Copy-Item -Force $pair.Src $pair.Dst
    }
}

$outDir = Join-Path $DesktopTarget $Profile
Write-Host "[nsis] 4/5 cargo packager --formats $Formats --out-dir $outDir"
$before = Get-Date
Push-Location (Join-Path $Repo 'desktop/crates/qaqh-gpui')
try {
    & $packager --formats $Formats --release --out-dir $outDir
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