# SPEC: M0 — 后端 P0 止血：终态秒释 `/dev/ptmx` 与 `Capture`、单总线字节帽、默认空闲卸载与消灭无界 `InMemoryBlobStore`

> **所属阶段**：原 `v4.13.1` 第 1 棒，**经所有者于 2026-12-01 拍板并入 `v4.15` Phase A 第 1 棒（后端）** · **前置要求**：`v4.14`（`a0ec8f0e`）已合入 `main` 且主仓干净；从 `main` 新建平级 worktree `../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`） · **下游交付**：[M1](M1-allocator-runtime-threads-and-sqlite.spec.md)（`mimalloc` + 线程/SQLite 收敛）→ [L0](../v4.15/L0-qaqh-llm-single-message-model.spec.md) → [P9-0..P9-3](../v4.15/P9-0-hs01-static-gate-and-ci.spec.md)
> **`v4.15` 总控蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **专题蓝图**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **架构 ADR**：[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) §2.2
> *(2026-12-01 路径同步：本文全部 crate 路径已按 `v4.14` 合并后真值更新：`qaqh-process-tools → qaqh-tools/src/process`、`qaqh-runtime → qaqh-engine`、`qaqh-profile → qaqh-config/src/profile`。)*

---

## 1. 勘察基线（实测痛点与源码锚点）

1. **124 个 `/dev/ptmx` FD 与数十 MiB 僵尸 `Capture` 滞留**：
   - `crates/qaqh-tools/src/process/exec_session/manager.rs:22`：`TERMINAL_RETENTION = 600s`（10 分钟）；
   - `manager.rs`：`ManagedSession` 持有 `writer: Arc<Mutex<Box<dyn Write + Send>>>` 与 `process: Mutex<ProcessControl>`；
   - `manager.rs`：`finalize_session` 在 `publisher.finish(...)` 落盘后从未关闭/释放 `writer`、`process` 与 `core.capture`（`capture.rs` 单条上限 `1.27 MiB`）。
2. **`SessionOwner` 单总线双份拷贝与 `serde_json` 堆抖动**：
   - `crates/qaqh-session/src/owner/mod.rs:22` & `lifecycle.rs`：`EVENT_CHANNEL_CAPACITY = 1024`，`broadcast::Sender<SessionEventFrame>` 按值拷贝帧且无字节上限；
   - `crates/qaqh-session/src/replay_ring.rs:10,35,39`：`REPLAY_BYTE_CAP = 4 MiB`，且 `event_heap_bytes` 对 `ToolCallUpdated` / `TimelineAppended` 每次推入和淘汰都调用 `serde_json::to_string` 仅作长度估算。
3. **空闲会话永不卸载 + 残留壳不回收**：
   - `crates/qaqh-config/src/config.rs:451`：`session_idle_unload_secs = 0`（默认关闭）；
   - `crates/qaqh-daemon/src/v3_bridge/mod.rs:79,102`：`sync_sessions` 启动即向 `ServerState.sessions` 急切注册全表 `SessionRuntime`（每个自带 `EventBus`）；
   - `crates/qaqh-engine/src/actors/directory_sweeps.rs:225-232`：`unload_idle_sessions` 仅卸载 `AgentRegistry.instances` 与 `owners.take_session`，未清理空 `RootDirectory.roots` 槽位，也未触发 `ServerState` 壳清理；
   - `crates/qaqh-engine/src/service.rs:239-252`：`release_freed_heap_memory()` 仅在 `!unloaded.is_empty()` 时运行。
4. **两个内存 Blob 黑洞**：
   - `crates/qaqh-engine/src/tool_hosts.rs:41` → `crates/qaqh-mcp/src/gateway.rs:506-507` → `crates/qaqh-tool-core/src/v2/artifact.rs:42`：生产态 `McpCallTool` 绑定无界 `InMemoryBlobStore`（`HashMap` 永不淘汰）；
   - `crates/qaqh-daemon/src/v3_server/blob_store.rs:10`：`MAX_BLOB_STORE_BYTES = 256 MiB`。

---

## 2. 冻结目标架构（每条皆为硬不变量）

### 2.1 `ExecSessionManager` 终态立即释放 FD 与 `Capture`
- 将 `ManagedSession.writer` 改为 `Arc<Mutex<Option<Box<dyn Write + Send>>>>`（写入前取 `Option::as_mut()`，已关闭则返回明确终态错误）；为 `ProcessControl` 增加 `Closed` 变体（所有控制方法遇 `Closed` 返回已完成/无进程错误）。
- 在 `crates/qaqh-tools/src/process/exec_session/capture.rs` 新增 `pub fn release_after_finalize(&mut self)`：清空 `head`、`tail`、`model_pending`、`decoders` 并调用 `shrink_to_fit()`，将 `preview` 截断或清空释放堆容（终态摘要已由 `view` 持久化）。
- 在 `finalize_session` 中完成 `session.publisher.finish(view, transcript, truncated)` 之后**立即**：
  1. 置空 `*session.writer.lock() = None`；
  2. 置空 `*session.process.lock() = ProcessControl::Closed`；
  3. 在 `core` 锁内调用 `core.capture.release_after_finalize()`。
- 将 `TERMINAL_RETENTION` 从 `Duration::from_secs(10 * 60)` 收紧为 **`Duration::from_secs(60)`**。
- **上帝文件纪律**：`manager.rs` 已 `> 1,000` 行，辅助释放逻辑放入 `capture.rs` 或独立子模块，`manager.rs` 净行数只减不增（或增量 `<= 10` 行薄接线）。

### 2.2 `SessionOwner` 单总线 `Arc` 共享与零分配字节帽
- `EVENT_CHANNEL_CAPACITY` 收紧为 **`256`**；`SessionOwner.events` 与 `ReplayRing` 统一承载 **`Arc<SessionEventFrame>`**（若改动涉及 `v3_bridge/streams.rs` 或单测接收端，一并对齐解引用，零转换层）。
- `crates/qaqh-session/src/replay_ring.rs`：
  - `REPLAY_BYTE_CAP` 收紧为 **`2 * 1024 * 1024`（2 MiB）**；
  - 彻底删除 `event_heap_bytes` 中的 `serde_json::to_string` 调用，拆到轻量独立估算函数（直接累加 `BlockView` / `ToolCallView` / `ExecSessionSnapshot` / `ContentRef` 等字段长度，零堆分配，且不依赖 `serde_json`）。
  - 淘汰条目后若 `ring.frames.capacity() > REPLAY_FRAME_CAP * 2`，执行 `shrink_to(REPLAY_FRAME_CAP)`。

### 2.3 默认开启空闲卸载与全链清理闭环
- `crates/qaqh-config/src/config.rs`：`Config::default().session_idle_unload_secs` 由 `0` 改为 **`300`**（保留用户显式写 `0` 可关闭的配置语义；核对既有配置单测如 `config_single_writer` / `dto.rs` 并按新默认值诚实更新）。
- `crates/qaqh-engine/src/actors/directory_sweeps.rs`：
  - `unload_idle_sessions` 完成树内 `guard.unload_idle_sessions(idle_secs)` 后，检查该 `RootHandle` 对应 `AgentRegistry.instances.is_empty()` 且无在飞子任务时，发送 `RootMsg::Shutdown` 并从 `RootDirectory.roots` 物理移除该空根条目（同时确保卸载 `SessionOwner` 时仅在 `owner.subscriber_count() == 0` 才移除，避免踢掉正在观看的在线前端！若仍有订阅者，待下次失联/退订后再回收）。
- `crates/qaqh-daemon/src/v3_bridge/mod.rs`：
  - 审查 `sync_sessions()`：生产路径不再于启动时为 DB 内所有历史会话急切分配 `SessionRuntime`（含 `EventBus::with_capacity(4096)`）；改为 `ensure_session_runtime` 按需查库/校验设备归属后惰性注册，并在空闲卸载回调或会话删除时从 `ServerState.sessions` 移除。
  - 若 `v3_bridge` 在 `P7-0` 后仍保留 `ServerState.sessions` 仅作权限与附着登记，则生产态 `SessionRuntime` 应避免预分配 `4096` 容量的 `EventBus`（将 `VecDeque::with_capacity(ring_capacity)` 改为按需增长 `VecDeque::new()`，不破坏 `SkeletonBackend` 守卫）。

### 2.4 消灭生产态无界 `InMemoryBlobStore` 与收紧 `BlobStore`
- 在 `crates/qaqh-engine/src/tool_hosts.rs`：为 `McpCallTool` 提供基于 `RingingHub` / SQLite `session_contents`（或受控临时磁盘目录 + 内容寻址 sha256）的有界 `ArtifactBlobStore` 实现（单次外置直落盘/库，内存只持 `ContentRef2::Blob { hash, len }`，零常驻堆累积）。
- 在 `crates/qaqh-mcp/src/gateway.rs`：删除无上限的 `default_blob_store()` 生产调用（仅保留给 `#[cfg(test)]` 或改为接受必传 `Arc<dyn ArtifactBlobStore>`），防止未来再次误接 `InMemoryBlobStore`。
- 在 `crates/qaqh-daemon/src/v3_server/blob_store.rs:10`：将 `MAX_BLOB_STORE_BYTES` 由 `256 * 1024 * 1024` 收紧为 **`16 * 1024 * 1024`（16 MiB）**（核对 `v3_server/invariants/` 单测均小于 16 MiB）。

---

## 3. 先立红灯反证测试（宪法 #12）

在修改生产代码前，先编写以下 4 项红灯测试并观察失败：
1. **`exec_finalize_immediately_releases_pty_fds_and_capture_memory`**（`crates/qaqh-tools/src/process/exec_session/manager.rs` 测试模块，Unix）：
   - 连续运行 20 次短命 PTY 命令（`tty = true`）并等待全部终态完成（**不等待 10 分钟 `reap_expired`**）；
   - 统计 `/proc/self/fd` 指向 `/dev/ptmx` 的增量（Linux）以及 `ManagedSession` 残余 `capture` 字节数；
   - 断言：终态后新增 `/dev/ptmx` FD **`== 0`**，残余 `capture` 内部缓冲字节 **`== 0`**（旧实现为 40 个 ptmx + 非零 capture，必红）。
2. **`replay_ring_caps_bytes_at_2mib_without_json_serialization`**（`crates/qaqh-session/src/replay_ring.rs` 测试模块）：
   - 连续推入 200 个 32 KiB `ToolCallUpdated` / `TimelineAppended` 帧；
   - 断言驻留字节 `<= 2 MiB` 且不触发 OOM/慢路径。
3. **`idle_unload_evicts_empty_root_actor_and_preserves_subscribed_owner`**（`crates/qaqh-engine/src/registry/tests.rs`）：
   - 断言空树会话空闲超时后 `RootDirectory` 活跃根数归零、无订阅者 `SessionOwner` 释放；若某会话仍有活跃订阅者，不误杀订阅流，待退订后下轮 sweep 回收。
4. **`mcp_gateway_production_tool_host_does_not_use_unbounded_in_memory_blob_store`**（`crates/qaqh-engine` 单测 + 静态检查）：
   - 连续通过 `McpCallTool` 外置大载荷（例如 32 次 × 1 MiB），验证内存驻留不线性累加（旧 `InMemoryBlobStore` 会累计 32 MiB，必红）。

---

## 4. 允许修改白名单

- `crates/qaqh-tools/src/process/exec_session/{manager.rs, capture.rs}`（及新增独立小文件若需保持 `manager.rs` 净减）
- `crates/qaqh-session/src/{replay_ring.rs, owner/mod.rs, owner/lifecycle.rs, owner/events.rs, owner/directory.rs}`
- `crates/qaqh-config/src/{config.rs, dto.rs, profile/dto.rs}`（及 `crates/qaqh-config/tests/` 受默认值变更影响的既有单测）
- `crates/qaqh-engine/src/{tool_hosts.rs, service.rs, actors/directory.rs, actors/directory_sweeps.rs, registry/lifecycle.rs, registry/tests.rs}`（及新增磁盘/DB `ArtifactBlobStore` 适配器小文件）
- `crates/qaqh-mcp/src/{gateway.rs, lib.rs}`
- `crates/qaqh-daemon/src/v3_bridge/{mod.rs, streams.rs, session.rs}`、`crates/qaqh-daemon/src/v3_server/{blob_store.rs, bus.rs, state.rs}`
- 台账回填：`docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md`（§五 `M0` 行）与 `docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md`（§五 `M0` 行）

---

## 5. 越界停机条件

1. 发现 `v4.14` 尚未合入 `main`（或 `crates/qaqh-daemon/src/v3_bridge/projector.rs` 仍存在）→ **立即停机**。
2. 任何改动导致 `v3_server::invariants::guard_01..06` 任一用例失败或需要修改 V3 线缆结构/`protocol_rev` → **立即停机**。
3. 发现 `manager.rs` 净行数增加 `> 10` 行 → 必须抽子模块消化，禁止堆入上帝文件。

---

## 6. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 静态禁令：replay_ring 不再调 serde_json；tool_hosts 不再接无界 InMemoryBlobStore；BlobStore <= 16MiB
! rg -n 'serde_json' crates/qaqh-session/src/replay_ring.rs
! rg -n 'default_blob_store|InMemoryBlobStore' crates/qaqh-engine/src/tool_hosts.rs
rg -n 'const MAX_BLOB_STORE_BYTES: usize = 16 \* 1024 \* 1024;' crates/qaqh-daemon/src/v3_server/blob_store.rs

# 2. 编译与零告警
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

# 3. 定向回归 + 红→绿反证
cargo test --locked -j2 -p qaqh-tools -p qaqh-session -p qaqh-config -p qaqh-mcp -p qaqh-engine
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 4. 主仓干净确认
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
