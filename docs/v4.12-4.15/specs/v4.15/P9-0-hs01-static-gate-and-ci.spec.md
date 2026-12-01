# SPEC: P9-0 — `HS-01` 反腐结构、树干防膨胀、注释清剿与内存红线静态闸入 CI

> **所属阶段**：`v4.15` Phase B 第 1 棒 · **工作树**：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`） · **前置要求**：Phase A 后端切片（[M0](../v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md)、[M1](../v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md)、[L0](L0-qaqh-llm-single-message-model.spec.md)）已通过并提交 · **下游交付**：[P9-1](P9-1-hs02-e2e-and-hs04-faults.spec.md)（`HS-02` + `HS-04`）
> **执行蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.4

---

## 1. 本切片职责

将 `v4.12`–`v4.14` + `M0`/`M1`/`L0` 全部架构红线收敛为单一、可本地/CI 同构执行的 Fail-Closed 静态铁闸 **`scripts/hard-standard-static.sh`**，并把 `.github/workflows/v3-ci.yml` 升级为统一强阻断工作流 **`.github/workflows/ci.yml`**（零 `continue-on-error: true`、零路径过滤跳过核心目录），彻底堵死人工审阅漏检。

---

## 2. `scripts/hard-standard-static.sh` 冻结必检项（10 道铁闸，任一失败立即 `exit 1`）

1. **活跃 crate 与陈旧目录红线（`v4.14` 战果锁死）**：
   - 22 个被合并/物理删除目录全部 `test ! -e`；`cargo metadata --no-deps` 活跃 crate 数 **`<= 18`**（当前精确 `18`）；
   - 幽灵引用门禁（`Cargo.toml` / `.github/workflows/*.yml` 依赖清单 + `*.rs` crate 路径 token）**0 命中**；死 `ts-rs` **0 命中**。
2. **协议与传输宪法级纯净度（[ADR-0042](../../../adr/0042-ringing-v3-rust-native-ipc-and-quic.md) / [ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)）**：
   - 全仓非排除 crate 零 V2 栈字面量（`axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export`）；
   - `crates/qaqh-protocol` / `crates/qaqh-transport/src` / `crates/qaqh-daemon/src/v3_server` / `crates/qaqh-client/src/v3` 零 JSON/V2 逃生禁词（显式豁免并断言 `b"qaqh-ringing/3"` 在位）；
   - `cargo tree --locked -e normal,build`：`qaqh-protocol` & `qaqh-transport` 零 `serde_json|iroh`，`qaqh-daemon` 零 `iroh`，`qaqh-config --no-default-features` 零 `reqwest|tokio|regex|base64|windows`，`qaqh-tool-core` 零 `qaqh-tools|qaqh-engine|qaqh-daemon|rusqlite|reqwest|rmcp|iroh`，`qaqh-sandbox` & `qaqh-config` 零 `qaqh-tools`。
3. **同步跳床与幽灵中转反腐红线（`v4.12` / `v4.13` 锁死）**：
   - 全仓零 `RingingCommand` / `service_methods` / `RealBackend::blocking` / `block_on_host` / `FALLBACK` runtime / `Mutex<AgentRegistry>` / `GLOBAL_TRUSTED` / `ensure_projector` / `ProjectorTasks` / `is_control_plane_tool` / `stored_reasoning_kind` / `memory_usage_estimate`；
   - `crates/qaqh-llm/src/` 仅存 1 处 `pub struct Message` 且零 `serde(alias)`（`L0` 锁死）。
4. **核心 DTO 全仓唯一定义（`count == 1`）**：
   - `TodoItemView`、`TodoListSnapshot`、`WorktreeView`、`InterAgentEnvelope`、`InterAgentDelivery`、`ToolError`、`UsageInfo`、`GoalStatus`、`PermissionGrantScope`、`InputPurpose`、`ExecSessionState`、`SubagentTerminalKind`、`SandboxMode` 全部精确 **`count == 1`**（用 Python 逐符号统计，避免 shell 变量展开坑）。
5. **`turn_engine/` 树干防膨胀与接缝隔离（`v4.13` / [ADR-0053](../../../adr/0053-agent-teammate-peer-model.md)）**：
   - 非测试总行数 `<= 1,500`、单文件 `< 450`、`LoopEffect` 变体 `<= 9`、`TurnEngine` 字段 `<= 8`；
   - 零业务禁词（`"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES|is_control_plane_tool`）；
   - 零反向引用 `use crate::(registry|service|actors|shell)`；`qaqh-engine/src/lib.rs` 零公开导出 `agent_catalog|subagent_supervisor|AgentPath`。
6. **生产零未登记 `thread::sleep` 轮询（`v4.13 P7-1`）**：
   - 排除 `qaqh-ffi` / `qaqh-harmony-napi` / 测试文件，所有生产段 `thread::sleep` 必须同行或前一行携带 `// ALLOW-POLL:`。
7. **`ADR-0055` 注释清剿零例外静态闸（`v4.14` 三审补强项）**：
   - 使用 Rust 感知词法扫描器（正确跳过字符串 / raw string / 字符字面量），校验非豁免 `.rs` 文件中**零非豁免注释**——唯一机器可判定豁免：
     - 豁免 A：`crates/qaqh-protocol/**` 与 `crates/qaqh-transport/**` 中的 `///` / `//!` 文档注释（行内 `//` 仍禁）；
     - 豁免 B：`#[derive(... JsonSchema ...)]` 派生结构体/枚举体及其前置 `///` 文档注释；
     - 豁免 C：生产代码中的 `// ALLOW-POLL:` 标记；
     - *(仅扫描生产代码及被 `crates/` 纳入编译的 `.rs`，排除 `qaqh-ffi` / `qaqh-harmony-napi`；若需渐进核对现有基线，须先确保主仓现状零违规后再启用全量硬阻断。)*
8. **`M0`/`M1` 内存与运行时静态红线（交叉引用 [ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)）**：
   - `crates/qaqh-session/src/replay_ring.rs` 零 `serde_json`；
   - `crates/qaqh-engine/src/tool_hosts.rs` 零 `InMemoryBlobStore|default_blob_store`；
   - `crates/qaqh-daemon/src/v3_server/blob_store.rs` `MAX_BLOB_STORE_BYTES <= 16 MiB`；
   - `#[global_allocator]` 仅允许出现在 `crates/qaqh-daemon/src/main.rs`，库 crate 恒为 0；`crates/qaqh-daemon/src/main.rs` 零裸 `tokio::runtime::Runtime::new()`；`crates/qaqh-session/src/db/read_pool.rs` `READ_POOL_CAPACITY == 2`。
9. **安全等级 `forbid(unsafe_code)` 守卫**：
   - 断言 7 处既有守卫（`qaqh-auth` / `qaqh-llm` / `qaqh-protocol` / `qaqh-daemon` / `qaqh-engine::turn_engine` / `qaqh-tools::permission` / `qaqh-tools::workspace`）全部在位。
10. **上帝文件防反弹与质量预算（宪法 #8）**：
    - 支持 `--base <ref>`（CI PR 传 `origin/main` 或 `GITHUB_BASE_SHA`）：既有 `> 1,000` 行生产文件（含 `-M` 重命名）零净增长、新增生产 `.rs` 文件 `< 600` 行、`#[ignore]` 与 `#[allow(dead_code)]` 只减不增。

---

## 3. GitHub Actions CI 升级（`.github/workflows/ci.yml`）

- 将 `.github/workflows/v3-ci.yml` 升级整合为 `.github/workflows/ci.yml`（物理删除旧 `v3-ci.yml`，不留重复工作流）：
  - **触发**：`push`（`main`、`feat/*`、`refactor/*`、`fix/*`、`perf/*`）与 `pull_request`（**零 `paths-ignore` 跳过核心目录**）；
  - **强阻断纪律**：全文件 **0 处 `continue-on-error: true`**；
  - **Job 结构**（`ubuntu-latest` + `windows-latest` 矩阵，按需设 `-j2` 控峰值）：
    1. `HS-01`：`bash scripts/hard-standard-static.sh`（Linux 必跑全量；Windows 同步跑跨平台编译校验）；
    2. 零告警编译：`RUSTFLAGS="-D warnings" cargo check --locked --workspace --lib --bins` + `cargo check --locked --workspace --all-targets`；
    3. 协议与核心回归：保留原 `v3-ci.yml` 全部测试步（`qaqh-protocol`/`qaqh-transport`/`qaqh-client`/`v3_server`/`v3_bridge`/`shell_lock_tests`/`async_content`/`pairing`/`qaqh-gitx`），并预留 `HS-02`/`HS-03`/`HS-04`/`HS-06` 测试步（由 `P9-1`/`P9-2` 填入，不在 `P9-0` 留空壳）。

---

## 4. 必须提供的「会咬人」负向反证（宪法 #12 / Reviewer 手册 §四.4）

提交前在 worktree 中至少执行 3 次负向注入演练并记录精确输出（随后 `git restore` 复原）：
1. 在 `crates/qaqh-engine/src/turn_engine/reducer.rs` 临时插入 `"handoff"` → `bash scripts/hard-standard-static.sh` 必须当场 **exit 1**；
2. 在 `crates/qaqh-protocol/src/lib.rs` 注释临时插入 `serde_json` → 脚本必须当场 **exit 1**；
3. 在 `crates/qaqh-tools/src/lib.rs` 临时插入 1 行 `// temp narrative comment` → ADR-0055 注释闸必须当场 **exit 1**。

---

## 5. 允许修改白名单

- 新增：`scripts/hard-standard-static.sh`（可执行 `chmod +x`）、`.github/workflows/ci.yml`
- 删除：`.github/workflows/v3-ci.yml`
- 若 ADR-0055 全量词法扫描发现存量遗漏注释，允许顺手清理对应非豁免注释行并单独说明
- 台账回填：`docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md`（§五 `P9-0` 行）

---

## 6. 越界停机条件

1. `.github/workflows/ci.yml` 中出现 `continue-on-error: true` 或路径过滤跳过 `crates/` → **立即停机**。
2. 3 项负向注入演练任一项未触发 `exit 1`（闸门失灵）→ **立即停机**修好脚本。

---

## 7. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

test -x scripts/hard-standard-static.sh
test -f .github/workflows/ci.yml
test ! -e .github/workflows/v3-ci.yml
! rg -n 'continue-on-error:\s*true|paths-ignore' .github/workflows/ci.yml

bash scripts/hard-standard-static.sh --base main
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
