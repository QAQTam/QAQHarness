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
- 写完当前归档后删掉同目录里其他 `qaqharness-*` 版本，避免持久化工作区把旧包再传上去。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tomllib
import zipfile
from pathlib import Path

APP_ID = "io.github.QAQTam.QAQHarness"


def extract_ico_png_icons(ico_path: Path, bundle_dir: Path) -> list[Path]:
    """从单源 `app.ico` 提取全部 PNG 帧，落盘到标准 freedesktop hicolor 目录。"""
    if not ico_path.is_file():
        raise SystemExit(f"FAIL: missing app icon at {ico_path}")
    data = ico_path.read_bytes()
    if len(data) < 6:
        raise SystemExit(f"FAIL: invalid ICO header in {ico_path}")
    reserved, ico_type, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or ico_type != 1 or count == 0:
        raise SystemExit(f"FAIL: unexpected ICO header in {ico_path}")
    if len(data) < 6 + count * 16:
        raise SystemExit(f"FAIL: truncated ICO directory in {ico_path}")

    written: list[Path] = []
    seen_sizes: set[int] = set()
    for idx in range(count):
        w, h, _colors, _res, _planes, _bpp, size, offset = struct.unpack_from(
            "<BBBBHHII", data, 6 + idx * 16
        )
        width = w or 256
        height = h or 256
        if width != height:
            raise SystemExit(f"FAIL: non-square icon frame {width}x{height} in {ico_path}")
        if offset + size > len(data):
            raise SystemExit(f"FAIL: truncated icon frame {idx} in {ico_path}")
        frame = data[offset : offset + size]
        if not frame.startswith(b"\x89PNG\r\n\x1a\n"):
            raise SystemExit(
                f"FAIL: ICO frame {idx} ({width}x{height}) in {ico_path} is not PNG-encoded"
            )
        if width in seen_sizes:
            raise SystemExit(f"FAIL: duplicate icon size {width}x{width} in {ico_path}")
        seen_sizes.add(width)

        dest = bundle_dir / "icons" / "hicolor" / f"{width}x{width}" / "apps" / f"{APP_ID}.png"
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(frame)
        written.append(dest)
    return written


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
    return f"""#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd "$(dirname "${{BASH_SOURCE[0]}}")" && pwd)"
PREFIX="${{QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}}"
BIN_DIR="${{QAQH_BIN_DIR:-$HOME/.local/bin}}"
DATA_DIR="${{XDG_DATA_HOME:-$HOME/.local/share}}"
APPS_DIR="$DATA_DIR/applications"
ICON_BASE="$DATA_DIR/icons/hicolor"

mkdir -p "$PREFIX" "$BIN_DIR" "$APPS_DIR" "$ICON_BASE"
for file in qaqh qaqh-sandbox-exec qaqh-gpui qaqh-tui LICENSE-MIT LICENSE-APACHE THIRD-PARTY.md manifest.json; do
    if [ -f "$SRC_DIR/$file" ]; then
        cp -f "$SRC_DIR/$file" "$PREFIX/$file"
    fi
done
chmod +x "$PREFIX/qaqh" "$PREFIX/qaqh-sandbox-exec" "$PREFIX/qaqh-gpui" "$PREFIX/qaqh-tui"
ln -sf "$PREFIX/qaqh" "$BIN_DIR/qaqh"
ln -sf "$PREFIX/qaqh-gpui" "$BIN_DIR/qaqh-gpui"
ln -sf "$PREFIX/qaqh-tui" "$BIN_DIR/qaqh-tui"

shopt -s nullglob
icon_files=("$SRC_DIR"/icons/hicolor/*/apps/{APP_ID}.png)
shopt -u nullglob
if [ "${{#icon_files[@]}}" -eq 0 ]; then
    echo "ERROR: missing bundled icons under $SRC_DIR/icons/hicolor" >&2
    exit 1
fi
for icon in "${{icon_files[@]}}"; do
    size_dir="$(basename "$(dirname "$(dirname "$icon")")")"
    mkdir -p "$ICON_BASE/$size_dir/apps"
    install -m 644 "$icon" "$ICON_BASE/$size_dir/apps/{APP_ID}.png"
done

cat >"$APPS_DIR/{APP_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=QAQHarness
Comment=Rust Native AI Agent Harness
Exec=$BIN_DIR/qaqh-gpui
Terminal=false
Categories=Development;IDE;
StartupWMClass={APP_ID}
Icon={APP_ID}
EOF
chmod 644 "$APPS_DIR/{APP_ID}.desktop"

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$ICON_BASE" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

echo "Installed QAQHarness to $PREFIX"
echo "CLI linked at $BIN_DIR/qaqh (ensure $BIN_DIR is in your PATH)"
echo "Try: qaqh --version  |  qaqh          |  qaqh --desktop"
echo "Terminal-only client: qaqh-tui  |  qaqh-tui doctor"
"""


def render_unix_uninstaller() -> str:
    return f"""#!/usr/bin/env bash
set -euo pipefail
PREFIX="${{QAQH_INSTALL_DIR:-$HOME/.local/lib/qaqharness}}"
BIN_DIR="${{QAQH_BIN_DIR:-$HOME/.local/bin}}"
DATA_DIR="${{XDG_DATA_HOME:-$HOME/.local/share}}"
APPS_DIR="$DATA_DIR/applications"
ICON_BASE="$DATA_DIR/icons/hicolor"
rm -f "$BIN_DIR/qaqh" "$BIN_DIR/qaqh-gpui" "$BIN_DIR/qaqh-tui" "$APPS_DIR/{APP_ID}.desktop"
rm -f "$ICON_BASE"/*/apps/{APP_ID}.png
rm -rf "$PREFIX"
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d "$ICON_BASE" ]; then
    gtk-update-icon-cache -f -t "$ICON_BASE" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$APPS_DIR" ]; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi
echo "Uninstalled QAQHarness from $PREFIX"
"""


def render_windows_installer() -> str:
    return """#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$SrcDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$InstallDir = if ($env:QAQH_INSTALL_DIR) { $env:QAQH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'QAQHarness' }
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

foreach ($file in @('qaqh.exe', 'qaqh-sandbox-exec.exe', 'qaqh-gpui.exe', 'qaqh-tui.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'THIRD-PARTY.md', 'manifest.json')) {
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


def remove_stale_bundles(out_root: Path, bundle_name: str) -> None:
    """Keep only this version's bundle, archive, checksum, and `latest`."""
    keep = {
        bundle_name,
        f"{bundle_name}.tar.gz",
        f"{bundle_name}.tar.gz.sha256",
        f"{bundle_name}.zip",
        f"{bundle_name}.zip.sha256",
        "latest",
    }
    for child in out_root.iterdir():
        if child.name in keep or not child.name.startswith("qaqharness-"):
            continue
        if child.is_symlink() or not child.is_dir():
            child.unlink()
        else:
            shutil.rmtree(child)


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
    sandbox_bin = core_target / args.profile / f"qaqh-sandbox-exec{exe}"
    desktop_bin = desktop_target / args.profile / f"qaqh-gpui{exe}"
    tui_bin = tui_target / args.profile / f"qaqh-tui{exe}"

    for label, path in [
        ("core qaqh", core_bin),
        ("sandbox helper qaqh-sandbox-exec", sandbox_bin),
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
    shutil.copy2(sandbox_bin, bundle_dir / sandbox_bin.name)
    shutil.copy2(desktop_bin, bundle_dir / desktop_bin.name)
    shutil.copy2(tui_bin, bundle_dir / tui_bin.name)

    if is_windows:
        (bundle_dir / "install.ps1").write_text(render_windows_installer(), encoding="utf-8")
        (bundle_dir / "uninstall.ps1").write_text(render_windows_uninstaller(), encoding="utf-8")
    else:
        extract_ico_png_icons(repo_root / "desktop/packaging/app.ico", bundle_dir)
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
    for path in sorted(bundle_dir.rglob("*")):
        if path.is_file():
            manifest["sha256"][path.relative_to(bundle_dir).as_posix()] = sha256_file(path)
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
    remove_stale_bundles(out_root, bundle_name)

    print(f"[package] version  : {core_version}")
    print(f"[package] bundle   : {bundle_dir}")
    print(f"[package] archive  : {archive}")
    print(f"[package] sha256   : {checksum}")


if __name__ == "__main__":
    main()
