# SPEC: P7-0 — 拆除 `v3_bridge/projector.rs` 二道泵与 250ms SQLite 轮询，建立事件单总线

> **所属阶段**：`v4.13` 第 1 棒 · **前置要求**：`v4.12` 已合入 `main`（基线 `main @ 14ec6404`），新建平级 worktree `../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`） · **下游交付**：`P7-1`（清生产 `sleep` 轮询与 3s 巡检）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §五 `P7-0` · **架构 ADR**：[ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) §2.1

---

## 1. 勘察基线（`main @ 14ec6404` 实测）

1. **当前冗余链路**：
   - `SessionOwner`（`crates/qaqh-session/src/owner/`）已自带权威 `seq`、有界回放环与 `tokio::sync::broadcast` 流（`attach_after` / `replay_after` / `current_seq`）。
   - `crates/qaqh-daemon/src/v3_bridge/projector.rs`（148 行）对每个活跃会话起一条后台 tokio 任务，把 `SessionOwner` 的每条 `SessionEventFrame` 二次拷贝到 `SessionRuntime::bus`，并配了一条 `tokio::time::interval(250ms)` 定时在阻塞池查 SQLite `session_exists` 检测删除。
2. **所有现存引用点（全仓仅 5 处）**：
   - `crates/qaqh-daemon/src/v3_bridge/mod.rs`：`mod projector;`、`ProjectorTasks`、`projectors` 字段、`ensure_projector` / `ensure_projector_ready`；
   - `crates/qaqh-daemon/src/v3_bridge/session.rs`：L111–114（`Delete` 手工 `runtime.emit(SessionRemoved)` + `projector::notify_removed`）、L214–215（`Attach` 调 `ensure_projector_ready` 与 `since_seq > runtime.bus.last_seq()`）、L276（`SendPrompt` 调 `ensure_projector_ready`）；
   - `crates/qaqh-daemon/src/v3_bridge/session/commands.rs`：L65（`create` 调 `ensure_projector_ready`）；
   - `crates/qaqh-daemon/src/v3_bridge/streams.rs`：L42（`serve_session_events` 调 `ensure_projector_ready` 后转调 `v3_server::streams::session_events`）；
   - `crates/qaqh-daemon/src/v3_bridge/tests.rs`：L97、L122（旧测试直接调 `ensure_projector_ready`）。
3. **关键事实核实**：
   - `v3_bridge/session/views.rs` 的 `snapshot` 与 `page` 均直读 SQLite（`qaqh_session::db::view`），**不读** `SessionRuntime::timeline.pinned_compaction`；`projector.rs:144` 的 `runtime.compact(compact)` 已无生产读者。
   - `v3_server::streams::session_events` 与 `SessionRuntime::bus` 仍由 `SkeletonBackend` 与 `v3_server::invariants::guard_01..06`（三传输不变量矩阵）使用，**本切片不得破坏 `SkeletonBackend` 路径**。

---

## 2. 冻结目标架构

### 2.1 `SessionOwner` / `OwnerDirectory` 直接发射 `SessionRemoved`
- 在 `crates/qaqh-session/src/owner/directory.rs` 的 `OwnerDirectory::delete_session_tree` 中：
  - SQLite 删除树行成功后，遍历被删的 `ids`：若该 `id` 当前在 `self.owners` 中存在 `Arc<SessionOwner>`，先通过其调用 `owner.publish(SessionEvent::SessionRemoved { session_id })`（保证订阅方在 `< 50ms` 内直收终态事件），再将其从 `self.owners` 移除。
  - 若 `SessionId::new(id)` 失败（理论上不会发生），记 `log::warn!` 不静默吞掉。
- `crates/qaqh-daemon/src/v3_bridge/session.rs` 的 `SessionRequest::Delete` 只需完成 `service.delete_session(...).await` 与 `backend.state.remove_session(&session_id)`，不再需要 `projector::notify_removed` 或在桥层手工补发重复的 `SessionRemoved`（若未建立 `owner` 则 `delete_session` 阶段 `get_or_create` 已完成 flush 并建好 owner，确保事件必发）。

### 2.2 `RealBackend::serve_session_events` 直连 `SessionOwner` + 复用 `DeltaCoalescer`
- 在 `crates/qaqh-daemon/src/v3_bridge/streams.rs` 中，将 `RealBackend::serve_session_events` 改为直接驱动 `SessionOwner`：
  1. 鉴权仍经 `ensure_session_runtime(&session_id)` + `session.can_access(&identity.device)`；
  2. 取 `owner = self.service.owners().get_or_create(session_id.as_str())`；
  3. 游标语义逐项对齐 V3 协议：
     - 若 `since_seq == 0`：取实时水位 `attach_seq = owner.current_seq()`，调用 `owner.attach_after(attach_seq.checked_sub(1))`（或按现有首屏/订阅约定：仅回放 `since_seq` 之后帧；核对 `v3_bridge/regression_tests.rs` 中 `attach_session(&sid, 0)` 后发事件并收取的既有行为，**严禁改坏 `since_seq == 0` 语义**）；
     - 若 `since_seq > owner.current_seq()`：发送 `StreamAttach` + `SessionEvent::ResyncRequired { reason: ResyncReason::CursorGap, .. }` 或按 `SessionRequest::Attach` 返回 `StaleCursor`（与现 `v3_server/streams.rs` 保持一致）；
     - 若 `attach.replay.gap` 为真：发送 `StreamAttach` + `SessionEvent::ResyncRequired { reason: ResyncReason::CursorGap, .. }` 并结束流；
  4. 写入 `StreamAttach` 帧后，复用 `crate::v3_server::bus::DeltaCoalescer` 推送回放帧与实时帧（保留 `Replaceable` 增量合帧与 `Lagged` 后 `owner.replay_after(last_seq)` 补帧，若 `replay.gap` 则发 `ResyncRequired` 退出）；
  5. 当收到 `SessionEvent::SessionRemoved`（或 `broadcast` 通道关闭）时，写出该终态帧后体面退出流任务。
- `crates/qaqh-daemon/src/v3_bridge/session.rs` 的 `SessionRequest::Attach`：
  - 将 `since_seq > runtime.bus.last_seq()` 改为对照 `owner.current_seq()` 校验（`let owner = backend.service.owners().get_or_create(session_id.as_str()); if since_seq > owner.current_seq() { return Err(rpc(ErrorCode::StaleCursor, ...)); }`）。

### 2.3 物理删除目标
- **物理删除** `crates/qaqh-daemon/src/v3_bridge/projector.rs`；
- 从 `crates/qaqh-daemon/src/v3_bridge/mod.rs` 删除 `mod projector;`、`type ProjectorTask`、`struct ProjectorTasks`、`projectors` 字段、`ensure_projector`、`ensure_projector_ready`；
- 从 `v3_bridge/session.rs`、`v3_bridge/session/commands.rs`、`v3_bridge/streams.rs`、`v3_bridge/tests.rs` 移除全部 `ensure_projector_ready` / `projector::notify_removed` 调用。

---

## 3. 先立红灯反证测试（宪法 #12）

在 `crates/qaqh-daemon/src/v3_bridge/regression_tests.rs` 新增端到端测试 `deleted_session_delivers_session_removed_under_50ms_without_polling`：
1. 经真实 `V3Client::connect_local` + `RealBackend` 对持久化会话调用 `attach_session(&sid, 0)`；
2. 不经 `v3_bridge/session.rs` 手工补发，而是直接通过 `service.delete_session(sid.as_str()).await`（真实生产删除入口）删除会话；
3. 计时断言订阅端在 **`< 50ms`** 内收到 `SessionEvent::SessionRemoved { session_id == sid }`（旧实现中若不经 `v3_bridge` 手工 `runtime.emit`，全靠 `projector.rs` 250ms 轮询，平均 125ms、最坏 250ms 必红）。

---

## 4. 允许修改白名单

- 物理删除：`crates/qaqh-daemon/src/v3_bridge/projector.rs`
- `crates/qaqh-session/src/owner/{directory.rs, mod.rs, lifecycle.rs}`
- `crates/qaqh-daemon/src/v3_bridge/{mod.rs, session.rs, session/commands.rs, streams.rs, tests.rs, regression_tests.rs}`
- `crates/qaqh-daemon/src/v3_server/bus.rs`（仅当需调整 `DeltaCoalescer` 可见性为 `pub(crate)` 时）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P7-0` 台账行）

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

test ! -e crates/qaqh-daemon/src/v3_bridge/projector.rs
! rg -n 'ensure_projector|ProjectorTasks|notify_removed' crates/

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-session
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
