# SPEC: P8-0 — 外围三小合（`qaqh-auth`、`qaqh-sandbox` 吸收 `sbx-win`、`qaqh-daemon` 吸收 `ringing-runtime` 其余模块与 `marketplace`、`RingingHub` 归位 `qaqh-session`）

> **所属阶段**：`v4.14` 第 1 棒（r2 修订定稿） · **前置要求**：主仓 `main` 工作树必须干净，自最新 `main` 创建平级 worktree `../qaqh-wt-v4.14`（分支 `refactor/v4.14-crate-consolidation-and-rename`） · **下游交付**：`P8-1`（内核两合：`qaqh-engine` + `qaqh-config`）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)

---

## 1. 勘察基线（`main @ 417e12f6` 实测）

当前活跃 workspace crate 共 **34 个**；本切片涉及 6 个待删/待合外围 crate：

| 源 Crate | 生产行 | fan-in | 现存消费者 | 归宿 |
|---|---:|---:|---|---|
| `qaqh-oauth-core` | 534 | 2 | `qaqh-siwc`、`qaqh-dsaccount` | 新建 `crates/qaqh-auth/src/oauth/` |
| `qaqh-siwc` | 3,625 | 1 (+1 dev) | `qaqh-runtime`（+ `qaqh-daemon` dev-dep `methods::ALL`） | `crates/qaqh-auth/src/siwc/` |
| `qaqh-dsaccount` | 3,081 | 3 | `qaqh-agent-runtime`、`qaqh-runtime`、`qaqh-workspace`（`official_web.rs`） | `crates/qaqh-auth/src/dsaccount/` |
| `sbx-win` | 3,610 | 3 | `qaqh-sandbox`、`qaqh-process-tools`、`sbx-cli`（均仅 `cfg(windows)`） | `crates/qaqh-sandbox/src/win/` |
| `qaqh-ringing-runtime` | 1,386 | 2 | `qaqh-runtime/src/service.rs:8`（**仅用 `RingingHub`**）；`qaqh-daemon`（`server.rs`、`v3_bridge/**`、`v3_server/**`） | `hub.rs` → `qaqh-session/src/hub.rs`；其余 → `qaqh-daemon/src/ringing_state/` |
| `qaqh-marketplace` | 746 | 1 | `qaqh-daemon`（`v3_bridge/marketplace.rs`） | `crates/qaqh-daemon/src/marketplace/`（含 `tests/e2e.rs` 转 bin 单测） |

**前置拆雷事实**：
1. `qaqh-runtime/src/service.rs:8` 是全仓除 `qaqh-daemon` 外对 `qaqh-ringing-runtime` 的唯一引用（`use qaqh_ringing_runtime::RingingHub;`）。将 `RingingHub` 归位 `qaqh-session` 后，`qaqh-runtime` 彻底零依赖 `qaqh-ringing-runtime` 且绝不反向依赖 `qaqh-daemon`。
2. **`qaqh-runtime/Cargo.toml:41` 存在死 `ts` feature 转发**：`ts = ["dep:ts-rs", "qaqh-types/ts", "qaqh-siwc/ts", "qaqh-dsaccount/ts"]`——本切片删除 `qaqh-siwc` 与 `qaqh-dsaccount` 时**必须同步移除该行中的 `"qaqh-siwc/ts"` 与 `"qaqh-dsaccount/ts"`**（或整体移除 `qaqh-runtime` 零消费的 `ts` feature），否则 manifest 立刻报错。
3. **`qaqh-daemon` 仅有 `src/main.rs` 无 `lib.rs`**：`crates/qaqh-marketplace/tests/e2e.rs` 无法作为外部集成测试编译，必须改迁为 `crates/qaqh-daemon/src/marketplace/e2e_tests.rs`（`#[cfg(test)] mod e2e_tests;`）。
4. **`qaqh-sandbox` 当前没有任何 feature**：`default = ["host"]` 与 `win-helper = []` 属于本切片**新建设计**；`host` feature 必须同时隔离 `qaqh-types`、`capability`/`preflight`/`protocol`/`sbx_map`/`linux` 及其 `serde_json` 用法，使 `sbx-cli` 走 `default-features = false, features = ["win-helper"]` 时仅编译 Windows `win` 模块。
5. **对外字面量保留口径（所有者已拍板）**：`siwc/http.rs:76` 的 `concat!("qaqh-siwc/", env!("CARGO_PKG_VERSION"))` 与 `dsaccount/http.rs:83` 的 `concat!("qaqh-dsaccount/", env!("CARGO_PKG_VERSION"))` 对外 HTTP User-Agent 保持不变；`v3_server/facade` 文本与 `(sbx-win)` 错误文案不强制改写；幽灵引用门禁仅扫 `Cargo.toml`/CI 依赖清单与 Rust crate 路径 token。

---

## 2. 冻结目标架构

### 2.1 新建 `crates/qaqh-auth/`（-2 crate）
- **安全等级**：原三 crate 均为 `forbid(unsafe_code)`，`crates/qaqh-auth/src/lib.rs` 顶部保持 `#![cfg_attr(not(test), forbid(unsafe_code))]`；
- **目录分治（严禁拼大文件）**：
  - `crates/qaqh-auth/Cargo.toml`：合并原 `oauth-core` / `siwc` / `dsaccount` 依赖（维持 ADR-0039 `aws-lc-rs` 单密码栈、`mio` 事件驱动回环监听、彻底移除无用 `ts-rs` 依赖与 `ts` feature）；
  - `crates/qaqh-auth/src/lib.rs`：暴露 `pub mod oauth;`、`pub mod siwc;`、`pub mod dsaccount;`；
  - `git mv` 保留原三个 crate 的全部子文件结构至 `src/{oauth,siwc,dsaccount}/`，清理 `siwc`/`dsaccount` 中死 `#[cfg_attr(feature = "ts", derive(ts_rs::TS), ...)]` 属性；
- 全仓消费者替换：`qaqh-runtime`（同步清理 `Cargo.toml:41` 的 `qaqh-siwc/ts`、`qaqh-dsaccount/ts` 转发）、`qaqh-agent-runtime`、`qaqh-workspace`、`qaqh-daemon`（dev-dep `qaqh_auth::siwc::methods::ALL`）；
- **物理删除**：`crates/qaqh-oauth-core/`、`crates/qaqh-siwc/`、`crates/qaqh-dsaccount/`。

### 2.2 `qaqh-sandbox` 吸收 `sbx-win`（-1 crate）
- `crates/qaqh-sandbox/src/win/`（`#[cfg(windows)] pub mod win;`）：`git mv` 原 `crates/sbx-win/src/*` 全部 18 个文件，保持原模块布局（原 `sbx-win/src/nt.rs` 保留内层 `#![cfg_attr(not(test), forbid(unsafe_code))]`）；
- `crates/qaqh-sandbox/Cargo.toml` 新建 feature 分层：
  - `[features]`：`default = ["host"]`，`host = ["dep:qaqh-types", "dep:log"]`（及 Linux 下 `landlock`/`libc`/`seccompiler` 仅在 `host` 下使用），`win-helper = []`；
  - `[target.'cfg(windows)'.dependencies]` 迁入原 `sbx-win` 的 `windows 0.62`、`hex`、`serde`、`serde_json`；
  - `crates/qaqh-sandbox/src/lib.rs`：将 `capability`、`preflight`、`protocol`、`sbx_map`、`linux`、`SandboxLaunch`、`configure_from_current_exe` 等宿主面用 `#[cfg(feature = "host")]` 门控；`#[cfg(windows)] pub mod win;` 在 `host` 与 `win-helper` 下均可用；
- 更新 `qaqh-process-tools`、`qaqh-sandbox` 与 `sbx-cli`（`sbx-cli` 在 `[target.'cfg(windows)'.dependencies]` 改为 `qaqh-sandbox = { path = "../qaqh-sandbox", default-features = false, features = ["win-helper"] }`）的 `sbx_win::` 引用为 `qaqh_sandbox::win::`；
- **物理删除**：`crates/sbx-win/`。

### 2.3 `qaqh-ringing-runtime` 拆分归位 + `qaqh-marketplace` 并入 `qaqh-daemon`（-2 crate）
- **`RingingHub` → `qaqh-session`**：
  - 将 `crates/qaqh-ringing-runtime/src/hub.rs` 迁至 `crates/qaqh-session/src/hub.rs`（`pub mod hub; pub use hub::RingingHub;`），保留全部 `async_content` 单测；
  - 更新 `qaqh-runtime/src/service.rs` 与 `qaqh-daemon/src/{server.rs,v3_bridge/**}` 改用 `qaqh_session::RingingHub`；
- **其余模块 → `qaqh-daemon`**（`qaqh-daemon/src/main.rs` 继续保持 `#![cfg_attr(not(test), forbid(unsafe_code))]`）：
  - 将 `device_registry.rs`、`pairing.rs`、`pending_store.rs`、`pending_store/**`、`receipt.rs` 迁至 `crates/qaqh-daemon/src/ringing_state/`（完整保留配对、设备令牌摘要、幂等回执落库 JSON tag 逐字语义与单测）；
  - 将 `crates/qaqh-marketplace/src/{manifest,registry,installer}.rs` 迁至 `crates/qaqh-daemon/src/marketplace/`；
  - **将 `crates/qaqh-marketplace/tests/e2e.rs` 改迁为 `crates/qaqh-daemon/src/marketplace/e2e_tests.rs`**（挂在 `marketplace/mod.rs` 的 `#[cfg(test)] mod e2e_tests;` 下，改为引用 `super::*`），保证零测试丢失；
  - 更新 `qaqh-daemon/src/main.rs` 声明 `mod ringing_state; mod marketplace;`（保持 `main.rs` 净增 `<= 4` 行）；
- 同步更新 `.github/workflows/v3-ci.yml` 中 `qaqh-ringing-runtime` 的两条定向测试命令，指向 `qaqh-session`（`async_content`）与 `qaqh-daemon`（`ringing_state::pairing::`）；
- **物理删除**：`crates/qaqh-ringing-runtime/`、`crates/qaqh-marketplace/`。

### 2.4 根 `Cargo.toml` 与 `Cargo.lock`
- 根 `Cargo.toml` `members` 新增 `crates/qaqh-auth`，删除 `crates/qaqh-oauth-core`、`crates/qaqh-siwc`、`crates/qaqh-dsaccount`、`crates/sbx-win`、`crates/qaqh-ringing-runtime`、`crates/qaqh-marketplace`（34 → **29** 个活跃 crate）；
- 执行 `cargo update --workspace` 同步 `Cargo.lock`（零新增第三方版本漂移）。

---

## 3. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`、`.github/workflows/v3-ci.yml`
- 新建：`crates/qaqh-auth/**`
- 物理删除：`crates/qaqh-oauth-core/`、`crates/qaqh-siwc/`、`crates/qaqh-dsaccount/`、`crates/sbx-win/`、`crates/qaqh-ringing-runtime/`、`crates/qaqh-marketplace/`
- 修改：`crates/qaqh-sandbox/**`、`crates/sbx-cli/**`、`crates/qaqh-session/**`、`crates/qaqh-daemon/**`、`crates/qaqh-runtime/{Cargo.toml,src/**}`、`crates/qaqh-agent-runtime/{Cargo.toml,src/**}`、`crates/qaqh-workspace/{Cargo.toml,src/official_web.rs}`、`crates/qaqh-process-tools/{Cargo.toml,src/**}`
- 台账回填：`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`（仅 §七 `P8-0` 行）

---

## 4. 越界停机条件

1. `qaqh-ringing-runtime` 拆分后出现任何需要 `qaqh-runtime` 依赖 `qaqh-daemon` 的符号；
2. 迁移过程中导致原 `qaqh-oauth-core`/`qaqh-siwc`/`qaqh-dsaccount`/`qaqh-ringing-runtime`/`qaqh-marketplace`（含 `e2e.rs`）任一单测丢失或被 `#[ignore]`；
3. 任一新增生产文件非测试行数达到或超过 `600` 行，或既有 `> 1,000` 行生产文件净增行（宪法 #8）。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-oauth-core crates/qaqh-siwc crates/qaqh-dsaccount \
         crates/sbx-win crates/qaqh-ringing-runtime crates/qaqh-marketplace; do
  test ! -e "$p"
done

# 幽灵引用门禁（收窄为 Cargo.toml/CI 依赖与 Rust crate 路径 token，保留对外 UA 与错误文案）
! rg -n '\b(qaqh-(oauth-core|siwc|dsaccount|ringing-runtime|marketplace)|sbx-win)\b' \
  Cargo.toml crates/*/Cargo.toml .github/workflows/v3-ci.yml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+(?:qaqh_(?:oauth_core|siwc|dsaccount|ringing_runtime|marketplace)|sbx_win)\b|\b(?:qaqh_(?:oauth_core|siwc|dsaccount|ringing_runtime|marketplace)|sbx_win)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 安全等级不降级
rg -n 'forbid\(unsafe_code\)' crates/qaqh-auth/src/lib.rs crates/qaqh-daemon/src/main.rs

active=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active"
test "$active" -eq 29

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-auth -p qaqh-sandbox -p qaqh-session -p sbx-cli
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon marketplace::
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon ringing_state::
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --lib

if rustup target list --installed | rg -q '^x86_64-pc-windows-msvc$'; then
  cargo check --locked -j2 --target x86_64-pc-windows-msvc -p qaqh-sandbox --no-default-features --features win-helper
  cargo check --locked -j2 --target x86_64-pc-windows-msvc -p qaqh-sandbox -p sbx-cli
fi

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
