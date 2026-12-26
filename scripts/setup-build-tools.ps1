<#
.SYNOPSIS
Ensure Windows native C/ASM build accelerators (cmake, ninja, nasm; optional sccache)
and the SHA256-verified mold nightly Windows COFF linker are installed and on PATH.
#>
[CmdletBinding()]
param(
    [switch]$CheckOnly,
    [switch]$WithSccache,
    [switch]$SkipMold,
    [switch]$ForceMold
)

$ErrorActionPreference = 'Stop'

# Pinned Windows x86-64 COFF-only mold nightly release asset (QAQTam/mold @ 1d60f35).
$MoldTag = 'nightly-1d60f35'
$MoldCommitPrefix = '1d60f352'
$MoldAssetName = 'mold-nightly-1d60f35-x86_64-windows-coff.zip'
$MoldZipUrl = "https://github.com/QAQTam/mold/releases/download/$MoldTag/$MoldAssetName"
$MoldZipSha256 = 'ba2b54d6754a49b94289f75c76cbe54eb481f98623d6453ed6241b6727f890d7'

function Get-VsInstallPaths {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return @() }
    $paths = & $vswhere -all -products * -property installationPath 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $paths) { return @() }
    return @($paths | Where-Object { $_ -and (Test-Path $_) })
}

function Find-ToolExe {
    param(
        [string]$ExeName,
        [string[]]$ExtraDirs = @()
    )
    $cmd = Get-Command $ExeName -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source -and (Test-Path $cmd.Source)) {
        return $cmd.Source
    }
    foreach ($dir in $ExtraDirs) {
        if (-not $dir) { continue }
        $candidate = Join-Path $dir $ExeName
        if (Test-Path $candidate) { return $candidate }
    }
    return $null
}

function Add-UserPathDir {
    param([string]$Dir)
    if (-not $Dir -or -not (Test-Path $Dir)) { return $false }
    $normDir = $Dir.TrimEnd('\')

    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if (-not $key) { throw 'Failed to open HKCU\Environment registry key' }
    try {
        $raw = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = if ($key.GetValueNames() -contains 'Path') {
            $key.GetValueKind('Path')
        } else {
            [Microsoft.Win32.RegistryValueKind]::ExpandString
        }
        $entries = @($raw -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
        $exists = $false
        foreach ($e in $entries) {
            if ($e.TrimEnd('\').Equals($normDir, [System.StringComparison]::OrdinalIgnoreCase)) {
                $exists = $true
                break
            }
        }
        if (-not $exists) {
            $newRaw = (($entries + $normDir) -join ';')
            $key.SetValue('Path', $newRaw, $kind)
        }
    } finally {
        $key.Close()
    }

    $procEntries = @($env:Path -split ';' | Where-Object { $_ })
    if (-not ($procEntries | Where-Object { $_.TrimEnd('\').Equals($normDir, [System.StringComparison]::OrdinalIgnoreCase) })) {
        $env:Path = "$env:Path;$normDir"
    }
    return (-not $exists)
}

function Broadcast-EnvChange {
    $sig = @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
    if (-not ('QaQhNativeEnvBroadcast' -as [type])) {
        Add-Type -MemberDefinition $sig -Name 'QaQhNativeEnvBroadcast' -Namespace 'Win32' | Out-Null
    }
    $result = [UIntPtr]::Zero
    [void][Win32.QaQhNativeEnvBroadcast]::SendMessageTimeout(
        [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 2, 2000, [ref]$result
    )
}

function Install-ViaWinget {
    param([string]$PackageId)
    $wg = Get-Command winget.exe -ErrorAction SilentlyContinue
    if (-not $wg) {
        throw "winget.exe not found; install $PackageId manually and re-run."
    }
    Write-Host "[setup-build-tools] Installing $PackageId via winget..."
    & $wg.Source install --exact --id $PackageId --source winget --accept-package-agreements --accept-source-agreements --silent
    if ($LASTEXITCODE -ne 0) {
        throw "winget install $PackageId failed (exit=$LASTEXITCODE)"
    }
}

function Install-MoldNightly {
    param([string]$CargoBinDir)
    $tmpDir = Join-Path $env:TEMP ("qaqh-mold-" + [Guid]::NewGuid().ToString('N'))
    $zipPath = Join-Path $tmpDir $MoldAssetName
    New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
    try {
        Write-Host "[setup-build-tools] Downloading $MoldZipUrl ..."
        $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
        if ($curl) {
            & $curl.Source -fSL --retry 3 --retry-delay 2 -o $zipPath $MoldZipUrl
            if ($LASTEXITCODE -ne 0) {
                throw "curl download failed for $MoldZipUrl (exit=$LASTEXITCODE)"
            }
        } else {
            Invoke-WebRequest -Uri $MoldZipUrl -OutFile $zipPath -UseBasicParsing
        }
        $actualHash = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLowerInvariant()
        if ($actualHash -ne $MoldZipSha256) {
            throw "SHA256 mismatch for ${MoldAssetName}: expected $MoldZipSha256, got $actualHash"
        }
        Write-Host "[setup-build-tools] SHA256 verified ($actualHash)"

        $extractDir = Join-Path $tmpDir 'out'
        Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
        New-Item -ItemType Directory -Force -Path $CargoBinDir | Out-Null

        foreach ($exe in @('mold-link.exe', 'mold-lib.exe')) {
            $src = Get-ChildItem -Path $extractDir -Recurse -File -Filter $exe | Select-Object -First 1
            if (-not $src) { throw "Release archive missing $exe" }
            Copy-Item -Force $src.FullName (Join-Path $CargoBinDir $exe)
        }
    } finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmpDir
    }
}

function Ensure-UserCargoMoldConfig {
    param([bool]$ReadOnly)
    $cargoDir = Join-Path $env:USERPROFILE '.cargo'
    $cfgPath = Join-Path $cargoDir 'config.toml'
    $desiredBlock = @"
# Default Windows dev linker: mold nightly (installed by `just setup-build-tools`).
# Warehouse `justfile` Windows release recipes explicitly override back to `link.exe`.
[target.x86_64-pc-windows-msvc]
linker = "mold-link.exe"
"@

    if (Test-Path $cfgPath) {
        $text = Get-Content -Raw -Encoding UTF8 $cfgPath
        if ($text -match '(?m)^\s*linker\s*=\s*"mold-link\.exe"') {
            Write-Host "[setup-build-tools] OK: cargo config -> $cfgPath (linker = mold-link.exe)"
            return $true
        }
        if ($text -match '\[target\.x86_64-pc-windows-msvc\]') {
            Write-Host "[setup-build-tools] INFO: $cfgPath already defines [target.x86_64-pc-windows-msvc]; leaving untouched."
            return $true
        }
        if ($ReadOnly) {
            Write-Host "[setup-build-tools] MISSING: mold linker entry in $cfgPath"
            return $false
        }
        Add-Content -Path $cfgPath -Value ("`n" + $desiredBlock) -Encoding UTF8
        Write-Host "[setup-build-tools] Appended mold-link.exe config to $cfgPath"
        return $true
    }

    if ($ReadOnly) {
        Write-Host "[setup-build-tools] MISSING: $cfgPath"
        return $false
    }
    New-Item -ItemType Directory -Force -Path $cargoDir | Out-Null
    Set-Content -Path $cfgPath -Value $desiredBlock -Encoding UTF8
    Write-Host "[setup-build-tools] Wrote $cfgPath (default Windows linker = mold-link.exe)"
    return $true
}

$vsPaths = Get-VsInstallPaths
$cmakeDirs = @(
    ($vsPaths | ForEach-Object { Join-Path $_ 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin' }),
    (Join-Path $env:ProgramFiles 'CMake\bin')
)
$ninjaDirs = @(
    ($vsPaths | ForEach-Object { Join-Path $_ 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja' }),
    (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links')
)
$nasmDirs = @(
    (Join-Path $env:ProgramFiles 'NASM'),
    (Join-Path ${env:ProgramFiles(x86)} 'NASM'),
    (Join-Path $env:LOCALAPPDATA 'bin\NASM'),
    (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links')
)
$sccacheDirs = @(
    (Join-Path $env:USERPROFILE '.cargo\bin'),
    (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links')
)

$specs = @(
    @{ Name = 'cmake'; Exe = 'cmake.exe'; WingetId = 'Kitware.CMake'; Dirs = $cmakeDirs; VerArgs = @('--version') },
    @{ Name = 'ninja'; Exe = 'ninja.exe'; WingetId = 'Ninja-build.Ninja'; Dirs = $ninjaDirs; VerArgs = @('--version') },
    @{ Name = 'nasm';  Exe = 'nasm.exe';  WingetId = 'NASM.NASM'; Dirs = $nasmDirs; VerArgs = @('-v') }
)
if ($WithSccache) {
    $specs += @{ Name = 'sccache'; Exe = 'sccache.exe'; WingetId = 'Mozilla.sccache'; Dirs = $sccacheDirs; VerArgs = @('--version') }
}

$pathChanged = $false
$missing = @()

foreach ($s in $specs) {
    $exePath = Find-ToolExe -ExeName $s.Exe -ExtraDirs $s.Dirs
    if (-not $exePath -and -not $CheckOnly) {
        Install-ViaWinget -PackageId $s.WingetId
        $machineP = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        $userP = [Environment]::GetEnvironmentVariable('Path', 'User')
        $env:Path = "$machineP;$userP"
        $exePath = Find-ToolExe -ExeName $s.Exe -ExtraDirs $s.Dirs
    }

    if (-not $exePath) {
        $missing += $s.Name
        Write-Host ("[setup-build-tools] MISSING: {0} (winget: {1})" -f $s.Name, $s.WingetId)
        continue
    }

    $onPath = Get-Command $s.Exe -ErrorAction SilentlyContinue
    if (-not $onPath) {
        $dir = Split-Path -Parent $exePath
        if ($CheckOnly) {
            Write-Host ("[setup-build-tools] FOUND OFF-PATH: {0} -> {1}" -f $s.Name, $exePath)
            $missing += "$($s.Name) (not on PATH)"
            continue
        }
        if (Add-UserPathDir -Dir $dir) {
            $pathChanged = $true
            Write-Host ("[setup-build-tools] Added to User PATH: {0}" -f $dir)
        }
    }

    $verOut = (& $exePath @($s.VerArgs) 2>&1 | Select-Object -First 1)
    if ($LASTEXITCODE -ne 0) {
        throw "$($s.Name) version check failed (exit=$LASTEXITCODE): $verOut"
    }
    Write-Host ("[setup-build-tools] OK: {0,-8} -> {1} ({2})" -f $s.Name, $exePath, $verOut)
}

if (-not $SkipMold) {
    $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    $moldPath = Find-ToolExe -ExeName 'mold-link.exe' -ExtraDirs @($cargoBin)
    $needInstall = $ForceMold -or (-not $moldPath)
    if (-not $needInstall -and $moldPath) {
        $curVer = (& $moldPath --version 2>&1 | Select-Object -First 1)
        if ($LASTEXITCODE -ne 0 -or ($curVer -notmatch $MoldCommitPrefix)) {
            if ($CheckOnly) {
                Write-Host "[setup-build-tools] INFO: mold-link.exe present ($curVer), pinned release is $MoldTag ($MoldCommitPrefix)."
            }
        }
    }

    if ($needInstall) {
        if ($CheckOnly) {
            Write-Host "[setup-build-tools] MISSING: mold-link.exe (release: $MoldTag)"
            $missing += 'mold-link.exe'
        } else {
            Install-MoldNightly -CargoBinDir $cargoBin
            $moldPath = Join-Path $cargoBin 'mold-link.exe'
        }
    }

    if ($moldPath -and (Test-Path $moldPath)) {
        if (-not (Get-Command 'mold-link.exe' -ErrorAction SilentlyContinue)) {
            if ($CheckOnly) {
                $missing += 'mold-link.exe (not on PATH)'
            } elseif (Add-UserPathDir -Dir (Split-Path -Parent $moldPath)) {
                $pathChanged = $true
                Write-Host "[setup-build-tools] Added to User PATH: $(Split-Path -Parent $moldPath)"
            }
        }
        $moldVer = (& $moldPath --version 2>&1 | Select-Object -First 1)
        if ($LASTEXITCODE -ne 0) {
            throw "mold-link.exe --version failed (exit=$LASTEXITCODE): $moldVer"
        }
        Write-Host ("[setup-build-tools] OK: {0,-8} -> {1} ({2})" -f 'mold', $moldPath, $moldVer)
    }

    if (-not (Ensure-UserCargoMoldConfig -ReadOnly:$CheckOnly)) {
        $missing += '~/.cargo/config.toml (mold linker)'
    }
}

if ($pathChanged) {
    Broadcast-EnvChange
    Write-Host '[setup-build-tools] Broadcasted WM_SETTINGCHANGE; new terminals will inherit updated User PATH.'
}

if ($missing.Count -gt 0) {
    [Console]::Error.WriteLine("[setup-build-tools] FAIL: missing tools: $($missing -join ', ')")
    exit 1
}
