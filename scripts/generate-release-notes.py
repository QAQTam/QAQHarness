#!/usr/bin/env python3
"""Generate structured GitHub Release notes from tag commit body + Conventional Commits.

Single source of truth for stable releases, canary prereleases, and future in-app
update checking (which reads GitHub Release `body` directly).
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

TRAILER_RE = re.compile(
    r"^(Co-Authored-By|Signed-off-by|Reviewed-by|Acked-by|Change-Id):",
    re.IGNORECASE,
)
CONV_RE = re.compile(r"^(?P<type>[a-z]+)(?:\([^)]+\))?(?P<bang>!)?:\s*(?P<subject>.+)$")

GROUPS: list[tuple[str, set[str]]] = [
    ("### ✨ 新功能", {"feat"}),
    ("### 🐛 修复", {"fix"}),
    ("### ⚡ 优化与重构", {"perf", "refactor"}),
    ("### 📝 文档", {"docs"}),
]


def git(*args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        return ""
    return result.stdout.strip()


def find_prev_tag(current_tag: str) -> str | None:
    is_prerelease = "-" in current_tag
    if is_prerelease:
        prev = git("describe", "--tags", "--abbrev=0", f"{current_tag}^")
        return prev or None

    merged = git("tag", "--merged", current_tag, "--sort=-v:refname", "v*")
    for tag in merged.splitlines():
        tag = tag.strip()
        if not tag or tag == current_tag:
            continue
        if "-" not in tag:
            return tag
    # Fallback to any prior tag if no prior stable tag exists.
    prev = git("describe", "--tags", "--abbrev=0", f"{current_tag}^")
    return prev or None


def clean_summary_body(raw_body: str) -> str:
    lines: list[str] = []
    for line in raw_body.splitlines():
        if TRAILER_RE.match(line.strip()):
            continue
        lines.append(line)
    # Trim leading/trailing blank lines.
    while lines and not lines[0].strip():
        lines.pop(0)
    while lines and not lines[-1].strip():
        lines.pop()
    return "\n".join(lines)


def collect_grouped_commits(prev_tag: str | None, current_tag: str) -> list[tuple[str, list[str]]]:
    rev_range = f"{prev_tag}..{current_tag}" if prev_tag else current_tag
    raw = git("log", "--no-merges", "--format=%h%x1f%s", rev_range)
    if not raw:
        return []

    buckets: dict[str, list[str]] = {title: [] for title, _ in GROUPS}
    breaking: list[str] = []
    other: list[str] = []

    for row in raw.splitlines():
        if "\x1f" not in row:
            continue
        short_sha, subject = row.split("\x1f", 1)
        subject = subject.strip()
        if subject.startswith("chore(release):"):
            continue
        match = CONV_RE.match(subject)
        entry = f"- {subject} (`{short_sha}`)"
        if match:
            ctype = match.group("type")
            if match.group("bang"):
                breaking.append(entry)
                continue
            placed = False
            for title, types in GROUPS:
                if ctype in types:
                    buckets[title].append(entry)
                    placed = True
                    break
            if not placed and ctype not in {"chore", "test", "ci", "style", "build"}:
                other.append(entry)
        else:
            other.append(entry)

    sections: list[tuple[str, list[str]]] = []
    if breaking:
        sections.append(("### ⚠️ 破坏性变更", breaking))
    for title, _ in GROUPS:
        if buckets[title]:
            sections.append((title, buckets[title]))
    if other:
        sections.append(("### 🔧 其他变更", other))
    return sections


def build_notes(tag: str, repo: str, prev_tag: str | None) -> str:
    parts: list[str] = []

    # 1. Highlight summary from the release commit / tag body.
    summary = clean_summary_body(git("log", "-1", "--format=%b", tag))
    if not summary:
        summary = clean_summary_body(git("tag", "-l", "--format=%(contents:body)", tag))
    if summary:
        parts.append(f"## 本版摘要\n\n{summary}")

    # 2. Grouped Conventional Commits since previous tag.
    sections = collect_grouped_commits(prev_tag, tag)
    if sections:
        parts.append("## 变更明细")
        for title, items in sections:
            parts.append(f"{title}\n" + "\n".join(items))

    # 3. Collapsible install/asset footer (keeps changelog first on screen).
    if tag == "v27-Canary":
        win_pat = "qaqharness-canary-windows-x64-setup.exe"
        linux_pat = "qaqharness-canary-linux-x86_64.tar.gz"
        macos_pat = "qaqharness-canary-macos-arm64.tar.gz"
    else:
        win_pat = "qaqh-gpui-*-setup.exe"
        linux_pat = "qaqharness-*-linux-x86_64.tar.gz"
        macos_pat = "qaqharness-*-macos-arm64.tar.gz"

    parts.append(
        "<details>\n"
        "<summary>📦 安装包与校验说明</summary>\n\n"
        f"QAQHarness {tag} 发布产物（Windows / Linux / macOS）：\n\n"
        f"- **Windows**：`{win_pat}` — NSIS 安装包，含 `qaqh` / `qaqh-sandbox-exec` / `qaqh-gpui` / `qaqh-tui` / `qaqh-pet` 五个原生二进制\n"
        f"- **Linux**：`{linux_pat}` — 含 `qaqh` / `qaqh-sandbox-exec` / `qaqh-gpui` / `qaqh-tui` 四个原生二进制与安装/卸载脚本\n"
        f"- **macOS** (arm64)：`{macos_pat}` — 含 `qaqh` / `qaqh-sandbox-exec` / `qaqh-gpui` / `qaqh-tui` 四个原生二进制与安装/卸载脚本\n"
        "- **签名公钥（如启用 CI 签名）**：`qaqh-codesign-public.cer` — 仅用于可选的签名来源核验，**安装包不会自动将其写入系统根证书库**\n"
        "- 每个产物附同名 `.sha256` 校验文件\n\n"
        "产物均来自根目录 `package/`，与本地 `just release` 完全同口径。\n"
        "</details>"
    )

    if prev_tag and repo:
        parts.append(f"**Full Changelog**: https://github.com/{repo}/compare/{prev_tag}...{tag}")

    return "\n\n".join(parts) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate GitHub Release notes.")
    parser.add_argument("--tag", required=True, help="Target release tag (e.g. v27.2.0)")
    parser.add_argument("--repo", default="", help="GitHub repository slug (owner/repo)")
    parser.add_argument("--prev-tag", default="", help="Optional explicit previous tag")
    parser.add_argument("--output", required=True, help="Output Markdown path")
    args = parser.parse_args()

    prev_tag = args.prev_tag.strip() or find_prev_tag(args.tag)
    notes = build_notes(args.tag, args.repo.strip(), prev_tag)
    Path(args.output).write_text(notes, encoding="utf-8")
    print(f"[release-notes] wrote {args.output} (prev={prev_tag or 'none'}, bytes={len(notes.encode('utf-8'))})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
