#!/usr/bin/env python3
"""Bump QAQHarness version across tui/pets/core/desktop/github and refresh all 5 lockfiles.

Supports stable (e.g. 27.3.0) and prerelease/canary (e.g. 27.3.0-canary.1) semver.
Accepts an optional leading 'v' (stripped automatically for Cargo.toml).
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Dependency order: github -> core -> desktop -> tui/pets.
MANIFESTS = [
    (ROOT / "github" / "Cargo.toml", "[workspace.package]"),
    (ROOT / "core" / "Cargo.toml", "[workspace.package]"),
    (ROOT / "desktop" / "Cargo.toml", "[workspace.package]"),
    (ROOT / "tui" / "Cargo.toml", "[package]"),
    (ROOT / "pets" / "Cargo.toml", "[package]"),
]
LOCK_DIRS = ["github", "core", "desktop", "tui", "pets"]
SEMVER_RE = re.compile(
    r"^(?P<major>0|[1-9]\d*)\.(?P<minor>0|[1-9]\d*)\.(?P<patch>0|[1-9]\d*)"
    r"(?:-(?P<pre>[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)
VERSION_LINE_RE = re.compile(r'^(version\s*=\s*")([^"]+)(".*)$')
PKG_HEADER_RE = re.compile(r'name = "(qaqh-[^"]+)"\r?\nversion = "([^"]+)"')
PKG_SOURCE_RE = re.compile(r'^source = "', re.MULTILINE)


def update_manifest(path: Path, section_header: str, new_version: str, dry_run: bool) -> tuple[str, str]:
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines(keepends=True)
    in_section = False
    old_version: str | None = None
    updated: list[str] = []

    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            in_section = stripped == section_header
        elif in_section and old_version is None:
            match = VERSION_LINE_RE.match(stripped)
            if match:
                old_version = match.group(2)
                newline = "\r\n" if line.endswith("\r\n") else "\n"
                line = f'{match.group(1)}{new_version}{match.group(3)}{newline}'
        updated.append(line)

    if old_version is None:
        raise RuntimeError(f"Could not find `version = \"...\"` under {section_header} in {path}")

    if not dry_run and old_version != new_version:
        path.write_text("".join(updated), encoding="utf-8")
    return old_version, new_version


def refresh_lockfiles() -> None:
    for rel in LOCK_DIRS:
        manifest = ROOT / rel / "Cargo.toml"
        result = subprocess.run(
            ["cargo", "metadata", "--manifest-path", str(manifest), "--format-version", "1", "--offline"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            check=False,
        )
        if result.returncode != 0:
            raise RuntimeError(f"cargo metadata failed for {rel}: {result.stderr.strip()}")


def verify_lockfiles(expected_version: str) -> None:
    mismatches: list[str] = []
    for rel in LOCK_DIRS:
        lock_path = ROOT / rel / "Cargo.lock"
        text = lock_path.read_text(encoding="utf-8")
        for block in text.split("[[package]]")[1:]:
            if PKG_SOURCE_RE.search(block):
                continue
            match = PKG_HEADER_RE.search(block)
            if match and match.group(2) != expected_version:
                mismatches.append(f"{rel}/Cargo.lock: {match.group(1)}={match.group(2)} != {expected_version}")
    if mismatches:
        raise RuntimeError("Lockfile version drift detected:\n  " + "\n  ".join(mismatches))


def main() -> int:
    parser = argparse.ArgumentParser(description="Bump version across tui/pets/core/desktop/github.")
    parser.add_argument("version", help="Target semver (e.g. 27.3.0 or 27.3.0-canary.1)")
    parser.add_argument("--dry-run", action="store_true", help="Show changes without writing files")
    parser.add_argument("--no-lock", action="store_true", help="Skip refreshing Cargo.lock files")
    args = parser.parse_args()

    version = args.version.strip()
    if version.startswith("v"):
        version = version[1:]
    if not SEMVER_RE.match(version):
        print(f"[bump] invalid semver: {args.version!r}", file=sys.stderr)
        return 2

    results: list[tuple[Path, str, str]] = []
    for path, section in MANIFESTS:
        old, new = update_manifest(path, section, version, args.dry_run)
        results.append((path.relative_to(ROOT), old, new))
        print(f"[bump] {path.relative_to(ROOT)}: {old} -> {new}{' (dry-run)' if args.dry_run else ''}")

    if args.dry_run or args.no_lock:
        return 0

    refresh_lockfiles()
    verify_lockfiles(version)
    print(f"[bump] refreshed and verified lockfiles: {', '.join(LOCK_DIRS)}")
    tag = f"v{version}"
    files = " ".join(f"{rel}/Cargo.toml {rel}/Cargo.lock" for rel in LOCK_DIRS)
    print(
        f"\nNext steps:\n"
        f"  git add {files}\n"
        f"  git commit -m \"chore(release): bump to {tag}\"\n"
        f"  git tag -a {tag} -m \"Release {tag}\"\n"
        f"  git push origin main {tag}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
