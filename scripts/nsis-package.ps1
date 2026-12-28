# Windows 底层打包实现（cargo-packager NSIS），由统一入口 `just release` 调用。
# 交付 qaqh / qaqh-sandbox-exec / qaqh-gpui / qaqh-tui / qaqh-pet 五个原生二进制，绝不含任何
# shell/cmd 过渡包装脚本（ADR-0062 §2.6 / ADR-0063 §2.1）。
# 产物统一落到根 package/（与 Linux/macOS 的 package.py 同目录），不再写到 desktop/target。
#
# 步骤（任一步失败即中止，Fail-Closed）：
#   1. 前置检查 cargo-packager：QAQH_CARGO_PACKAGER、PATH 或 ~/.cargo/bin 已有则直接用；否则 `cargo install`
#   2. `just build-core/desktop/tui/pet <profile>` 编四个二进制
#   3. 有 thumbprint 时：signtool 签 qaqh / qaqh-tui / qaqh-pet（qaqh-gpui 由 cargo-packager 签）
#   4. 把 core/tui/pet 暂存进 desktop target（cargo-packager 从 cargo metadata 派生 binaries_dir）
#   5. cargo packager 产出 NSIS 安装包；有 thumbprint 时验四个二进制与安装包签名
#   6. 按产物发现安装包并写 .sha256 旁车（必须在签名之后），最后打印路径
#
# 签名是本机可选项：thumbprint 来自 `just nsis` 注入或 QAQH_SIGN_THUMBPRINT，
# 绝不写进仓库 manifest，CI runner 没有证书时保持未签名打包（ADR-0082）。
param(
    [string]$Profile = "release",
    [string]$Formats = "nsis",
    [string]$PackageRoot = "",
    [string]$SignThumbprint = "",
    [string]$TimestampUrl = "",
    [switch]$SkipBuild = $false
)

Set-StrictMode -Version Latest
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch { }
$ErrorActionPreference = 'Stop'

$Repo = Split-Path -Parent $PSScriptRoot
$DistDir = if ($PackageRoot) { $PackageRoot } else { Join-Path $Repo 'package' }
$CoreTarget = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Repo 'core/target' }
$DesktopTarget = if ($env:QAQH_GPUI_TARGET_DIR) { $env:QAQH_GPUI_TARGET_DIR } else { Join-Path $Repo 'desktop/target' }
$TuiTarget = if ($env:QAQH_TUI_TARGET_DIR) { $env:QAQH_TUI_TARGET_DIR } else { Join-Path $Repo 'tui/target' }
$PetTarget = if ($env:QAQH_PET_TARGET_DIR) { $env:QAQH_PET_TARGET_DIR } else { Join-Path $Repo 'pets/target' }
$Suffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }

function Resolve-CargoPackager {
    if ($env:QAQH_CARGO_PACKAGER) {
        if (-not (Test-Path -LiteralPath $env:QAQH_CARGO_PACKAGER)) {
            throw "QAQH_CARGO_PACKAGER 指向的文件不存在：$env:QAQH_CARGO_PACKAGER"
        }
        Write-Host "[nsis] 0/4 使用预置 cargo-packager：$env:QAQH_CARGO_PACKAGER"
        return $env:QAQH_CARGO_PACKAGER
    }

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

    $installArgs = @('install', 'cargo-packager', '--version', '0.11.8', '--locked')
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

function Resolve-SignTool {
    $existing = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($existing) { return $existing.Source }

    $rootsKey = 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots'
    $kitRoot = (Get-ItemProperty -Path $rootsKey -Name KitsRoot10 -ErrorAction SilentlyContinue).KitsRoot10
    if (-not $kitRoot) { throw "未找到 Windows SDK（$rootsKey），无法 Authenticode 签名" }
    $candidates = Get-ChildItem -Path (Join-Path $kitRoot 'bin') -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64/signtool.exe' }
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) { return $candidate }
    }
    throw "在 $kitRoot 下找不到 x64/signtool.exe"
}

function Invoke-AppendNestedSignatures {
    param([string]$SignTool, [string]$Path, [string]$Thumb, [string]$TsaUrl)
    foreach ($alg in @('SHA384', 'SHA512')) {
        $appendArgs = @('sign', '/as', '/fd', $alg, '/sha1', $Thumb)
        if ($TsaUrl) {
            $appendArgs += @('/tr', $TsaUrl, '/td', $alg)
        }
        $appendArgs += $Path
        & $SignTool @appendArgs
        if ($LASTEXITCODE -ne 0) { throw "signtool 追加 $alg 嵌套签名失败：$Path（exit=$LASTEXITCODE）" }
    }
}

function Assert-Signed {
    param([string]$Path, [string]$Thumb, [bool]$RequireTimestamp = $false)
    $signature = Get-AuthenticodeSignature -FilePath $Path
    if ($signature.Status -ne 'Valid') {
        throw "签名校验失败（$($signature.Status)）：$Path"
    }
    if (-not $signature.SignerCertificate -or $signature.SignerCertificate.Thumbprint -ne $Thumb) {
        throw "签名者不匹配：$Path（期望 $Thumb）"
    }
    if ($RequireTimestamp -and -not $signature.TimeStamperCertificate) {
        throw "缺少 RFC 3161 时间戳：$Path"
    }
}

$thumb = if ($SignThumbprint) { $SignThumbprint } else { "$($env:QAQH_SIGN_THUMBPRINT)" }
if ($thumb -and $thumb -notmatch '^[0-9A-Fa-f]{40}$') { throw "QAQH_SIGN_THUMBPRINT 必须是 40 位 SHA-1 thumbprint：$thumb" }
$tsaUrl = if ($PSBoundParameters.ContainsKey('TimestampUrl')) {
    $TimestampUrl
} elseif (Test-Path Env:QAQH_SIGN_TSA_URL) {
    "$($env:QAQH_SIGN_TSA_URL)"
} else {
    'http://timestamp.digicert.com'
}

$packager = Resolve-CargoPackager
& $packager --version
if ($LASTEXITCODE -ne 0) { throw "cargo-packager --version 失败（exit=$LASTEXITCODE）" }

if (-not $SkipBuild) {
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
} else {
    Write-Host "[nsis] 1-2c/6 跳过编译（-SkipBuild），复用已就位的构建产物"
}

$coreBin = Join-Path $CoreTarget "$Profile/qaqh$Suffix"
$sandboxBin = Join-Path $CoreTarget "$Profile/qaqh-sandbox-exec$Suffix"
$desktopBin = Join-Path $DesktopTarget "$Profile/qaqh-gpui$Suffix"
$tuiBin = Join-Path $TuiTarget "$Profile/qaqh-tui$Suffix"
$petBin = Join-Path $PetTarget "$Profile/qaqh-pet$Suffix"
foreach ($bin in @($coreBin, $sandboxBin, $desktopBin, $tuiBin, $petBin)) {
    if (-not (Test-Path $bin)) { throw "缺少构建产物：$bin" }
}

$coreManifest = Get-Content -Raw (Join-Path $Repo 'core/Cargo.toml')
$versionMatch = [regex]::Match($coreManifest, '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { throw "无法从 core/Cargo.toml [workspace.package] 读取版本" }
$reported = (& $coreBin --version).Trim()
$expected = "qaqh $($versionMatch.Groups[1].Value)"
if ($reported -ne $expected) { throw "qaqh --version 与 core 清单版本不符：$reported != $expected" }
Write-Host "[nsis] 核心自报版本：$reported"

if ($thumb) {
    $signTool = Resolve-SignTool
    Write-Host "[nsis] 2d/6 Authenticode 三重签名（SHA256 + SHA384 + SHA512）qaqh / qaqh-sandbox-exec / qaqh-tui / qaqh-pet"
    foreach ($bin in @($coreBin, $sandboxBin, $tuiBin, $petBin)) {
        $signArgs = @('sign', '/fd', 'SHA256', '/sha1', $thumb)
        if ($tsaUrl) {
            $signArgs += @('/tr', $tsaUrl, '/td', 'SHA256')
        }
        $signArgs += $bin
        & $signTool @signArgs
        if ($LASTEXITCODE -ne 0) { throw "signtool 签名失败：$bin（exit=$LASTEXITCODE）" }
        Invoke-AppendNestedSignatures -SignTool $signTool -Path $bin -Thumb $thumb -TsaUrl $tsaUrl
        Assert-Signed -Path $bin -Thumb $thumb -RequireTimestamp ([bool]$tsaUrl)
    }
}

Write-Host "[nsis] 4/6 暂存 qaqh / qaqh-sandbox-exec / qaqh-tui / qaqh-pet 到 desktop target（cargo-packager 从 cargo metadata 派生 binaries_dir）"
foreach ($pair in @(
    @{ Src = $coreBin;    Dst = (Join-Path $DesktopTarget "$Profile/qaqh$Suffix") },
    @{ Src = $sandboxBin; Dst = (Join-Path $DesktopTarget "$Profile/qaqh-sandbox-exec$Suffix") },
    @{ Src = $tuiBin;     Dst = (Join-Path $DesktopTarget "$Profile/qaqh-tui$Suffix") },
    @{ Src = $petBin;     Dst = (Join-Path $DesktopTarget "$Profile/qaqh-pet$Suffix") }
)) {
    if ($pair.Dst -ne $pair.Src) {
        Copy-Item -Force $pair.Src $pair.Dst
    }
}

$binariesDir = Join-Path $DesktopTarget $Profile
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

$packagerArgs = @('--formats', $Formats, '--release', '--out-dir', $DistDir)
if ($thumb) {
    $configPath = Join-Path $env:TEMP 'qaqh-packager-config.json'
    $json = & python3 (Join-Path $Repo 'scripts/packager-config.py') `
        --manifest (Join-Path $Repo 'desktop/crates/qaqh-gpui/Cargo.toml') `
        --version $versionMatch.Groups[1].Value `
        --binaries-dir $binariesDir `
        --out-dir $DistDir `
        --sign-thumbprint $thumb `
        --timestamp-url $tsaUrl
    if ($LASTEXITCODE -ne 0) { throw "生成 cargo-packager 配置失败（exit=$LASTEXITCODE）" }
    # serde_json 不接受 UTF-8 BOM，必须显式无 BOM 写入。
    [IO.File]::WriteAllText($configPath, $json, (New-Object Text.UTF8Encoding($false)))
    $packagerArgs = @('--config', $configPath) + $packagerArgs
}
Write-Host "[nsis] 5/6 cargo packager $($packagerArgs -join ' ')"
$before = Get-Date
Push-Location (Join-Path $Repo 'desktop/crates/qaqh-gpui')
try {
    & $packager @packagerArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo packager 失败（exit=$LASTEXITCODE）" }
} finally {
    Pop-Location
}

$artifacts = Get-ChildItem -Path $DistDir -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Extension -eq '.exe' -and $_.LastWriteTime -ge $before -and $_.Name -match 'setup|install' } |
    Sort-Object LastWriteTime
if (-not $artifacts) {
    throw "cargo packager 报告成功但未在 $DistDir 下发现 NSIS 安装包（*.exe / setup|install）"
}
if ($thumb) {
    Write-Host "[nsis] 6/6 追加嵌套签名（SHA384 + SHA512）并验签：qaqh-gpui / qaqh / qaqh-sandbox-exec / qaqh-tui / qaqh-pet / 安装包"
    $signTool = Resolve-SignTool
    foreach ($artifact in $artifacts) {
        Invoke-AppendNestedSignatures -SignTool $signTool -Path $artifact.FullName -Thumb $thumb -TsaUrl $tsaUrl
    }
    Invoke-AppendNestedSignatures -SignTool $signTool -Path $desktopBin -Thumb $thumb -TsaUrl $tsaUrl
    foreach ($bin in @(
        $desktopBin,
        (Join-Path $DesktopTarget "$Profile/qaqh$Suffix"),
        (Join-Path $DesktopTarget "$Profile/qaqh-sandbox-exec$Suffix"),
        (Join-Path $DesktopTarget "$Profile/qaqh-tui$Suffix"),
        (Join-Path $DesktopTarget "$Profile/qaqh-pet$Suffix")
    )) {
        Assert-Signed -Path $bin -Thumb $thumb -RequireTimestamp ([bool]$tsaUrl)
    }
    foreach ($artifact in $artifacts) { Assert-Signed -Path $artifact.FullName -Thumb $thumb -RequireTimestamp ([bool]$tsaUrl) }
}
Write-Host "[nsis] 产物："
foreach ($artifact in $artifacts) {
    $digest = (Get-FileHash -Algorithm SHA256 $artifact.FullName).Hash.ToLower()
    [IO.File]::WriteAllText("$($artifact.FullName).sha256", "$digest  $($artifact.Name)`n")
    Write-Host "  $($artifact.FullName)  ($([math]::Round($artifact.Length / 1MB, 1)) MiB)"
    Write-Host "  sha256  $digest  $($artifact.Name).sha256"
}