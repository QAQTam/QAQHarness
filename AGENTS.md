# QAQHarness Agent Rules

## Engineering Baseline
- Optimize for architectural purity, memory/concurrency determinism, and machine-verifiable correctness. Freeze design before editing; no stopgap glue or throwaway shims.
- Zero compatibility layers: no adapters, `legacy_*` branches, empty re-exports, or `#[serde(alias)]`. Delete replaced code in the same commit/window.
- Fail-closed: fix root causes, not defensive patches. Never swallow errors (e.g., `.ok()` hiding protocol/state failures), fabricate fallbacks, or silently default. Validation, handshakes, and parsing fail closed.
- Compare prior art (e.g., Zed, WezTerm, iroh, Codex) before major design changes; share trade-offs with the user.
- Comments: minimal, scannable, prose-free. Explain intent, invariants, safety boundaries, or non-obvious trade-offs only; never comment self-evident code. (`gate-7` zero-comment check in `scripts/hard-standard-static.sh` is repealed; `// ALLOW-POLL:` remains enforced by `gate-6`.)

## RingingV3 Protocol
- Highest repo invariant (`docs/adr/0042-ringing-v3-rust-native-ipc-and-quic.md`); all layers defer to it. No V2-over-V3 / V3-to-V2 adapters.
- Native & view-ready: zero-copy `Bytes` images, raw PTY bytes, structured native components (not HTML iframes); authoritative snapshots (tail window + upward paging), typed `ToolCatalog`, and approval views. Frontends stay thin projections.
- Frame/memory budget: separate `Reliable` (terminal states, approvals, errors) from `Replaceable` (coalesced/throttled deltas); externalize large outputs by reference.
- Client complexity lives in `qaqh-client`: discovery, reconnect, QUIC migration, replay tail catch-up, and command idempotency.
- `qaqh-protocol` forbids `serde_json`: use `postcard`, strongly typed Rust `enum`/`struct`, and `Bytes` only.
- Full coverage: no sidecar endpoints outside RingingV3 (no `/control/v1`, `/marketplace/v1` islands).
- Unversioned domain DTOs (only wire envelopes carry `v3`); no `ClientV3*` rename walls or `#[serde(alias)]`. Validate ALPN + protocol fingerprint/version on handshake; reject mismatches.
- `ringing_v3_invariants`: atomic subscribe + replay tail (no livelock), 4-stream isolation (no head-of-line blocking), disconnect keeps processes alive + idempotent receipts, single authoritative unforgeable identity, multi-client primitives.
- Separate protocol changes from storage migrations; no disk `migrate-on-read`.
- V3 transport uses pure `async` facades; never touch sync `Mutex<AgentRegistry>` directly.
- Keep `qaqh-protocol/`, `v3_server/`, and `client/v3/` at zero references to `axum_server`, `RINGING_V2`, `v2_stream`, `serde_json`, `serde(alias`, `legacy_`, and `compat_`.
- Freeze protocol changes and verify via `tokio::io::duplex` before switching consumers.

## Architecture, Scope & ADRs
- Non-test production files >1,000 lines (e.g., `session_loop.rs`, `store.rs`, `owner.rs`) must not grow in net lines. Put new logic in submodules; allow ≤10 lines of thin wiring in the large file.
- Never hand-edit machine-generated goldens or snapshots; regenerate via exporter / `--rebaseline`.
- Record contracts, gates, trade-offs, additions/retirements, and rejected options in `docs/adr/`. Always verify and state each ADR's status explicitly; never report `Accepted (not implemented)` as `Done`.
- Frontend vs core boundary: rich tool surfaces and non-agent tools (e.g., GitHub hover cards, read-only previews, passive status extraction, local display enhancements) belong in frontends (`desktop/`, etc.) as standalone modules with least privilege, timeouts, size caps, and secret env scrubbing. Push to `core/` and RingingV3 only when the model can invoke, approve, or persist the action (e.g., GitHub/MCP actions).

## Branches, Testing & Delivery
- LTS is per-branch (`LTS-v3.x`, `LTS-v4.1`: immutable userspace, controlled kernel), not per-repo. `tag != LTS` (`docs/adr/0031-tag-not-lts-release-model.md`).
- Frozen-surface changes are classified by machine exporter (`check --against`) as `[contract-refreeze]`, `[guard-tightening]`, or `[doc-only-refresh]`.
- High-signal tests only; no boilerplate coverage tests. New gates, bug fixes, lock changes, and protocol invariants require red→green proof (fail before fix, pass after).
- Inspect CI step logs directly; never trust green badges masking `continue-on-error`. Prefer repo commands and targeted `cargo test -p <crate>`.
- Report honestly: never claim completion after tool errors or skipped/incomplete builds/tests. Explicitly list unverified paths (cross-platform branches, device/GUI checks).

## Host Resources, Git & Tooling
- Check free disk, RAM, and CPU before heavy work; warn early on constrained hosts (e.g., 8 GiB RAM). Avoid full-workspace tests per edit and frequent local `--release` builds.
- Use one active sibling worktree (`../qaqh-wt-*`), shared `CARGO_TARGET_DIR`, targeted `-p`, and CI for release builds.
- No fixed `-j1`/`-j2` limit (`QAQH_JOBS` optional). Run the cargo guard before every `cargo` command: `scripts/cargo-guard.ps1` (Windows) or `scripts/cargo-guard.sh` (Linux/macOS); fail-closed if another `cargo`/`rustc` process is running.
- Concurrent writers share this repo: run `git fetch` before editing shared files; keep `main ⊇ LTS` (record conflicts in ADRs, no silent rebase).
- Never use `git checkout`; use `git worktree`, `git switch`, and `git restore`.
- Share a todo/step list before editing. Prefer structured edit/patch tools; never pass `rg -rn` (`-r` means `--replace`); verify any `sed` edit with `rg`.
- Check current official docs/APIs before adding or upgrading key dependencies. `uutils` is available alongside `pwsh7`.
- New Session should use `uname` tool to check the truth system envirment.

## Commit Attribution
Include the matching `Co-Authored-By` trailer (QAQHarness itself is exempt and commits as the user):
- Claude Code: `Co-Authored-By: Claude <noreply@anthropic.com>`
- Codex: `Co-Authored-By: Codex <noreply@openai.com>`
- Gemini / Antigravity: `Co-Authored-By: Gemini Antigravity <176961590+gemini-code-assist[bot]@users.noreply.github.com>`
- Other agents: reuse the Claude Code or Codex trailer.

## Desktop (`desktop/` / `qaqh-gpui`)
- Consume only `core/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`. No V2/HTTP shims, hand-copied protocol views, or direct IPC bypassing `qaqh-client`.
- Follow `desktop/docs/DESIGN-LAW.md`:
  - **Icon-first**: persistent controls use `gpui_kit_assets::IconName` + tooltip; no new text chips (text only for form labels, tooltip body, secondary meta).
  - **Type scale**: max 5 tiers (page title, row title, meta, micro, data); raw IDs/ULIDs only in tooltips or meta lines, never titles.
  - **Density**: sidebar top section fixed 8 rows, session row ≤28px, ≥10 sessions visible without scrolling, ≤2 accents per screen.
  - **Tokens**: 4px spacing grid, kit's 3 `RADIUS` tokens only, `Palette` semantic slots only (no raw hex/rgb).
- Verify from repo root: `just check-desktop`, `just test-desktop`, `just hs05`. Verify capabilities from `desktop/`: `python3 scripts/check-capabilities.py`.

## Version Bumps (`jumpversion` / `just bump`)
- Always bump versions via `just bump <version>` (`python3 scripts/bump-version.py <version>`), never by hand-editing a subset of manifests.
- All 5 Cargo workspaces must stay in lockstep (dependency order: `github/`, `core/`, `desktop/`, `tui/`, `pets/` — directory name is `pets/`, not `pet/`).
- After refreshing all 5 `Cargo.lock` files, `scripts/bump-version.py` fails closed if any local `path` `qaqh-*` crate version drifts from the target semver. Adding a new top-level Cargo workspace requires updating `MANIFESTS` and `LOCK_DIRS` in `scripts/bump-version.py` and the `bump` comment in `justfile`.
