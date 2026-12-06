#!/usr/bin/env python3
"""QAQHarness 跨平台打包脚本：将 core + desktop + tui 产物统一装配到根目录 package/。

产物特性：
- 校验 core/Cargo.toml / desktop/Cargo.toml / tui/Cargo.toml 三方版本严格一致（Fail-Closed）；
- 只交付三个原生二进制，不装配任何 shell/cmd 过渡包装脚本：
  - `qaqh`            → 裸命令进原生 TUI，`--desktop` 拉桌面端，`serve|run|status|stop|acp|todo|mcp|marketplace` 走核心子命令
  - `qaqh-gpui`       → 独立桌面端（GUI 子系统）
  - `qaqh-tui`        → 独立终端客户端（RingingV3，独立 workspace 构建）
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


def read_package_version(manifest: Path) -> str:
    """读独立 workspace 的 `[package].version`（`tui/` 是自己一棵 workspace）。"""
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    version = data.get("package", {}).get("version")
    if not isinstance(version, str) or not version.strip():
        raise SystemExit(f"FAIL: missing [package].version in {manifest}")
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


def render_unix_installer() -> str:
    return """#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}"
BIN_DIR="${QAQH_BIN_DIR:-$HOME/.local/bin}"
APPS_DIR="$HOME/.local/share/applications"

mkdir -p "$PREFIX" "$BIN_DIR" "$APPS_DIR"
for file in qaqh qaqh-gpui qaqh-tui LICENSE-MIT LICENSE-APACHE THIRD-PARTY.md manifest.json; do
    if [ -f "$SRC_DIR/$file" ]; then
        cp -f "$SRC_DIR/$file" "$PREFIX/$file"
    fi
done
chmod +x "$PREFIX/qaqh" "$PREFIX/qaqh-gpui" "$PREFIX/qaqh-tui"
ln -sf "$PREFIX/qaqh" "$BIN_DIR/qaqh"
ln -sf "$PREFIX/qaqh-gpui" "$BIN_DIR/qaqh-gpui"
ln -sf "$PREFIX/qaqh-tui" "$BIN_DIR/qaqh-tui"

cat >"$APPS_DIR/io.github.QAQTam.QAQHarness.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=QAQHarness
Comment=Rust Native AI Agent Harness
Exec=$BIN_DIR/qaqh-gpui
Terminal=false
Categories=Development;IDE;
EOF

echo "Installed QAQHarness to $PREFIX"
echo "CLI linked at $BIN_DIR/qaqh (ensure $BIN_DIR is in your PATH)"
echo "Try: qaqh --version  |  qaqh          |  qaqh --desktop"
echo "Terminal-only client: qaqh-tui  |  qaqh-tui doctor"
"""


def render_unix_uninstaller() -> str:
    return """#!/usr/bin/env bash
set -euo pipefail
PREFIX="${QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}"
BIN_DIR="${QAQH_BIN_DIR:-$HOME/.local/bin}"
rm -f "$BIN_DIR/qaqh" "$BIN_DIR/qaqh-gpui" "$BIN_DIR/qaqh-tui" "$HOME/.local/share/applications/io.github.QAQTam.QAQHarness.desktop"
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

foreach ($file in @('qaqh.exe', 'qaqh-gpui.exe', 'qaqh-tui.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'THIRD-PARTY.md', 'manifest.json')) {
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
Write-Host "Try: qaqh --version  |  qaqh  |  qaqh --desktop"
Write-Host "Terminal-only client: qaqh-tui  |  qaqh-tui doctor"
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
    parser.add_argument("--tui-target-dir", default="")
    parser.add_argument("--out-dir", default="")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[1]
    core_version = read_workspace_version(repo_root / "core/Cargo.toml")
    desktop_version = read_workspace_version(repo_root / "desktop/Cargo.toml")
    tui_version = read_package_version(repo_root / "tui/Cargo.toml")
    if not (core_version == desktop_version == tui_version):
        raise SystemExit(
            "FAIL: version mismatch "
            f"core={core_version} desktop={desktop_version} tui={tui_version}"
        )

    os_name, arch, is_windows = host_platform()
    exe = ".exe" if is_windows else ""

    core_target = Path(args.core_target_dir) if args.core_target_dir else repo_root / "core/target"
    desktop_target = (
        Path(args.desktop_target_dir) if args.desktop_target_dir else repo_root / "desktop/target"
    )
    tui_target = Path(args.tui_target_dir) if args.tui_target_dir else repo_root / "tui/target"
    core_bin = core_target / args.profile / f"qaqh{exe}"
    desktop_bin = desktop_target / args.profile / f"qaqh-gpui{exe}"
    tui_bin = tui_target / args.profile / f"qaqh-tui{exe}"

    for label, path in [
        ("core qaqh", core_bin),
        ("desktop gpui", desktop_bin),
        ("tui qaqh-tui", tui_bin),
    ]:
        if not path.is_file():
            raise SystemExit(
                f"FAIL: missing {label} binary at {path}\n"
                f"Run `just build-core {args.profile}`, `just build-desktop {args.profile}` "
                f"and `just build-tui {args.profile}` first."
            )

    client_version = subprocess.check_output([str(desktop_bin), "--version"], text=True).strip()
    if "acceptance" in client_version:
        raise SystemExit("FAIL: desktop binary was built with --features acceptance")
    core_reported = subprocess.check_output([str(core_bin), "--version"], text=True).strip()
    if core_reported != f"qaqh {core_version}":
        raise SystemExit(
            f"FAIL: qaqh --version mismatch: {core_reported!r} != 'qaqh {core_version}'"
        )
    tui_reported = subprocess.check_output([str(tui_bin), "--version"], text=True).strip()
    if tui_reported != f"qaqh-tui {tui_version}":
        raise SystemExit(
            f"FAIL: qaqh-tui --version mismatch: {tui_reported!r} != 'qaqh-tui {tui_version}'"
        )

    out_root = Path(args.out_dir) if args.out_dir else repo_root / "package"
    out_root.mkdir(parents=True, exist_ok=True)
    suffix = "" if args.profile == "release" else f"-{args.profile}"
    bundle_name = f"qaqharness-{core_version}-{os_name}-{arch}{suffix}"
    bundle_dir = out_root / bundle_name
    if bundle_dir.exists():
        shutil.rmtree(bundle_dir)
    bundle_dir.mkdir(parents=True)

    shutil.copy2(core_bin, bundle_dir / core_bin.name)
    shutil.copy2(desktop_bin, bundle_dir / desktop_bin.name)
    shutil.copy2(tui_bin, bundle_dir / tui_bin.name)

    if is_windows:
        (bundle_dir / "install.ps1").write_text(render_windows_installer(), encoding="utf-8")
        (bundle_dir / "uninstall.ps1").write_text(render_windows_uninstaller(), encoding="utf-8")
    else:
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
        "tui_build": tui_reported,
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
