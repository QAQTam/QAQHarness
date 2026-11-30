# SPEC: P8-2 — 工具域收拢（`qaqh-tools` 合并 5 crate，守护 `qaqh-tool-core` 极简纯契约底座与消除 dev-dep 环）

> **所属阶段**：`v4.14` 第 3 棒（r2 修订定稿） · **前置要求**：`P8-1` 已在 `../qaqh-wt-v4.14` 绿灯提交（活跃 crate = 25） · **下游交付**：`P8-3`（协议与传输去黑话改名 + GPUI 同步）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)

---

## 1. 勘察基线（`main @ 417e12f6` 实测）

| 源 Crate | 文件数 | 生产行 | fan-in | 现存外部消费者（经 `P8-1` 后） | 归宿 |
|---|---:|---:|---:|---|---|
| `qaqh-workspace` | 29 | 6,074 | 3 | `qaqh-engine`、`qaqh-daemon`（+ `qaqh-config` / `qaqh-subagent` / **`qaqh-gitx`** dev-dep） | `crates/qaqh-tools/src/workspace/` |
| `qaqh-file-tools` | 29 | 5,823 | 2 | 原 `qaqh-process-tools`、`qaqh-workspace`（合并后 0 外部直连） | `crates/qaqh-tools/src/file/` |
| `qaqh-process-tools` | 23 | 9,646 | 4 | `qaqh-engine`、`qaqh-daemon`（+ 原 `qaqh-workspace`） | `crates/qaqh-tools/src/process/` |
| `qaqh-pty` | 1 | 948 | 2 | `qaqh-engine`（`shell/`）、原 `qaqh-process-tools`（+ `qaqh-sandbox` dev-dep） | `crates/qaqh-tools/src/pty.rs` |
| `qaqh-permission` | 7 | 1,763 | 3 | 原 `qaqh-file-tools`、`qaqh-process-tools`、`qaqh-workspace`（+ `qaqh-tool-core` 0 使用 dev-dep） | `crates/qaqh-tools/src/permission/` |

**前置拆雷事实（二审实码核实）**：
1. **`qaqh-gitx` 依赖项（P0-8）**：`crates/qaqh-gitx/Cargo.toml:24` 存在 dev-dep `qaqh-workspace`（用于 `src/tools.rs` 与 `tests/host_isolation.rs`），必须纳入本切片白名单并改指向 `qaqh-tools`。
2. **dev-dep 环主动清剿（P1-1）**：
   - `qaqh-tool-core/Cargo.toml` 的 dev-dep `qaqh-permission` **全仓 0 使用**——直接物理删除，绝不改指向 `qaqh-tools` 造 `tool-core ⇄ tools` dev 环；
   - `qaqh-sandbox` 对 `qaqh-pty` 的 dev-dep 仅用于 `crates/qaqh-sandbox/tests/linux_pty_sandbox.rs`——将该测试迁入 `crates/qaqh-tools/tests/linux_pty_sandbox.rs` 并删除 `qaqh-sandbox` 的 dev-dep，消灭 `sandbox ⇄ tools` 环；
   - `qaqh-config` 对 `qaqh-workspace` 的 dev-dep 仅用于 `crates/qaqh-config/tests/permission_level_fail_closed.rs`——将该测试迁入 `crates/qaqh-tools/tests/permission_level_fail_closed.rs` 并删除 `qaqh-config` 的 dev-dep，消灭 `config ⇄ tools` 环。
3. **`unsafe_code` lint 冲突（P0-6）**：`qaqh-workspace` 与 `qaqh-permission` 为 `forbid(unsafe_code)`，而 `qaqh-pty` 与 `qaqh-process-tools` 有真实 `unsafe` 块。`qaqh-tools/src/lib.rs` 根用 `#![cfg_attr(not(test), deny(unsafe_code))]`，并在 `permission/mod.rs` 与 `workspace/mod.rs` 顶部显式保留 `#![cfg_attr(not(test), forbid(unsafe_code))]`。
4. **保留字面量口径（所有者已拍板）**：`qaqh-pty/src/lib.rs` 中约 20 处 `"qaqh-pty: ..."` 错误前缀保持不变；幽灵引用门禁仅扫 `Cargo.toml` 与 Rust crate 路径 token。

**保持独立不合并的同层 crate**：
- `qaqh-tool-core`（`27.0.0` PTC 唯一稳定纯契约面，绝不并入 `qaqh-tools`）；
- `qaqh-gitx`、`qaqh-mcp`、`qaqh-skills`、`qaqh-subagent`（避免把 `27.0.0-alpha.1` 待退役的 `AgentPath` 焊死进其他 crate）。

---

## 2. 冻结目标架构

### 2.1 新建 `crates/qaqh-tools/`（-4 crate）
- **目录分治（严格禁止拼 `>= 600` 行新文件；既有 `> 1,000` 行文件如 `exec_session/manager.rs`、`execution.rs` 净行数只减不增）**：
  - `crates/qaqh-tools/src/lib.rs`：顶部 `#![cfg_attr(not(test), deny(unsafe_code))]`，导出 `pub mod permission; pub mod pty; pub mod file; pub mod process; pub mod workspace;`（并按需 re-export 既有顶层入口减少调用方抖动）；
  - `crates/qaqh-tools/src/permission/**`（`mod.rs` 顶部保留 `#![cfg_attr(not(test), forbid(unsafe_code))]`）；
  - `crates/qaqh-tools/src/pty.rs`（原 `qaqh-pty/src/lib.rs`，保留 `"qaqh-pty: ..."` 错误前缀）；
  - `crates/qaqh-tools/src/file/**`（原 `qaqh-file-tools/src/*`）；
  - `crates/qaqh-tools/src/process/**`（原 `qaqh-process-tools/src/*`，完整保留 OS 级 `// ALLOW-POLL:` 标记与 `exec_session`/`resource_guard`）；
  - `crates/qaqh-tools/src/workspace/**`（原 `qaqh-workspace/src/*`，`mod.rs` 顶部保留 `#![cfg_attr(not(test), forbid(unsafe_code))]`）；
  - 完整迁移 5 个原 crate 下的全部 `tests/**` 集成测试，并承接从 `qaqh-sandbox` 与 `qaqh-config` 迁入的 `linux_pty_sandbox.rs`、`permission_level_fail_closed.rs`；
- **ADR-0053 `SandboxMode` 收敛检查**：统一源自 `qaqh_tool_core::tool_api::SandboxMode`，禁止新增分散的 `matches!(..., SandboxMode::Subagent)` 分支；
- **外部消费者更新**：`qaqh-engine`、`qaqh-daemon` 改为单依赖 `qaqh-tools`；`qaqh-gitx`、`qaqh-subagent` 的 dev-dep 从 `qaqh-workspace` 改为 `qaqh-tools`；`qaqh-tool-core`、`qaqh-sandbox`、`qaqh-config` 删除原 dev-dep；
- **物理删除**：`crates/qaqh-workspace/`、`crates/qaqh-file-tools/`、`crates/qaqh-process-tools/`、`crates/qaqh-pty/`、`crates/qaqh-permission/`。

### 2.2 保持 `qaqh-tool-core` 依赖图纯净
- `qaqh-tool-core` 生产与测试依赖图均禁止出现 `qaqh-tools`、`qaqh-sandbox`、`qaqh-engine`、`qaqh-daemon`、`qaqh-mcp`、`qaqh-auth`、`rusqlite`、`reqwest`、`rmcp`、`iroh`。

### 2.3 根 `Cargo.toml` 与 `Cargo.lock`
- 活跃 crate 25 → **21**；`cargo update --workspace` 同步 `Cargo.lock`。

---

## 3. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`
- 新建：`crates/qaqh-tools/**`
- 物理删除：`crates/qaqh-workspace/`、`crates/qaqh-file-tools/`、`crates/qaqh-process-tools/`、`crates/qaqh-pty/`、`crates/qaqh-permission/`、`crates/qaqh-sandbox/tests/linux_pty_sandbox.rs`、`crates/qaqh-config/tests/permission_level_fail_closed.rs`
- 修改：`crates/qaqh-engine/{Cargo.toml,src/**,tests/**}`、`crates/qaqh-daemon/{Cargo.toml,src/**}`、`crates/qaqh-tool-core/{Cargo.toml,src/**,tests/**}`、`crates/qaqh-sandbox/{Cargo.toml,src/**,tests/**}`、`crates/qaqh-config/{Cargo.toml,tests/**}`、`crates/qaqh-subagent/{Cargo.toml,src/**,tests/**}`、`crates/qaqh-gitx/{Cargo.toml,src/tools.rs,tests/host_isolation.rs}`
- 台账回填：`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`（仅 §七 `P8-2` 行）

---

## 4. 越界停机条件

1. 合并导致原 `qaqh-process-tools` 等处的任一 `// ALLOW-POLL:` 标记丢失；
2. `qaqh-tool-core` 生产或 dev 依赖图引入 `qaqh-tools` 或重型库（`rusqlite`/`reqwest`/`rmcp`/`iroh`）；
3. `permission/mod.rs` 或 `workspace/mod.rs` 降级丢失 `forbid(unsafe_code)`；
4. 任一既有 `> 1,000` 行生产文件净增行，或新增生产文件达到或超过 `600` 行。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-workspace crates/qaqh-file-tools crates/qaqh-process-tools \
         crates/qaqh-pty crates/qaqh-permission; do
  test ! -e "$p"
done

# 幽灵引用门禁（仅扫 Cargo.toml 与 Rust crate 路径 token，保留 qaqh-pty: 错误前缀与 DESIGN.md）
! rg -n '\bqaqh-(workspace|file-tools|process-tools|pty|permission)\b' \
  Cargo.toml crates/*/Cargo.toml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+qaqh_(?:workspace|file_tools|process_tools|pty|permission)\b|\bqaqh_(?:workspace|file_tools|process_tools|pty|permission)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 安全等级不降级
rg -n 'forbid\(unsafe_code\)' crates/qaqh-tools/src/permission/mod.rs crates/qaqh-tools/src/workspace/mod.rs

active=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active"
test "$active" -eq 21

# qaqh-tool-core 纯契约（含 dev-dep 零环）红线
! cargo tree --locked -p qaqh-tool-core | rg '\b(qaqh-tools|qaqh-engine|qaqh-daemon|rusqlite|reqwest|rmcp|iroh)\b'
! cargo tree --locked -p qaqh-sandbox | rg '\bqaqh-tools\b'
! cargo tree --locked -p qaqh-config | rg '\bqaqh-tools\b'

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-tool-core -p qaqh-tools -p qaqh-sandbox -p qaqh-subagent -p qaqh-config -p qaqh-gitx
cargo test --locked -j2 -p qaqh-engine --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
