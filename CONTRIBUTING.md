# Contributing to QAQHarness

Thank you for contributing to **QAQHarness**. All work follows the repository engineering rules in [AGENTS.md](AGENTS.md). This document summarizes the day-to-day workflow, commit format, local checks, ADR discipline, and release process.

---

## 1. Commit Convention (Conventional Commits)

All commits merged into `main` must use Conventional Commits so [`scripts/generate-release-notes.py`](scripts/generate-release-notes.py) can group them automatically:

```text
<type>(<scope>): <short imperative summary>

- Optional: key changes, rationale, or impact

Co-Authored-By: ...   # Required for AI agent commits; see AGENTS.md Rule 17
```

| Prefix | Release Notes Section | Example |
| --- | --- | --- |
| `<type>!` / `<type>(<scope>)!` | Breaking changes (`### ⚠️ 破坏性变更`) | `feat(protocol)!: remove legacy handshake field` |
| `feat` | Features (`### ✨ 新功能`) | `feat(tools): add explore 2.0 repomap` |
| `fix` | Fixes (`### 🐛 修复`) | `fix(engine): prefix bare node/pnpm versions` |
| `perf` / `refactor` | Optimizations & refactors (`### ⚡ 优化与重构`) | `refactor(tools): decouple output budgets` |
| `docs` | Documentation (`### 📝 文档`) | `docs(adr): add ADR-0085` |
| `chore` / `test` / `ci` / `style` / `build` | Omitted from release highlights (`chore(release):` supplies the top summary) | `chore(release): bump to v27.5.0` |

> **Safe Git discipline**: Do **not** use `git checkout`. Use `git worktree`, `git switch`, and `git restore` instead.

---

## 2. Local Verification & Resource Discipline

- **Toolchain**: Use the version pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-12-02` with `rustfmt`, `clippy`, `rust-src`, and `rustc-codegen-cranelift-preview`).
- **One `cargo` process per host**: Before running `cargo` directly, run the concurrency guard to confirm no other `cargo`/`rustc` build is active:
  - Linux / macOS: `bash scripts/cargo-guard.sh`
  - Windows: `pwsh scripts/cargo-guard.ps1`
  - `just` recipes invoke this guard automatically and fail closed when busy.
- **Targeted validation**: Prefer crate-scoped checks and tests while iterating (e.g. `cargo test --manifest-path core/Cargo.toml -p <crate> --lib`) rather than full-workspace or repeated `--release` builds.
- **Standard gates & commands**:
  - `just check` / `just check-core` / `just check-desktop` / `just check-tui` / `just check-pet`
  - `just test-core` / `just test-desktop` / `just test-tui` / `just test-pet`
  - `just hs01` — static anti-corruption gates (`gate-1`–`gate-6` via [`scripts/hard-standard-static.sh`](scripts/hard-standard-static.sh); `gate-7` was repealed per `AGENTS.md` Rule 21)
  - `just hs05` — desktop capability check, build, unit tests, and cross-process IPC handshake
  - `just verify-pet` — desktop pet dependency and protocol purity check
  - `bash scripts/sandbox-b12-guard.sh` — run whenever touching `qaqh-sandbox`
  - `python3 scripts/check-capabilities.py` (inside `desktop/`) — run whenever changing desktop capabilities
- **Code & UI guidelines**:
  - **Fail-closed, no compatibility layers**: Fix root causes rather than adding silent fallbacks, `.ok()` error swallowing, or `legacy_*` / `#[serde(alias)]` shims.
  - **Large files (>1,000 non-test lines)**: Keep net line count flat or shrinking; extract new logic into submodules.
  - **Comments**: Keep comments concise and purposeful — explain intent, invariants, safety boundaries, or non-obvious trade-offs only.
  - **Desktop UI**: Follow [desktop/docs/DESIGN-LAW.md](desktop/docs/DESIGN-LAW.md) (icon-first controls, five-tier type scale, density budget, and `Palette` semantic tokens only).
  - **Honest reporting**: Explicitly list any unverified paths (e.g. other OSes, real GUI interactions, or hardware-specific sandbox runs) in your PR or handoff notes.

---

## 3. Architecture Decisions (ADRs) & Protocol Revisions

- Record contract, sandbox/permission, tooling, and architectural decisions — including rejected alternatives — in [`docs/adr/`](docs/adr/README.md), and keep status fields accurate (`已采纳` / `实施中` / `已实施`).
- Whenever changing wire types or semantics under `core/crates/qaqh-protocol/`, increment [`core/crates/qaqh-protocol/protocol_rev.txt`](core/crates/qaqh-protocol/protocol_rev.txt) and rebuild all consumers (`core`, `desktop`, `tui`, `pets`). Handshakes are strictly fail-closed on version/fingerprint mismatch.

---

## 4. Releases, Canary Builds & Changelog (Single Source of Truth)

This repository does **not** maintain per-version changelog markdown files. GitHub Release notes are generated during CI by [`scripts/generate-release-notes.py`](scripts/generate-release-notes.py) from the release commit (or annotated tag) body and Git history since the previous tag.

### Stable Releases (`v27.x.y`)

1. Bump manifests and refresh all 4 lockfiles (`core`, `desktop`, `tui`, `pets`):
   ```bash
   just bump 27.x.y
   # or: python3 scripts/bump-version.py 27.x.y
   ```
   [`.github/workflows/release.yml`](.github/workflows/release.yml) verifies that `core/Cargo.toml`, `desktop/Cargo.toml`, and `tui/Cargo.toml` match each other and the pushed `v<version>` tag before building.
2. Commit with `chore(release): bump to v27.x.y` and put **3–6 concise user-facing bullets in the commit body** — this body becomes the top summary section in the GitHub Release (trailers such as `Co-Authored-By:` are stripped automatically; if the commit body is empty, the annotated tag body is used as fallback).
3. Create an annotated tag and push:
   ```bash
   git tag -a v27.x.y -m "Release v27.x.y"
   git push origin main v27.x.y
   ```

Stable tags compare against the previous reachable stable tag (without `-`) and are published with `prerelease: false` and `make_latest: true`.

### Canary / Prerelease Builds (`v27.x.y-canary.N`)

Any tag containing `-` is published automatically with `prerelease: true` and `make_latest: false` so it never displaces `latest`. Release notes diff against the immediately preceding tag (including a prior canary).

### In-App Update Consumption

- **Stable channel**: `GET /repos/QAQTam/QAQHarness/releases/latest`
- **Canary channel**: first `prerelease: true` `v*-canary.*` entry from `GET /repos/QAQTam/QAQHarness/releases`
- Consume `tag_name`, `body` (Markdown summary), platform installers/archives, and matching `.sha256` assets directly.
