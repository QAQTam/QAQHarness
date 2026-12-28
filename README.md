# QAQHarness

A Rust-native AI agent harness monorepo built around **RingingV3** — a strongly typed, multiplexed `postcard` protocol shared across the headless daemon, native desktop app, terminal UI, desktop pet, and mobile clients.

The repository consists of **four Rust workspaces** (`core/`, `desktop/`, `tui/`, `pets/`) and **mobile projects** (`mobile/android/`, `mobile/harmony/`). Release versions follow Git tags (`v*`) and workspace manifests (`core/Cargo.toml`, `desktop/Cargo.toml`, `tui/Cargo.toml`); the single source of truth for the wire protocol revision is [`core/crates/qaqh-protocol/protocol_rev.txt`](core/crates/qaqh-protocol/protocol_rev.txt).

> [!NOTE]
> Release notes are generated automatically from Git history and release commit bodies by [`scripts/generate-release-notes.py`](scripts/generate-release-notes.py). See [GitHub Releases](https://github.com/QAQTam/QAQHarness/releases) for per-version changes (`latest` for stable, `v*-canary.*` for prerelease builds).

---

## Highlights

- **Single cross-client protocol (RingingV3)**: Strongly typed `postcard` frames over local IPC multiplexing with fail-closed version/fingerprint handshakes and zero V2/JSON compatibility layers.
- **Native clients with zero WebView**:
  - **Desktop (`qaqh-gpui`)**: Pure native GPU UI built on `gpui-kit` (`=1.1.0`), streaming markdown/code highlighting, built-in terminal (`alacritty_terminal`), Git blame/diff views, theme packs, and Hooks management.
  - **Terminal UI (`qaqh-tui`)**: Fullscreen `ratatui` client with timeline replay, subagent/team inspection, exec tail panel ([ADR-0087](docs/adr/0087-tui-three-zone-layout-and-exec-tail-panel.md)), mouse support, and local reduced-motion performance mode.
  - **Desktop Pet (`qaqh-pet`)**: Pure CPU soft-raster companion (`tiny-skia` + `cosmic-text`) with transparent click-through rendering on Wayland (`wlr-layer-shell`), X11, and Windows layered windows.
- **Fail-closed sandboxing**: OS-level containment with in-process behavioral proofs rather than silent fallback to unsandboxed execution.
- **Unified CLI**: `qaqh` launches the TUI by default, starts the desktop app, manages the headless daemon, runs non-interactive turns, invokes sandboxed tools directly, or exposes an ACP stdio adapter.

---

## Platform & Sandbox Status

| Target | Release Artifacts | Sandbox / Runtime Status | Notes |
| --- | --- | --- | --- |
| **Linux** (x86_64) | `.tar.gz` archive & Arch `.pkg.tar.zst` (`qaqh`, `qaqh-gpui`, `qaqh-tui`) | **Enforced** via `bwrap` + inner helper + Landlock + seccomp (blocks `AF_UNIX` when network is denied) with behavioral proof ([ADR-0086](docs/adr/0086-linux-sandbox-package-c-and-macos-fail-closed.md)) | Requires Wayland/X11 + Vulkan drivers for `qaqh-gpui`. `qaqh-pet` is built separately on Linux. |
| **Windows** (x86_64) | NSIS installer (`qaqh`, `qaqh-gpui`, `qaqh-tui`, `qaqh-pet`) | **Enforced** via MXC ProcessContainer (`mxc-sdk =1.3.0`) with behavioral proof ([ADR-0080](docs/adr/0080-windows-mxc-execution-layer-and-linux-freeze.md)) | Legacy `WindowsToken` / `WindowsRedirect` / ProjFS backends have been removed. |
| **macOS** (arm64) | `.tar.gz` archive (`qaqh`, `qaqh-gpui`, `qaqh-tui`) | **Fail-closed** ([ADR-0086](docs/adr/0086-linux-sandbox-package-c-and-macos-fail-closed.md)) | Release CI builds core/desktop/tui sequentially on one `macos-latest` runner. Never silently falls back to unsandboxed execution. |
| **Android** | Debug APK built in [Android CI](.github/workflows/android.yml) | UniFFI bridge via `core/crates/qaqh-ffi` (JDK 25, SDK 37, NDK `30.0.16248370`) | Targets `aarch64-linux-android` and `x86_64-linux-android`. |
| **HarmonyOS** | Not yet wired into active CI | `core/crates/qaqh-harmony-napi` currently excluded from `core/Cargo.toml` | Pending RingingV3 cutover. |

See [ADR-0080](docs/adr/0080-windows-mxc-execution-layer-and-linux-freeze.md) and [ADR-0086](docs/adr/0086-linux-sandbox-package-c-and-macos-fail-closed.md) for verified coverage and remaining unverified environments.

---

## Repository Layout

| Path | Description |
| --- | --- |
| `core/` | Core Rust workspace (17 active crates: `qaqh-protocol`, `qaqh-transport`, `qaqh-client`, `qaqh-core`, `qaqh-engine`, `qaqh-session`, `qaqh-llm`, `qaqh-tools`, `qaqh-tool-core`, `qaqh-sandbox`, `qaqh-subagent`, `qaqh-mcp`, `qaqh-skills`, `qaqh-auth`, `qaqh-config`, `qaqh-gitx`, `qaqh-ffi`; `qaqh-harmony-napi` excluded) |
| `desktop/` | Native GPUI desktop workspace (`qaqh-gpui` and `qaqh-gpui-{wire,kit,render,session,shell}`) |
| `tui/` | Standalone `ratatui` terminal client workspace (`qaqh-tui`) |
| `pets/` | Standalone cross-platform desktop pet workspace (`qaqh-pet`, `27.12.0`) |
| `mobile/` | Native mobile client projects (`mobile/android/`, `mobile/harmony/`) |
| `docs/` | Architecture Decision Records ([ADR index](docs/adr/README.md)), specs, and archived roadmaps |
| `scripts/` | Static anti-corruption gates (`hard-standard-static.sh`), cross-client bridge gate (`hard-standard-gpui-bridge.sh`), sandbox guard (`sandbox-b12-guard.sh`), packaging (`package.py`, `arch_package.py`, `nsis-package.ps1`), and version/release helpers |
| `justfile` | Unified cross-platform build, test, gate, and packaging task runner |
| `AGENTS.md` | Repository engineering constitution and architecture rules |
| `CONTRIBUTING.md` | Commit conventions, local verification, ADR workflow, and release process |

---

## Getting Started

### Option 1: Install from Releases

Download the latest archive or NSIS installer from [GitHub Releases](https://github.com/QAQTam/QAQHarness/releases).

- **Linux**: extract the archive and run `bash install.sh` (installs to `~/.local` by default, or pass an explicit prefix). Uninstall with `bash uninstall.sh` (preserves sessions, config, and drafts).
  - Tray quit confirmation dialogs require a native dialog helper (`kdialog` on KDE, `zenity` on GNOME, or `yad`).
- **Windows**: run the NSIS installer (bundles `qaqh`, `qaqh-gpui`, `qaqh-tui`, and `qaqh-pet`).

On first launch, clients automatically discover or start `qaqh serve`. Configure providers, models, API keys, or browser-based accounts (`chatgpt_plan` / `deepseek_account`) in **Settings**.

### Option 2: Build & Install from Source

#### Prerequisites

- Rust toolchain pinned by [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-12-02` with `rustfmt`, `clippy`, `rust-src`, and `rustc-codegen-cranelift-preview`)
- [`just`](https://github.com/casey/just) command runner, [`ripgrep`](https://github.com/BurntSushi/ripgrep) (`rg`), and Python 3
- **Linux desktop build dependencies** (Debian/Ubuntu names from [`.github/workflows/ci.yml`](.github/workflows/ci.yml)):
  ```bash
  sudo apt-get install -y \
    libasound2-dev libfontconfig1-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libwayland-dev libvulkan-dev pkg-config
  ```
- **Linux sandbox integration tests** additionally require `bubblewrap` (`bwrap`).

> [!IMPORTANT]
> Do **not** run multiple `cargo` processes concurrently on the same host. Every `just` recipe runs the concurrency guard first (`scripts/cargo-guard.sh` on Unix, `scripts/cargo-guard.ps1` on Windows) and fails closed if another build is active.

#### Common `just` Commands

```bash
just                  # List all available recipes

# Checks and tests
just check            # Zero-warning check across core, desktop, tui, and pets
just test-core        # Core workspace tests
just test-desktop     # Desktop unit tests
just test-tui         # TUI tests
just test-pet         # Desktop pet tests

# Quality & cross-client gates
just hs01             # Static anti-corruption gates (gate-1 through gate-6)
just hs05             # Desktop capability gate, check, tests, and IPC handshake
just verify-pet       # Desktop pet dependency/protocol purity check

# Run / probe desktop pet
just run-pet
just probe-pet

# Build, package, and install locally
just release          # Windows: NSIS installer; Linux/macOS: .tar.gz archive -> package/
just arch-release     # Arch Linux native .pkg.tar.zst package -> package/
just package-debug    # Low-memory debug packaging verification
just install-local    # Build and install into the local user directory

# Release maintenance
just bump 27.x.y      # Sync core/desktop/tui versions and refresh all 4 Cargo.lock files
```

---

## CLI Usage

Implemented in [`core/crates/qaqh-core/src/cli/mod.rs`](core/crates/qaqh-core/src/cli/mod.rs):

| Command | Description |
| --- | --- |
| `qaqh [resume\|doctor]` | Launch the terminal UI (`qaqh-tui`) — default when called with no arguments |
| `qaqh --desktop` | Launch the native GPUI desktop app (`qaqh-gpui`) detached from the terminal |
| `qaqh serve [--acp]` | Run the headless RingingV3 daemon (`--acp` also configures Zed integration) |
| `qaqh run <prompt\|->` | Run a non-interactive subagent turn (see `qaqh run --help`) |
| `qaqh tool list\|schema\|call` | Invoke sandboxed workspace tools directly without calling an LLM |
| `qaqh acp` | Run the Agent Client Protocol stdio adapter |
| `qaqh status` / `qaqh stop` | Inspect or gracefully stop the running daemon |
| `qaqh todo` / `qaqh mcp` / `qaqh marketplace` | Task, MCP server, and marketplace subcommands |
| `qaqh --version` / `qaqh --help` | Print unified version or help |

---

## Client Diagnostics & Local Config

- **Desktop (`qaqh-gpui`)**:
  - `qaqh-gpui --version` / `--probe` / `--diagnostics > diagnostics.txt` (diagnostics omit prompts, keys, and config values).
  - Headless acceptance test (run inside `desktop/`, uses a temp daemon and loopback model):
    ```bash
    python3 scripts/check-capabilities.py
    cargo build --release --locked --features acceptance -j1
    python3 scripts/acceptance.py --client target/release/qaqh-gpui --daemon ../core/target/release/qaqh
    ```
    Packaging rejects binaries built with `acceptance`.
- **TUI (`qaqh-tui`)**:
  - Environment variables: `QAQH_DATA_DIR` (default `~/.qaqh`), `QAQH_CHANNEL`, `QAQH_THEME` (`night` / `day` / `terminal` / `auto`), `QAQH_TUI_LOG=<path>` (enables append-only client diagnostic logging), `QAQH_TUI_ANIM=0`, and `NO_COLOR`.
  - Independent local rendering config: `${QAQH_DATA_DIR:-~/.qaqh}/tui/config.toml` (supports `performance_mode = true` for reduced motion; never sent to the daemon).
  - Use `--no-spawn` to connect only to an already-running daemon.

---

## Documentation & Governance

- [CONTRIBUTING.md](CONTRIBUTING.md) — Conventional Commits, local verification, ADR workflow, and release/canary process
- [AGENTS.md](AGENTS.md) — Engineering constitution, protocol discipline, and code size/safety rules
- [docs/adr/README.md](docs/adr/README.md) — Architecture Decision Records index
- [desktop/docs/DESIGN-LAW.md](desktop/docs/DESIGN-LAW.md) & [desktop/docs/capabilities.json](desktop/docs/capabilities.json) — Desktop UI rules and capability manifest
- [`.github/workflows/ci.yml`](.github/workflows/ci.yml) — CI enforcement across `HS-01`–`HS-06`, sandbox B12 guard, and Linux/Windows baselines

---

## License

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

Third-party and asset licenses:

- **Desktop syntax queries** (`desktop/assets/queries/`): Apache-2.0 from `nvim-treesitter` (see [`desktop/assets/queries/README.md`](desktop/assets/queries/README.md)).
- **Desktop embedded fonts** (`desktop/assets/fonts/`): SIL Open Font License 1.1 for Google Sans and Google Sans Code (see [`desktop/assets/fonts/README.md`](desktop/assets/fonts/README.md)).
- **Desktop colored icons** (`desktop/assets/icons/`): MIT from Material Icon Theme (see [`desktop/assets/icons/README.md`](desktop/assets/icons/README.md)).
- **Desktop pet default sprites** (`pets/packs/default/sprites/`): CC-BY-4.0 (see [`pets/ASSETS.md`](pets/ASSETS.md) and [`pets/LICENSE-CC-BY-4.0`](pets/LICENSE-CC-BY-4.0)).
