# SPEC: P6-3 — `QaqhService` 全量异步化，物理清零 64 处 `RealBackend::blocking` 与 `async_rt`

> **所属阶段**：`v4.12` 第 4 棒（斩断同步跳床的核心手术） · **前置要求**：`P6-2` 绿灯 · **下游交付**：`P6-4`（`4.12.0` 封板）
> **工作区**：`../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §四 `P6-3` · **架构 ADR**：[ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md) §2.4

---

## 1. 勘察基线：全部跳床与 `async_rt` 调用位点（零遗漏清单）

### 1.1 `qaqh-tool-core/src/async_rt.rs` 全部调用方（实测 9 个文件）

| # | 文件与行号 | 原调用 | 目标替换（零 `FALLBACK`、零 `block_on_host`） |
|---|---|---|---|
| 1 | `qaqh-runtime/src/actors/root_actor.rs:171` | `RootHandle::call` 调 `block_on_host(async move { ... })` | 改为 `pub(crate) async fn call(...)` 直接 `.await`；`ensure_loaded` / `dispatch` / `spawn_subagent` / `reload_config` / `unload_tree` 同步升为 `async fn` |
| 2 | `qaqh-runtime/src/actors/root_actor.rs:244` | `runtime_handle().spawn(async move { ... })` | 改为 `tokio::spawn(async move { ... })`（运行在 Tokio 宿主内） |
| 3 | `qaqh-runtime/src/actors/directory.rs:137` | `runtime_handle().spawn(root_actor::run(...))` | 改为 `tokio::runtime::Handle::current().spawn(root_actor::run(...))`；`dispatch` / `ensure_loaded` / `spawn_subagent` / `reload_config` / `unload_tree_of` / `broadcast_reload_config` 升为 `async fn` |
| 4 | `qaqh-runtime/src/session_meta.rs:178, 199` | `block_on_host(owners.get_or_create(...).update_metadata(...))` | 改为 `pub(crate) async fn` 直接 `.await` |
| 5 | `qaqh-runtime/src/service.rs:472` | `delete_session`（本身已是 `async fn`！）在 `with_tree` 同步锁内调 `block_on_host(owners.get_or_create(id).flush())` | **拆锁时序（见 §2.2）**：先锁内 `registry.close(&root)` + 读树内 id + `exec_sessions.shutdown_session(id)` → **释放树锁** → 循环 `.await` `owners.get_or_create(id).flush().await` → 删 DB 树行 + `registry.forget_sessions` + 删资源 |
| 6 | `qaqh-agent-runtime/src/session_loop.rs:437` | `pub fn truncate_turn` 调 `block_on_host(self.owner.truncate_from_turn(turn_id))` | 改为 `pub async fn truncate_turn(&self, turn_id: &str) -> Result<(), LoopError>` 直接 `.await` |
| 7 | `qaqh-agent-runtime/src/ports.rs:248` | `runtime_handle().spawn(future)` | 改为 `tokio::runtime::Handle::current().spawn(future)` |
| 8 | `qaqh-session/src/owner/lifecycle.rs:59` | `qaqh_tool_core::async_rt::runtime_handle().spawn(...)` | 改为 `tokio::runtime::Handle::current().spawn(...)`（同步单测升为 `#[tokio::test]`，见 §2.3） |
| 9 | `qaqh-mcp/src/{bridge.rs, connection.rs, manager.rs}` | `bridge::runtime_handle()`、`bridge::get_prompt_blocking`（仅被 `tests/prompts.rs` 中已是 `async fn` 的测试调用！）、`manager.rs:342 try_runtime_handle()` | `connection.rs` 改 `tokio::spawn`（或 `Handle::current().spawn`）；`manager.rs:342` 改 `tokio::runtime::Handle::try_current().ok()`；**物理删除 `get_prompt_blocking`**，更新 `crates/qaqh-mcp/tests/prompts.rs` 直接 `conn.get_prompt(...).await` |

同时物理删除：`crates/qaqh-tool-core/src/async_rt.rs`、`crates/qaqh-tool-core/src/lib.rs` 中 `pub mod async_rt;`、`crates/qaqh-workspace/src/lib.rs:47` 中 `pub use qaqh_tool_core::async_rt;`。

> **明确不触碰边界**：`crates/qaqh-client/src/discovery.rs:403` 的 `pub fn runtime_handle()` 是客户端（GPUI / CLI）传输侧独立实现，与服务端 `qaqh-tool-core::async_rt` 无关，**本切片不得触碰 `qaqh-client`**。

### 1.2 `v3_bridge` 64 处 `RealBackend::blocking` 分类清单

| 类别 | 涉及文件 | 改造方式 |
|---|---|---|
| **A. 本身调度 `RootActor` / `SessionOwner` / 异步 `QaqhService` 的调用** | `session.rs`、`session/commands.rs`、`session/team.rs`、`session/views.rs`、`config_account.rs`（`reload`/`save`/`provider_*`/`account_*`）、`system.rs`、`shell.rs`、`streams.rs`、`receipts.rs` | 直接 `.await` 异步 `QaqhService`（纯内存快速读如 `has_active_work()` / `activity_snapshot()` 直接同步调用，无需 `spawn_blocking`！） |
| **B. 纯同步磁盘/FS/Git2/Marketplace 叶子 I/O** | `fs.rs`、`gitx.rs`、`workspace.rs`、`marketplace.rs`、`config_account.rs` 中纯磁盘 `Config::load` | 物理删除 `RealBackend::blocking` 后，在对应叶子处（或 `QaqhService` 内部异步方法最内层）局部使用 `tokio::task::spawn_blocking(move \|\| ...).await`，**严禁再造一个叫 `RealBackend::run_blocking` / `run_io` 的通用包装壳** |

---

## 2. 关键架构决断（小模型极易踩雷的三处核心设计）

### 2.1 `RootActor` 与 `SessionLoop::truncate_turn` 异步化（防锁跨 `.await`！）
- `root_actor::run` 当前是 `async fn`，在 `RootMsg::Dispatch` 处理 `InternalSessionCommand::Truncate { turn_id }` 时：
  - **严禁把同步 `std::sync::MutexGuard`（树锁 `TreeRegistryLock`）跨 `.await` 持有**！
  - 正确做法：先在短临界区从树注册表克隆 `Arc<SessionLoop>` 并释放锁，再 `loop_.truncate_turn(&turn_id).await`；
  - 其余同步命令（`SendInput` / `CancelTurn` / `RespondPermission` / `RespondAsk` / `DismissAsk` / `ReloadConfig`）仍保持无阻塞亚微秒持锁。

### 2.2 `QaqhService::delete_session` 拆锁屏障设计（防并发写撕裂！）
旧代码在 `with_tree` 锁里调用 `block_on_host(owner.flush())`。拆掉 `block_on_host` 后必须保持同等屏障语义：
1. 锁内 `with_tree(&root, |registry| { registry.close(&root); ... })`：先关闭整棵活跃会话树（阻止新回合派发）+ 查 DB `session_tree(&root)` 得到 `tree_ids` + `exec_sessions().shutdown_session(id)` → **释放树锁**；
2. 锁外循环：`for id in &tree_ids { self.owners.get_or_create(id).flush().await.map_err(...)?; }`（保证该树所有在飞泵写入全部落盘完成）；
3. 再次短持树锁（或由单写者 DB 事务完成）：`delete_session_tree(&root)` + `registry.forget_sessions(&ids)`；
4. 锁外清理磁盘资源 `delete_session_resources(&id)` 与 `release_session_process_state(&id)`。

> **必须提供并发回归测试**：验证 `delete_session` 不会在 Tokio worker 上触发 `Cannot start a runtime from within a runtime`（旧实现若误落 worker 必 panic），且删除后会话行、已排入写入的残余资源和内存驻留均清零。

### 2.3 同步单测升级规则（零私建全局 Runtime！）
移除 `static FALLBACK` 后，以下原本在裸 `#[test]` 线程里运行的单测可能因为调用 `OwnerDirectory::get_or_create` / `RootDirectory::ensure_tree` / `QaqhService` 而报 `there is no reactor running`：
- `crates/qaqh-session/src/owner_tests.rs`、`tests/owner_thread_budget.rs`、`src/db/maintenance.rs`（如有）
- `crates/qaqh-runtime/src/registry/tests.rs`、`tests/*.rs`
- `crates/qaqh-agent-runtime/src/session_loop_tests.rs`

**唯一允许的处理方式**：将对应单测改为 `#[tokio::test]`（或 `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]`）；若是同步 CLI 入口确实不在 Tokio 内，按停机条件 3 在 `main` 入口显式建单次 `Runtime::new()`，**绝对禁止在任何库 crate 里偷建 `OnceLock<Runtime>` / `LazyLock<Runtime>`**。

### 2.4 锁与并发守卫红线（不可退化）
- `shell_lock_tests`（`qaqh-runtime`）：PTY 读/写不得被长持全局锁阻塞；
- `cross_root_isolation`（L-01 `< 20ms`）：Root A 树锁卡死 300ms 时，Root B 全部探针延迟必须 `< 20ms`（异步化后只应更稳，禁止退化）。

---

## 3. 小模型防歪红线

1. **严禁换名保留 `RealBackend::blocking`**：禁止把 `RealBackend::blocking` 改名为 `RealBackend::spawn_io` / `offload` 继续套在 `QaqhService` 外面！`QaqhService` 的核心会话/配置/账号/shell/activity 方法本身必须是原生 `pub async fn`（或纯内存零阻塞 sync fn）。
2. **严禁在 `async fn` 中持 `std::sync::MutexGuard` / `RwLockGuard` 跨 `.await`**（编译器大多会拦，但显式自查可防假 `Send` 问题和死锁）。
3. **严禁在 `QaqhService` 外围以外偷塞 `tokio::runtime::Runtime::new()` 到库函数里**：仅 `qaqh-daemon/src/main.rs` 顶层 CLI 入口与测试允许建 `Runtime`。
4. **严禁顺手改 `qaqh-client/src/discovery.rs`** 或 **`qaqh-core-vocab` / `qaqh-ringing-v3`**。
5. **保持 `qaqh-runtime/src/service.rs` 净行数不增**（优先继续减负，新增异步辅助方法落入已有域模块 `service/{accounts,providers,goal,session_ops,config_ops}`）。
6. **严禁给 `qaqh-tool-core/Cargo.toml` 留下无用的 `tokio` `rt-multi-thread` feature**：删掉 `async_rt.rs` 后同步核对 `qaqh-tool-core/Cargo.toml` 是否还需 `tokio` 的多余 feature（只留真实使用的 `sync` 等最小集）。

---

## 4. 允许修改白名单

- 物理删除：`crates/qaqh-tool-core/src/async_rt.rs`
- `crates/qaqh-tool-core/{Cargo.toml, src/lib.rs}`
- `crates/qaqh-workspace/src/lib.rs`（仅移除 `pub use qaqh_tool_core::async_rt;`）
- `crates/qaqh-session/{src/owner/**, src/owner_tests.rs, tests/**}`
- `crates/qaqh-mcp/{src/{bridge.rs, connection.rs, manager.rs, lib.rs}, tests/prompts.rs}`
- `crates/qaqh-agent-runtime/src/{ports.rs, session_loop.rs, session_loop_tests.rs}`
- `crates/qaqh-runtime/{src/**, tests/**}`
- `crates/qaqh-daemon/src/{server.rs, v3_bridge/**}`
- `Cargo.lock`（若 `qaqh-tool-core` 精简 tokio features 引起变动）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P6-3` 台账行）

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 物理清零与禁词扫描
test ! -e crates/qaqh-tool-core/src/async_rt.rs
! rg -n 'RealBackend::blocking|block_on_host|fallback_runtime|static FALLBACK|qaqh_tool_core::async_rt|qaqh_workspace::async_rt|get_prompt_blocking' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
# 防偷建库级全局 Runtime（排除 qaqh-client/src/discovery.rs 与测试）
! rg -n 'OnceLock<.*Runtime|LazyLock<.*Runtime' \
  crates/ --glob '!crates/qaqh-client/src/discovery.rs' --glob '!crates/qaqh-ffi/**'

# 2. V3 协议零改动
test -z "$(git diff main..HEAD -- crates/qaqh-core-vocab crates/qaqh-ringing-v3)"

# 3. 零告警与全套并发/延迟/行为测试
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-tool-core -p qaqh-session -p qaqh-mcp --lib
cargo test --locked -j2 -p qaqh-mcp --test prompts
cargo test --locked -j2 -p qaqh-agent-runtime --lib
cargo test --locked -j2 -p qaqh-runtime
cargo test --locked -j2 -p qaqh-runtime --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 4. 主仓干净
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```

---

## 6. Reviewer 速审卡片（低成本验收）

1. 检查 `rg -n 'spawn_blocking' crates/qaqh-daemon/src/v3_bridge/`：只允许出现在纯磁盘/FS/`git2`/marketplace 叶子处，绝不允许用于包住 `QaqhService` 异步逻辑或重造 `blocking` 包装器；
2. 人工精读 `QaqhService::delete_session`（~40 行）与 `root_actor.rs` `Truncate` 分支（~20 行），确认锁不跨 `.await` 且 flush 屏障完整；
3. 检查 `OnceLock<Runtime>` / `block_on_host` / `FALLBACK` 扫描为 0；
4. 复跑 `cross_root_isolation`（空载 `< 20ms`）、`shell_lock_tests` 与 `qaqh-daemon` 套件全绿。
