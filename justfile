# QAQHarness Monorepo 统一构建、验证与打包入口（Linux/macOS bash + Windows pwsh7）
# - 已解除固定 -j2 限制：QAQH_JOBS 仅作可选覆盖；未设置时不传 -j，交由 Cargo 按宿主机核数调度；
# - 每次跑 cargo 前通过 scripts/cargo-guard.{sh,ps1} 确认本机无其他 cargo/rustc 在跑（Fail-Closed 防并发）。
set windows-shell := ["pwsh.exe", "-NoLogo", "-Command"]

test_jobs_raw := env_var_or_default("QAQH_JOBS", "")
test_jobs_flag := if test_jobs_raw == "" { "" } else { "-j" + test_jobs_raw }
guard_sh := justfile_directory() + "/scripts/cargo-guard.sh"
guard_ps1 := justfile_directory() + "/scripts/cargo-guard.ps1"
core_target := env_var_or_default("CARGO_TARGET_DIR", justfile_directory() + "/core/target")
desktop_target := env_var_or_default("QAQH_GPUI_TARGET_DIR", justfile_directory() + "/desktop/target")
tui_target := env_var_or_default("QAQH_TUI_TARGET_DIR", justfile_directory() + "/tui/target")
pet_target := env_var_or_default("QAQH_PET_TARGET_DIR", justfile_directory() + "/pets/target")
github_target := env_var_or_default("QAQH_GITHUB_TARGET_DIR", justfile_directory() + "/github/target")
# 本机自签证书（ADR-0082）；CI 通过设为空串显式关闭签名，runner 上没有这张证书。
sign_thumb := env_var_or_default("QAQH_SIGN_THUMBPRINT", "5A0FD60EE4EF04C7344B4CD133A005E0535B4762")

# 列出全部可用命令
default:
    @just --list

# ── 快速检查与硬标准门禁 ──────────────────────────────

# 核心 workspace 零告警检查（切入 core/ 以加载 core/.cargo/config.toml；原生 build.warnings=deny 不打穿缓存）
[unix]
[working-directory: 'core']
check-core:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{core_target}}" CARGO_BUILD_WARNINGS=deny cargo check --locked {{test_jobs_flag}} --workspace --lib --bins

[windows]
[working-directory: 'core']
check-core:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{core_target}}"; $env:CARGO_BUILD_WARNINGS = "deny"; cargo check --locked {{test_jobs_flag}} --workspace --lib --bins

# 桌面端 workspace 零告警检查（切入 desktop/ 以加载 desktop/.cargo/config.toml）
[unix]
[working-directory: 'desktop']
check-desktop:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{desktop_target}}" CARGO_BUILD_WARNINGS=deny cargo check --locked {{test_jobs_flag}} --workspace --lib --bins

[windows]
[working-directory: 'desktop']
check-desktop:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{desktop_target}}"; $env:CARGO_BUILD_WARNINGS = "deny"; cargo check --locked {{test_jobs_flag}} --workspace --lib --bins

# 双端全量零告警检查
check: check-core check-desktop check-tui check-pet

# TUI（独立 workspace）零告警检查。
#
# `tui/` 是本仓第三个独立 workspace（与 `core/`、`desktop/` 并列）：它有自己的
# `Cargo.lock`，因此这里用 `--manifest-path` 而不是切目录 + `--workspace`
# （后者会把根 workspace 的成员语义套上去）。
[unix]
check-tui:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{tui_target}}" cargo check --manifest-path tui/Cargo.toml --locked {{test_jobs_flag}}

[windows]
check-tui:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{tui_target}}"; cargo check --manifest-path tui/Cargo.toml --locked {{test_jobs_flag}}

# TUI 单测（鼠标/命中图/路由/渲染 + V3 适配/协议闸）
[unix]
test-tui:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{tui_target}}" cargo test --manifest-path tui/Cargo.toml --locked {{test_jobs_flag}}

[windows]
test-tui:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{tui_target}}"; cargo test --manifest-path tui/Cargo.toml --locked {{test_jobs_flag}}

# 桌宠红线静态门禁：V2 幽灵清零 / ringing.rs 严禁 JSON 值解析 / 禁重型 GUI-GPU 栈。
[unix]
verify-pet:
    #!/usr/bin/env bash
    set -euo pipefail
    ! rg -n 'RingingV2|on_v2_event|QueryRequest|qaq-winui-reactor|qaqh-electron' pets/
    ! rg -n 'serde_json' pets/src/ringing.rs
    ! rg -n 'wgpu|vulkan|gtk|qt|winit|cpui|gpui' pets/Cargo.toml
    echo "verify-pet: OK"

# 桌宠（独立 workspace）零告警检查 + 无头单测。
[unix]
check-pet:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{pet_target}}" CARGO_BUILD_WARNINGS=deny cargo check --manifest-path pets/Cargo.toml --all-targets --locked {{test_jobs_flag}}

[windows]
check-pet:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{pet_target}}"; $env:CARGO_BUILD_WARNINGS = "deny"; cargo check --manifest-path pets/Cargo.toml --all-targets --locked {{test_jobs_flag}}

# 桌宠无头单测（状态机 / 命中区 / 拖动 / 渲染透明角 / 后端选择）
[unix]
test-pet:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{pet_target}}" cargo test --manifest-path pets/Cargo.toml --locked {{test_jobs_flag}}

[windows]
test-pet:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{pet_target}}"; cargo test --manifest-path pets/Cargo.toml --locked {{test_jobs_flag}}

# GitHub 共享库工作区零告警检查（ADR-0095）
[unix]
check-github:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{github_target}}" CARGO_BUILD_WARNINGS=deny cargo check --manifest-path github/Cargo.toml --workspace --all-targets --locked {{test_jobs_flag}}

[windows]
check-github:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{github_target}}"; $env:CARGO_BUILD_WARNINGS = "deny"; cargo check --manifest-path github/Cargo.toml --workspace --all-targets --locked {{test_jobs_flag}}

# GitHub 共享库工作区单测（ADR-0095）
[unix]
test-github:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{github_target}}" cargo test --manifest-path github/Cargo.toml --workspace --locked {{test_jobs_flag}}

[windows]
test-github:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{github_target}}"; cargo test --manifest-path github/Cargo.toml --workspace --locked {{test_jobs_flag}}

# 桌宠无头渲染冒烟（CI 用：出图 + 打印命中矩形数量，不开窗）
[unix]
probe-pet:
    CARGO_TARGET_DIR="{{pet_target}}" cargo run --manifest-path pets/Cargo.toml --quiet -- --probe /tmp/qaqh-pet-probe.png

# 直接跑桌宠（需要 wlr-layer-shell 的 Wayland 或 X11 会话）
[unix]
run-pet:
    CARGO_TARGET_DIR="{{pet_target}}" cargo run --manifest-path pets/Cargo.toml

[windows]
run-pet:
    $env:CARGO_TARGET_DIR = "{{pet_target}}"; cargo run --manifest-path pets/Cargo.toml

# TUI + 真 daemon 的 V3 端到端联调（先编 core 拿到 `qaqh`，再喂给测试）。
#
# 单独一个目标而不是塞进 `test-tui`：端到端要起子进程、占一个本地 socket，
# 在受限宿主机/CI 上应与纯单测分开跑（经 cargo-guard 互斥，避免与构建抢内存）。
[unix]
test-tui-e2e: (build-core "debug")
    bash "{{guard_sh}}" && QAQH_E2E_CORE_BIN="{{core_target}}/debug/qaqh" CARGO_TARGET_DIR="{{tui_target}}" cargo test --manifest-path tui/Cargo.toml {{test_jobs_flag}} -- e2e

# HS-01 核心反腐静态铁闸
[unix]
hs01 base="main":
    CARGO_TARGET_DIR="{{core_target}}" bash scripts/hard-standard-static.sh --base {{base}}

# HS-05 双端联动门禁（能力闸 + 桌面编译 + 单测 + 跨进程握手）
[unix]
hs05:
    CARGO_TARGET_DIR="{{core_target}}" QAQH_GPUI_TARGET_DIR="{{desktop_target}}" QAQH_BRIDGE_JOBS="{{test_jobs_raw}}" bash scripts/hard-standard-gpui-bridge.sh

# 桌面端单测（wire / kit / render / session / shell）
[unix]
[working-directory: 'desktop']
test-desktop:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{desktop_target}}" cargo test --locked {{test_jobs_flag}} -p qaqh-gpui-wire -p qaqh-gpui-kit -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-shell

[windows]
[working-directory: 'desktop']
test-desktop:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{desktop_target}}"; cargo test --locked {{test_jobs_flag}} -p qaqh-gpui-wire -p qaqh-gpui-kit -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-shell

# 核心单测（qaqh-core）
[unix]
[working-directory: 'core']
test-core:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{core_target}}" cargo test --locked {{test_jobs_flag}} -p qaqh-core

[windows]
[working-directory: 'core']
test-core:
    pwsh -NoProfile -ExecutionPolicy Bypass -File "{{guard_ps1}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{core_target}}"; cargo test --locked {{test_jobs_flag}} -p qaqh-core

# 进程级隔离并行单测（依赖本机 cargo-nextest，天然隔离全局 static 竞态）
[unix]
[working-directory: 'desktop']
nextest-desktop:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{desktop_target}}" cargo nextest run --locked {{test_jobs_flag}} -p qaqh-gpui-wire -p qaqh-gpui-kit -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-shell -p qaqh-gpui

[unix]
[working-directory: 'core']
nextest-core *args:
    bash "{{guard_sh}}" && CARGO_TARGET_DIR="{{core_target}}" cargo nextest run --locked {{test_jobs_flag}} {{args}}

# ── 构建（前后端独立二进制，默认满核不限速）──────────
#
# 发布编译不传 `--locked`（ADR-0093）。协议 crate 版本随发版上跳时，
# cargo 按 manifest 就地对齐各 workspace 的 Cargo.lock，不把发版卡在手改 lock 上。
# `check` / `test` / CI 仍使用 `--locked`。

# 1. 编译核心（默认 release；可传 debug；设 QAQH_TARGET_CPU=ivybridge/native 开启本机指令集）
[unix]
[working-directory: 'core']
build-core profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    export CARGO_TARGET_DIR="{{core_target}}"
    if [ -n "${QAQH_TARGET_CPU:-}" ]; then
        export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=${QAQH_TARGET_CPU}"
    fi
    if [ "{{profile}}" = "release" ]; then
        CARGO_PROFILE_RELEASE_OPT_LEVEL=3 CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
            cargo build --release -p qaqh-core --bin qaqh -p qaqh-sandbox --bin qaqh-sandbox-exec
    else
        cargo build -p qaqh-core --bin qaqh -p qaqh-sandbox --bin qaqh-sandbox-exec
    fi

# 1b. 本机专属指令集编译（自动对齐当前 CPU：如 Ivy Bridge 启 SSE4.2/AES-NI/ERMS 且零 AVX2 SIGILL 风险）
[unix]
build-core-native:
    QAQH_TARGET_CPU=native just build-core release

[unix]
build-desktop-native:
    QAQH_TARGET_CPU=native just build-desktop release

# 1c. Core 两阶段 LLVM 23 PGO 极速构建（复用本机校准基准集采 profile → llvm-profdata 合并 → 正式重编）
[unix]
[working-directory: 'core']
pgo-core jobs="2":
    #!/usr/bin/env bash
    set -euo pipefail
    command -v llvm-profdata >/dev/null || { echo "缺少 llvm-profdata"; exit 1; }
    PGO_DIR="$(mktemp -d /tmp/qaqh-pgo.XXXXXX)"
    trap 'rm -rf "$PGO_DIR"' EXIT
    export CARGO_TARGET_DIR="{{core_target}}"
    CPU_FLAG=""
    if [ -n "${QAQH_TARGET_CPU:-}" ]; then CPU_FLAG="-C target-cpu=${QAQH_TARGET_CPU}"; fi
    echo "[PGO 1/3] 带插桩编译并运行核心校准测试集采集热点分支画像..."
    RUSTFLAGS="-C profile-generate=$PGO_DIR $CPU_FLAG" \
        cargo run --release --locked -j{{jobs}} -p qaqh-protocol --example perf_protocol >/dev/null
    RUSTFLAGS="-C profile-generate=$PGO_DIR $CPU_FLAG" \
        cargo run --release --locked -j{{jobs}} -p qaqh-transport --example perf_framing >/dev/null
    RUSTFLAGS="-C profile-generate=$PGO_DIR $CPU_FLAG" \
        cargo run --release --locked -j{{jobs}} -p qaqh-llm --example perf_sse >/dev/null
    RUSTFLAGS="-C profile-generate=$PGO_DIR $CPU_FLAG" \
        cargo run --release --locked -j{{jobs}} -p qaqh-session --example perf_session >/dev/null
    echo "[PGO 2/3] 合并 LLVM Profile..."
    llvm-profdata merge -o "$PGO_DIR/merged.profdata" "$PGO_DIR"
    echo "[PGO 3/3] 消费画像重编 qaqh-core(qaqh) Release（冷热页拆分 + 分支优化）..."
    RUSTFLAGS="-C profile-use=$PGO_DIR/merged.profdata -C llvm-args=-pgo-warn-missing-function $CPU_FLAG" \
        cargo build --release --locked -j{{jobs}} -p qaqh-core
    echo "[PGO] 完成：$CARGO_TARGET_DIR/release/qaqh"

[windows]
[working-directory: 'core']
build-core profile="release":
    $env:CARGO_TARGET_DIR = "{{core_target}}"; if ("{{profile}}" -eq "release") { $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "link.exe"; cargo build --release -p qaqh-core --bin qaqh -p qaqh-sandbox --bin qaqh-sandbox-exec } else { cargo build -p qaqh-core --bin qaqh -p qaqh-sandbox --bin qaqh-sandbox-exec }

# 2. 编译桌面端（默认 release；可传 debug；设 QAQH_TARGET_CPU=ivybridge/native 开启本机指令集）
[unix]
[working-directory: 'desktop']
build-desktop profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    python3 scripts/check-capabilities.py
    export CARGO_TARGET_DIR="{{desktop_target}}"
    if [ -n "${QAQH_TARGET_CPU:-}" ]; then
        export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=${QAQH_TARGET_CPU}"
    fi
    if [ "{{profile}}" = "release" ]; then
        cargo build --release -p qaqh-gpui
    else
        cargo build -p qaqh-gpui
    fi

[windows]
[working-directory: 'desktop']
build-desktop profile="release":
    python3 scripts/check-capabilities.py; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:CARGO_TARGET_DIR = "{{desktop_target}}"; if ("{{profile}}" -eq "release") { $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "link.exe"; cargo build --release -p qaqh-gpui } else { cargo build -p qaqh-gpui }

# 2b. 编译 TUI 独立二进制（默认 release；可传 debug）
#
# 独立 workspace ⇒ 必须给 `--manifest-path`：`cargo build -p qaqh-tui` 在根目录
# 会找错 workspace（根目录本身不是 workspace）。
[unix]
build-tui profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    export CARGO_TARGET_DIR="{{tui_target}}"
    if [ -n "${QAQH_TARGET_CPU:-}" ]; then
        export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=${QAQH_TARGET_CPU}"
    fi
    if [ "{{profile}}" = "release" ]; then
        cargo build --release --manifest-path tui/Cargo.toml --bin qaqh-tui
    else
        cargo build --manifest-path tui/Cargo.toml --bin qaqh-tui
    fi

[windows]
build-tui profile="release":
    $env:CARGO_TARGET_DIR = "{{tui_target}}"; if ("{{profile}}" -eq "release") { $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "link.exe"; cargo build --release --manifest-path tui/Cargo.toml --bin qaqh-tui } else { cargo build --manifest-path tui/Cargo.toml --bin qaqh-tui }

# 2c. 编译跨平台原生桌宠独立二进制（默认 release；可传 debug）
[unix]
build-pet profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    export CARGO_TARGET_DIR="{{pet_target}}"
    if [ "{{profile}}" = "release" ]; then
        cargo build --release --manifest-path pets/Cargo.toml --bin qaqh-pet
    else
        cargo build --manifest-path pets/Cargo.toml --bin qaqh-pet
    fi

[windows]
build-pet profile="release":
    $env:CARGO_TARGET_DIR = "{{pet_target}}"; if ("{{profile}}" -eq "release") { $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "link.exe"; cargo build --release --manifest-path pets/Cargo.toml --bin qaqh-pet } else { cargo build --manifest-path pets/Cargo.toml --bin qaqh-pet }

# 3. 装配安装包到根目录 package/（含 qaqh / qaqh-gpui / qaqh-tui 与平台安装脚本）
package profile="release":
    python3 scripts/package.py --profile {{profile}} --core-target-dir "{{core_target}}" --desktop-target-dir "{{desktop_target}}" --tui-target-dir "{{tui_target}}"

# 3b. Windows 底层打包实现（cargo-packager NSIS）：四个原生二进制 → 根 package/。
# 由统一入口 `just release` 在 Windows 上调用；不要把它当成第二个发布命令。
[windows]
nsis profile="release":
    pwsh -NoLogo -NoProfile -ExecutionPolicy Bypass -File scripts/nsis-package.ps1 -Profile {{profile}} -SignThumbprint "{{sign_thumb}}"

# 4. 打 Arch Linux 原生 pacman 包（.pkg.tar.zst + .sha256，复用 package 装配产物）
[unix]
arch-package profile="release" pkgrel="1": (package profile)
    python3 scripts/arch_package.py --profile {{profile}} --pkgrel {{pkgrel}}

# ── 统一发布入口（三平台都执行 `just release`，产物只落根 package/）──

# 唯一对外发布命令：CI 与本地都只调 `just release [profile]`。
# - Windows：NSIS 安装包（scripts/nsis-package.ps1，qaqh / qaqh-gpui / qaqh-tui / qaqh-pet）
# - Linux/macOS：package.py 归档（qaqh / qaqh-gpui / qaqh-tui + 安装/卸载脚本）
# 平台差异封在配方实现里，调用方不再需要区分 `nsis` 与 `package`。
[windows]
release profile="release": (nsis profile)

[unix]
release profile="release": (build-core profile) (build-desktop profile) (build-tui profile) (package profile)

# TUI 是独立 workspace，`package` 硬依赖 `qaqh-tui` 二进制，漏编会在打包阶段才炸。
# 一键产出 Arch Linux release 原生包（1 编核心 → 2 编桌面 → 3 编 TUI → 4 装包 → 5 makepkg .pkg.tar.zst）
[unix]
arch-release pkgrel="1": (build-core "release") (build-desktop "release") (build-tui "release") (arch-package "release" pkgrel)

# 快速 debug 三步验证流水线：低内存快速验证打包产物与 qaqh CLI 入口
package-debug: (build-core "debug") (build-desktop "debug") (build-tui "debug") (package "debug")

# 与 `release` 同口径先编三端再打包：`package` 硬依赖 core/desktop/tui 三个二进制，
# 全新检出直接跑本配方也必须自足，不假设用户先手动 build 过。
# 一键编译并安装到本机用户目录（装完可直接执行 `qaqh` / `qaqh-tui` / `qaqh --desktop`）
[unix]
install-local profile="release": (build-core profile) (build-desktop profile) (build-tui profile) (package profile)
    bash package/latest/install.sh

[windows]
install-local profile="release": (build-core profile) (build-desktop profile) (build-tui profile) (package profile)
    pwsh -NoLogo -ExecutionPolicy Bypass -File package/latest/install.ps1

# 清理打包目录
[unix]
clean-package:
    rm -rf package

[windows]
clean-package:
    if (Test-Path package) { Remove-Item -Recurse -Force package }

# 一键同步 github/core/desktop/tui/pets 版本号并刷新 5 个 Cargo.lock（支持 27.3.0 / 27.3.0-canary.1）
bump version:
    python3 scripts/bump-version.py "{{version}}"

# 清理 core target 中的过期缓存（默认保留最近 7 天活跃产物，同时清掉非 core crate 污染）
[unix]
clean-core-stale days="7":
    python3 -c 'import glob,os,re,shutil,sys,time; td=sys.argv[1]; cutoff=time.time()-float(sys.argv[2])*86400; lock=set(re.findall(r"^name = \"([^\"]+)\"",open("core/Cargo.lock").read(),re.M))|set(os.listdir("core/crates")); rm=0; [((shutil.rmtree(d), globals().update(rm=rm+1)) if os.path.basename(d) not in lock else [((shutil.rmtree(h), globals().update(rm=rm+1)) if max([os.path.getmtime(h)]+[os.path.getmtime(fp) for fp in glob.glob(f"{h}/fingerprint/*")])<cutoff else None) for h in glob.glob(f"{d}/*")]) for d in glob.glob(f"{td}/debug/build/*")]; [(shutil.rmtree(d), globals().update(rm=rm+1)) for d in glob.glob(f"{td}/debug/incremental/*") if os.path.getmtime(d)<cutoff]; print(f"cleaned {rm} stale dirs in {td}")' "{{core_target}}" "{{days}}"

# ── 本机原生 C/ASM 构建加速工具（cmake / ninja / nasm，加速 aws-lc-sys 等冷编）──

[windows]
setup-build-tools *flags:
    pwsh -NoLogo -NoProfile -ExecutionPolicy Bypass -File scripts/setup-build-tools.ps1 {{flags}}

[unix]
setup-build-tools:
    #!/usr/bin/env bash
    set -euo pipefail
    missing=()
    for tool in cmake ninja nasm; do
        command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
    done
    if [ "${#missing[@]}" -eq 0 ]; then
        echo "[setup-build-tools] OK: cmake / ninja / nasm already installed."
        exit 0
    fi
    echo "[setup-build-tools] Missing: ${missing[*]}"
    if command -v pacman >/dev/null 2>&1; then
        sudo pacman -S --needed --noconfirm "${missing[@]}"
    elif command -v apt-get >/dev/null 2>&1; then
        pkgs=()
        for t in "${missing[@]}"; do
            if [ "$t" = "ninja" ]; then pkgs+=(ninja-build); else pkgs+=("$t"); fi
        done
        sudo apt-get update && sudo apt-get install -y "${pkgs[@]}"
    elif command -v brew >/dev/null 2>&1; then
        brew install "${missing[@]}"
    else
        echo "[setup-build-tools] FAIL: unsupported package manager; install ${missing[*]} manually." >&2
        exit 1
    fi
