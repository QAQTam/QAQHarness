#!/usr/bin/env python3
"""QAQHarness 跨平台打包脚本：将 core + desktop 产物统一装配到根目录 package/。

产物特性：
- 校验 core/Cargo.toml 与 desktop/Cargo.toml 版本严格一致（Fail-Closed）；
- 装配统一 CLI 入口 `qaqh`（Linux/macOS）与 `qaqh.cmd`（Windows）：
  - `qaqh`            → 启动 TUI（27.0.0-alpha.0 过渡期提示 TUI 正在合体，后续直连原生二进制）
  - `qaqh --desktop`  → 脱离终端启动同目录 `qaqh-gpui` 桌面端
  - `qaqh serve|run|status|stop|acp|todo|mcp|marketplace` → 透传至核心 `qaqh-daemon`
- 生成各平台用户级安装脚本（Linux `install.sh` / Windows `install.ps1`），安装后全局可用 `qaqh`；
- 输出至根目录 `package/`（含 `package/latest` 指向最新目录、归档包 `.tar.gz`/`.zip` 及 `.sha256`）。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tomllib
import zipfile
from pathlib import Path


def read_workspace_version(manifest: Path) -> str:
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    version = data.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str) or not version.strip():
        raise SystemExit(f"FAIL: missing [workspace.package].version in {manifest}")
    return version.strip()


def host_platform() -> tuple[str, str, bool]:
    system = platform.system().lower()
    machine = platform.machine().lower()
    arch_map = {
        "x86_64": "x86_64",
        "amd64": "x86_64",
        "aarch64": "arm64",
        "arm64": "arm64",
    }
    arch = arch_map.get(machine, machine)
    if system == "windows":
        return "windows", arch, True
    if system == "darwin":
        return "macos", arch, False
    return "linux", arch, False


def write_text_exec(path: Path, content: str, executable: bool = False) -> None:
    path.write_text(content, encoding="utf-8", newline="\n")
    if executable and os.name != "nt":
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def render_unix_launcher(version: str) -> str:
    return f"""#!/usr/bin/env bash
set -euo pipefail

SELF="$0"
while [ -L "$SELF" ]; do
    LINK="$(readlink "$SELF")"
    case "$LINK" in
        /*) SELF="$LINK" ;;
        *) SELF="$(dirname "$SELF")/$LINK" ;;
    esac
done
BIN_DIR="$(cd "$(dirname "$SELF")" && pwd)"
DAEMON="$BIN_DIR/qaqh-daemon"
DESKTOP="$BIN_DIR/qaqh-gpui"
TUI="$BIN_DIR/qaqh-tui"

case "${{1:-}}" in
    --desktop)
        shift
        [ -x "$DESKTOP" ] || {{ echo "qaqh: desktop binary missing at $DESKTOP" >&2; exit 1; }}
        nohup "$DESKTOP" "$@" >/dev/null 2>&1 </dev/null &
        ;;
    serve)
        shift
        exec "$DAEMON" run "$@"
        ;;
    run|status|stop|acp|todo|mcp|marketplace)
        exec "$DAEMON" "$@"
        ;;
    --version|-V)
        echo "qaqh {version}"
        ;;
    --help|-h)
        cat <<'EOF'
QAQHarness {version}

Usage:
  qaqh                  Start terminal UI (TUI)
  qaqh --desktop        Launch the native GPUI desktop app
  qaqh serve            Start headless core daemon
  qaqh status | stop    Inspect or gracefully stop the core daemon
  qaqh acp              Run Agent Client Protocol (stdio) adapter
  qaqh --version        Show unified version
EOF
        ;;
    "")
        if [ -x "$TUI" ]; then
            exec "$TUI"
        fi
        cat <<'EOF'
QAQHarness {version}: native TUI is being consolidated into qaqharness-core (v27.0.0-alpha.1).
Use `qaqh --desktop` to launch the desktop app, or `qaqh serve` to run the headless core.
EOF
        ;;
    *)
        echo "qaqh: unknown argument '$1' (try 'qaqh --help')" >&2
        exit 2
        ;;
esac
"""


def render_windows_launcher(version: str) -> str:
    return (
        "@echo off\r\n"
        "setlocal\r\n"
        'set "BIN_DIR=%~dp0"\r\n'
        'if /I "%~1"=="--desktop" (\r\n'
        "    shift\r\n"
        '    start "" /B "%BIN_DIR%qaqh-gpui.exe" %2 %3 %4 %5 %6 %7 %8 %9\r\n'
        "    exit /b 0\r\n"
        ")\r\n"
        'if /I "%~1"=="serve" (\r\n'
        "    shift\r\n"
        '    "%BIN_DIR%qaqh-daemon.exe" run %2 %3 %4 %5 %6 %7 %8 %9\r\n'
        "    exit /b %ERRORLEVEL%\r\n"
        ")\r\n"
        'if /I "%~1"=="run" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="status" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="stop" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="acp" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="todo" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="mcp" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        'if /I "%~1"=="marketplace" ("%BIN_DIR%qaqh-daemon.exe" %* & exit /b %ERRORLEVEL%)\r\n'
        f'if /I "%~1"=="--version" (echo qaqh {version} & exit /b 0)\r\n'
        f'if /I "%~1"=="-V" (echo qaqh {version} & exit /b 0)\r\n'
        'if /I "%~1"=="--help" goto :help\r\n'
        'if /I "%~1"=="-h" goto :help\r\n'
        'if "%~1"=="" (\r\n'
        '    if exist "%BIN_DIR%qaqh-tui.exe" (\r\n'
        '        "%BIN_DIR%qaqh-tui.exe"\r\n'
        "        exit /b %ERRORLEVEL%\r\n"
        "    )\r\n"
        f"    echo QAQHarness {version}: native TUI is being consolidated into qaqharness-core.\r\n"
        "    echo Use `qaqh --desktop` to launch the desktop app, or `qaqh serve` for headless core.\r\n"
        "    exit /b 0\r\n"
        ")\r\n"
        "echo qaqh: unknown argument '%~1' (try 'qaqh --help') 1>&2\r\n"
        "exit /b 2\r\n"
        ":help\r\n"
        f"echo QAQHarness {version}\r\n"
        "echo.\r\n"
        "echo Usage:\r\n"
        "echo   qaqh                  Start terminal UI (TUI)\r\n"
        "echo   qaqh --desktop        Launch the native GPUI desktop app\r\n"
        "echo   qaqh serve            Start headless core daemon\r\n"
        "echo   qaqh status ^| stop    Inspect or gracefully stop the core daemon\r\n"
        "echo   qaqh acp              Run Agent Client Protocol (stdio) adapter\r\n"
        "echo   qaqh --version        Show unified version\r\n"
        "exit /b 0\r\n"
    )


def render_unix_installer() -> str:
    return """#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}"
BIN_DIR="${QAQH_BIN_DIR:-$HOME/.local/bin}"
APPS_DIR="$HOME/.local/share/applications"

mkdir -p "$PREFIX" "$BIN_DIR" "$APPS_DIR"
for file in qaqh qaqh-daemon qaqh-gpui LICENSE-MIT LICENSE-APACHE THIRD-PARTY.md manifest.json; do
    if [ -f "$SRC_DIR/$file" ]; then
        cp -f "$SRC_DIR/$file" "$PREFIX/$file"
    fi
done
chmod +x "$PREFIX/qaqh" "$PREFIX/qaqh-daemon" "$PREFIX/qaqh-gpui"
ln -sf "$PREFIX/qaqh" "$BIN_DIR/qaqh"
ln -sf "$PREFIX/qaqh-gpui" "$BIN_DIR/qaqh-gpui"

cat >"$APPS_DIR/io.github.QAQTam.QAQHarness.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=QAQHarness
Comment=Rust Native AI Agent Harness
Exec=$BIN_DIR/qaqh --desktop
Terminal=false
Categories=Development;IDE;
EOF

echo "Installed QAQHarness to $PREFIX"
echo "CLI linked at $BIN_DIR/qaqh (ensure $BIN_DIR is in your PATH)"
echo "Try: qaqh --version  |  qaqh --desktop"
"""


def render_unix_uninstaller() -> str:
    return """#!/usr/bin/env bash
set -euo pipefail
PREFIX="${QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}"
BIN_DIR="${QAQH_BIN_DIR:-$HOME/.local/bin}"
rm -f "$BIN_DIR/qaqh" "$BIN_DIR/qaqh-gpui" "$HOME/.local/share/applications/io.github.QAQTam.QAQHarness.desktop"
rm -rf "$PREFIX"
echo "Uninstalled QAQHarness from $PREFIX"
"""


def render_windows_installer() -> str:
    return """#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$SrcDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$InstallDir = if ($env:QAQH_INSTALL_DIR) { $env:QAQH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'QAQHarness' }
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

foreach ($file in @('qaqh.cmd', 'qaqh-daemon.exe', 'qaqh-gpui.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'THIRD-PARTY.md', 'manifest.json')) {
    $src = Join-Path $SrcDir $file
    if (Test-Path $src) {
        Copy-Item -Force $src (Join-Path $InstallDir $file)
    }
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$parts = @()
if ($userPath) { $parts = $userPath -split ';' | Where-Object { $_ -ne '' } }
if ($parts -notcontains $InstallDir) {
    $newPath = ($parts + $InstallDir) -join ';'
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    Write-Host "Added $InstallDir to User PATH (open a new terminal to use 'qaqh')."
}
Write-Host "Installed QAQHarness to $InstallDir"
Write-Host "Try: qaqh --version  |  qaqh --desktop"
"""


def render_windows_uninstaller() -> str:
    return """#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$InstallDir = if ($env:QAQH_INSTALL_DIR) { $env:QAQH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'QAQHarness' }
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath) {
    $parts = $userPath -split ';' | Where-Object { $_ -ne '' -and $_ -ne $InstallDir }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}
if (Test-Path $InstallDir) {
    Remove-Item -Recurse -Force $InstallDir
}
Write-Host "Uninstalled QAQHarness from $InstallDir"
"""


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> None:
    parser = argparse.ArgumentParser(description="Package QAQHarness into root package/")
    parser.add_argument("--profile", choices=["debug", "release"], default="release")
    parser.add_argument("--core-target-dir", default="")
    parser.add_argument("--desktop-target-dir", default="")
    parser.add_argument("--out-dir", default="")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[1]
    core_version = read_workspace_version(repo_root / "core/Cargo.toml")
    desktop_version = read_workspace_version(repo_root / "desktop/Cargo.toml")
    if core_version != desktop_version:
        raise SystemExit(
            f"FAIL: version mismatch core={core_version} vs desktop={desktop_version}"
        )

    os_name, arch, is_windows = host_platform()
    exe = ".exe" if is_windows else ""

    core_target = Path(args.core_target_dir) if args.core_target_dir else repo_root / "core/target"
    desktop_target = (
        Path(args.desktop_target_dir) if args.desktop_target_dir else repo_root / "desktop/target"
    )
    daemon_bin = core_target / args.profile / f"qaqh-daemon{exe}"
    desktop_bin = desktop_target / args.profile / f"qaqh-gpui{exe}"

    for label, path in [("core daemon", daemon_bin), ("desktop gpui", desktop_bin)]:
        if not path.is_file():
            raise SystemExit(
                f"FAIL: missing {label} binary at {path}\n"
                f"Run `just build-core {args.profile}` and `just build-desktop {args.profile}` first."
            )

    client_version = subprocess.check_output([str(desktop_bin), "--version"], text=True).strip()
    if "acceptance" in client_version:
        raise SystemExit("FAIL: desktop binary was built with --features acceptance")

    out_root = Path(args.out_dir) if args.out_dir else repo_root / "package"
    out_root.mkdir(parents=True, exist_ok=True)
    suffix = "" if args.profile == "release" else f"-{args.profile}"
    bundle_name = f"qaqharness-{core_version}-{os_name}-{arch}{suffix}"
    bundle_dir = out_root / bundle_name
    if bundle_dir.exists():
        shutil.rmtree(bundle_dir)
    bundle_dir.mkdir(parents=True)

    shutil.copy2(daemon_bin, bundle_dir / daemon_bin.name)
    shutil.copy2(desktop_bin, bundle_dir / desktop_bin.name)

    if is_windows:
        (bundle_dir / "qaqh.cmd").write_bytes(render_windows_launcher(core_version).encode("utf-8"))
        (bundle_dir / "install.ps1").write_text(render_windows_installer(), encoding="utf-8")
        (bundle_dir / "uninstall.ps1").write_text(render_windows_uninstaller(), encoding="utf-8")
    else:
        write_text_exec(bundle_dir / "qaqh", render_unix_launcher(core_version), executable=True)
        write_text_exec(bundle_dir / "install.sh", render_unix_installer(), executable=True)
        write_text_exec(bundle_dir / "uninstall.sh", render_unix_uninstaller(), executable=True)

    for name in ["LICENSE-MIT", "LICENSE-APACHE"]:
        shutil.copy2(repo_root / name, bundle_dir / name)
    third_party = repo_root / "desktop/assets/queries/README.md"
    if third_party.is_file():
        shutil.copy2(third_party, bundle_dir / "THIRD-PARTY.md")

    git_rev = subprocess.check_output(
        ["git", "-C", str(repo_root), "rev-parse", "HEAD"], text=True
    ).strip()
    manifest = {
        "name": "QAQHarness",
        "version": core_version,
        "client_build": client_version,
        "profile": args.profile,
        "platform": f"{os_name}-{arch}",
        "git_rev": git_rev,
        "sha256": {},
    }
    for path in sorted(bundle_dir.iterdir()):
        if path.is_file():
            manifest["sha256"][path.name] = sha256_file(path)
    (bundle_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )

    latest = out_root / "latest"
    if latest.is_symlink() or latest.exists():
        if latest.is_symlink() or latest.is_file():
            latest.unlink()
        else:
            shutil.rmtree(latest)
    if not is_windows:
        latest.symlink_to(bundle_name)
    else:
        shutil.copytree(bundle_dir, latest)

    if is_windows:
        archive = out_root / f"{bundle_name}.zip"
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for item in sorted(bundle_dir.rglob("*")):
                if item.is_file():
                    zf.write(item, f"{bundle_name}/{item.relative_to(bundle_dir)}")
    else:
        archive = out_root / f"{bundle_name}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(bundle_dir, arcname=bundle_name)

    checksum = sha256_file(archive)
    archive.with_suffix(archive.suffix + ".sha256").write_text(
        f"{checksum}  {archive.name}\n", encoding="utf-8"
    )

    print(f"[package] version  : {core_version}")
    print(f"[package] bundle   : {bundle_dir}")
    print(f"[package] archive  : {archive}")
    print(f"[package] sha256   : {checksum}")


if __name__ == "__main__":
    main()
