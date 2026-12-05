param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug"
)

$ErrorActionPreference = "Stop"

$Project = Split-Path -Parent $PSScriptRoot
$BackendDir = if ($env:QAQH_BACKEND_DIR) { $env:QAQH_BACKEND_DIR } else { Join-Path $Project "..\QAQHarness\core" }
$Backend = (Resolve-Path $BackendDir).Path
$NdkVersion = "30.0.16248370"
$Abis = @("arm64-v8a", "x86_64")

$ProfileArgs = if ($Profile -eq "release") { @("--release") } else { @() }

$Sdk = if ($env:ANDROID_HOME) {
    $env:ANDROID_HOME
} elseif ($env:ANDROID_SDK_ROOT) {
    $env:ANDROID_SDK_ROOT
} elseif (Test-Path (Join-Path $Project "local.properties")) {
    $line = Get-Content (Join-Path $Project "local.properties") | Where-Object { $_ -match '^sdk\.dir=' } | Select-Object -First 1
    if ($line) {
        ($line -replace '^sdk\.dir=', '').Replace('\:', ':').Replace('\\', '\')
    }
} elseif (Test-Path (Join-Path $env:LOCALAPPDATA "Android\Sdk")) {
    Join-Path $env:LOCALAPPDATA "Android\Sdk"
}

if (-not $Sdk -or -not (Test-Path (Join-Path $Sdk "ndk\$NdkVersion"))) {
    throw "Set ANDROID_HOME or local.properties sdk.dir to an SDK with NDK $NdkVersion installed."
}

$env:ANDROID_NDK_HOME = (Resolve-Path (Join-Path $Sdk "ndk\$NdkVersion")).Path
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = "2" }

$Output = Join-Path $Project "app\build\rust-core\$Profile"
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$Stage = Join-Path $Output ("stage." + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

Push-Location $Backend
try {
    $StageJniLibs = Join-Path $Stage "jniLibs"
    & cargo ndk -t arm64-v8a -t x86_64 --platform 21 --link-libcxx-shared `
        -o $StageJniLibs build --locked --lib -p qaqh-ffi @ProfileArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk failed with exit code $LASTEXITCODE" }

    $BindgenLibrary = Join-Path $StageJniLibs "arm64-v8a\libqaqh_ffi.so"
    if ($Profile -eq "release") {
        # The workspace release profile strips the symbol table used by bindgen.
        & cargo build --locked --lib -p qaqh-ffi --target-dir (Join-Path $Backend "target")
        if ($LASTEXITCODE -ne 0) { throw "host cargo build failed with exit code $LASTEXITCODE" }
        $BindgenLibrary = Join-Path $Backend "target\debug\qaqh_ffi.dll"
    }

    $StageBindings = Join-Path $Stage "bindings"
    & cargo run --locked -p qaqh-ffi --bin uniffi-bindgen -- generate `
        --library $BindgenLibrary `
        --language kotlin --config "crates/qaqh-ffi/uniffi-global.toml" `
        --out-dir $StageBindings --no-format
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed with exit code $LASTEXITCODE" }

    $BindingRel = "com\qaqh\harness\core\ffi\qaqh_ffi.kt"
    Copy-Item (Join-Path $StageBindings $BindingRel) (Join-Path $Project "app\src\main\java\$BindingRel") -Force

    foreach ($abi in $Abis) {
        $AbiOut = Join-Path $Output "jniLibs\$abi"
        New-Item -ItemType Directory -Force -Path $AbiOut | Out-Null
        Copy-Item (Join-Path $StageJniLibs "$abi\libqaqh_ffi.so") $AbiOut -Force
        Copy-Item (Join-Path $StageJniLibs "$abi\libc++_shared.so") $AbiOut -Force
    }

    Write-Host "Rust core ($Profile): $(Join-Path $Output 'jniLibs')"
} finally {
    Pop-Location
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $Stage
}
