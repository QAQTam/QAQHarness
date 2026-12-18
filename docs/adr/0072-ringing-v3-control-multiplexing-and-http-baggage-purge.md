# ADR-0072: RingingV3 控制面全双工多路复用与 HTTP 时代包袱清剿

- **状态**: 已采纳（已实施）。Slice 1–5 全部落地：控制面多路复用、V2 回执清剿、`protocol_rev` 11 全局推送流、桥层并发化与异步防抖持久化、事件驱动同步、输入框同帧清空与时间线乐观气泡、被拒草稿恢复、设置开关同帧乐观与失败回滚、TUI 对齐；自动化反证全部通过。仅「真机桌面体感人工验收」未执行，见文末。
- **日期**: 2026-12-20
- **目标版本**: `27.0.0-beta.3`（`protocol_rev` 10 → 11）
- **来源**: 全链路 HTTP 时代历史包袱审计（`protocol_rev = 10` 实码核验）

## 背景

底层 `UnixStream + yamux + postcard` 单次裸 RTT < 0.5 ms，但桌面端频繁出现 2–5 秒体感延迟。根因为 RingingV3 换掉了传输外壳却完整继承 V2 HTTP/REST 时代包袱：

1. **单车道串行控制面**：客户端 `Mutex<stream>` 锁住读写（全进程同刻最多 1 个 RPC 在飞）；服务端单流串行 `read→exec→write`；桥层顺序 `await` 每个请求；公网 `DsBalance`/ACP 探活/MCP 探活等慢调用堵死本地独木桥。
2. **V2 `Idempotency-Key` 残留**：所有（含纯只读）`ControlRequest` 都被无差别执行 `lookup` + `reserve` + 业务 + `persist` + 回读校验，每一步都伴随 `PRAGMA synchronous = FULL` 的 SQLite 写事务与全表过期清理；回执体经 V2 `SyncCommandResult` + `serde_json::Value` 序列化。
3. **HTTP REST 轮询综合征**：桥层 5s 名册轮询；工具页每 5s 扫全盘 Skills；任意工具更新都发 `GetTodos`；切会话重复拉两遍 `GetTodos`；团队页/MCP 6s 轮询。
4. **HTTP 204 空回执 + 级联 GET**：`PatchFull` 写完配置回读后又扔掉，只回 `Stored`，前端盲发 3 个串行 GET；`PatchSettings` 只回 `Ack`，前端 `settings_pending` 只能等 5s 轮询解锁。
5. **UI 主线程同步 fsync**：`persist::load()` 内无条件 `save()`；`persist_draft` 每次读→改→`sync_all` 写整份 `workbench.json`；发消息在途 3 次同步 fsync。

## 决策

### 1. 控制面全双工多路复用（无兼容层）

- `qaqh-client`：握手后 `tokio::io::split`；独立 writer 任务发 `ControlCall`，独立 reader 任务按 `command_id` 派发到 `HashMap<command_id, oneshot>`；EOF/写失败按 `LinkFailure` 统一唤醒所有在飞调用（映射为 `ClientError::Transport`，TUI/CLI 的断线判定不变）。`V3Client` 以 `&self` 支持 `Arc` 跨任务共享（`BlobInbox` 用互斥槽位换取 `Sync`）。
- `v3_server`：`serve_control` 拆读写半流；writer 任务复用 `FrameBuffer` 顺序写回执（`StopAck{accepted:true}` flush 后再触发停机），reader 循环经 `Semaphore(MAX_INFLIGHT_CONTROL_CALLS=64)` 并发 `spawn` `execute`。
- **写/读编译期穷尽分类**：`qaqh-protocol` 为 `ControlRequest` 各域枚举实现无通配符 `is_mutating()`；`SessionRequest::Attach` 归类只读（订阅登记，重连必须新鲜执行）。

### 2. 幂等回执收缩与 V2 残留物理清剿

- **只读查询**：直接 `dispatch`，零 `command_receipts` 读写。
- **写命令**：保留内存 + SQLite durable 幂等回执（ADR-0042 断联重放不变量），但：
  - 物理删除 `SyncCommandResult` / `CommandReceiptDetail` / `CommandReceiptResult` / `v2_status_for_session` / `serde_json::Value` 持久化与冗余回读校验；
  - 合并 `lookup + reserve` 为单事务原子 `PendingCommandStore::admit`；
  - 终态回执以 `postcard` 字节写入既有 `sync_result_json` 列（BLOB），落盘校验改为 `UPDATE changed == 1`（Fail-Closed，缺行报错）；
  - 过期清理改为每 64 次受理写摊销（`PRUNE_EVERY_WRITES`），并补建 `idx_command_receipts_accepted_at` 索引（`SCHEMA_VERSION` 不变，仅增量幂等索引）。

### 3. `protocol_rev` 10 → 11：全局推送流与直返权威视图

- 新增 `StreamKind::DaemonEvents`、`DaemonEventFrame`、`DaemonEvent::{SessionUpserted, SessionRemoved, SessionActivityChanged, WorkspacesChanged, ConfigChanged, ProvidersChanged, McpStatusChanged}`；`ServerState` 持有 `broadcast` 广播源，`serve_daemon_events` 按 `ConnectionIdentity` Fail-Closed 过滤（Owner 全量；Device 仅授权会话，管理面事件不可见；广播滞后直接断流待重连重同步）。
- `SessionEvent::TodosUpdated`（`Box<TodoListSnapshot>`）：`QaqhService::mutate_todo/save_todo` 落库后广播权威快照。
- `qaqh-session` 新增全局 `SessionEventSink` 槽位（`OwnerDirectory::set_event_sink`，`SessionOwner`/`OwnerPump` 共持）：`SessionMetaChanged`/`ActivityChanged`/`SessionRemoved` 由 `RealBackend` 投影为 `DaemonEvent`（含 AI `set_title`）。
- 写操作直返权威视图：`SessionRequest::{Rename, Archive, Unarchive, PatchSettings, SetToolMode}` → `SessionResponse::Summary`；`ConfigRequest::PatchFull` → `ConfigResponse::FullDocument`；Provider 写口与 `SetDefaultModel` → `ConfigResponse::Providers`。`Config::Set/Reload` 仍回 `Stored/Reloaded` 并广播 `ConfigChanged`。

### 4. 桥层并发化与异步防抖持久化

- 物理删除 `ROSTER_PERIOD`（5s 轮询）；建连后先订阅 `DaemonEvents` 再一次性拉权威名册（`Session::List` + `Workspace::List`）。
- `V3Client` 升格 `Arc`，`handle_request` 全量 `tokio::spawn`（Shell 任务表改 `tokio::sync::Mutex`），`sync_and_attach_events` 不再等待 `fetch_session_aux`（后台并发）；连接丢失由内部 `BridgeSignal::ConnectionLost` 立即触发重连。
- `qaqh-gpui-session::persist`：`load()` 去掉无条件 `save()`；新增 `persist_writer` 单写线程后台合并防抖（150ms）+ 关窗 `flush()` 同步兜底；`persist_draft` 改为内存影子状态合并（主线程零磁盘读）。

### 5. 桌面端事件驱动同步与 TUI 对齐

- 新增 `daemon_sync.rs`：消费 `DaemonEvent` 原地 upsert 侧栏/摘要/会话 store；物理删除 5s 误触发 `refresh_skills`、任意 `ToolCallUpdated` 的 `GetTodos`、`Snapshot` 后的重复 `GetTodos`、`poll_mcp`、`poll_team_page` 与 2s 定时 `persist`。
- 公网 `DsBalance/DsBonuses` 改为打开接入/账号页时按需拉取（建连 `refresh_accounts` 不再触发公网请求）。
- 侧栏重命名/归档/删除同帧乐观更新；任何会话写失败重取权威名册回滚。
- **发送同帧清空 + 乐观气泡 + 被拒恢复**：`composer_send` 携带 `&mut Window`（`ComposerDock` 订阅改 `subscribe_in` + `defer_in`），发送同帧清空输入框；新增 `optimistic.rs` 在时间线投影尾部追加 `TimelineItem::Optimistic` 用户气泡，权威用户块/轮次到达（`pending_send` 结清）即消散；命令被拒经 `restore_outbox` 原样回填文本/图片/附件并提示「已恢复为草稿」。
- **设置开关同帧乐观 + 失败回滚**：新增 `config_optimistic.rs`（`config_optimistic::save` → `validate` + 同帧投影到 `DaemonStore::config` + 唯一 `PatchFull`）；权威 `FullDocument` 覆盖并清标记，写失败仅在确有乐观投影时重取一次 `LoadFull` 回滚（防 LoadFull 自身失败形成重取环）。
- TUI：`patch_full` 直接消费 `ConfigResponse::FullDocument`（删除回读 `load_config_dto`）；`catalog_write` 直接消费 `ConfigResponse::Providers` 并解析目录（不再二次 `ListProviders` 与 `LoadFull`）；`ActionResult::ConfigWrite.result` 改为 `Result<Option<ConfigDto>, String>`。

## 被否决方案

- **保留全局串行控制面、只加"慢请求旁路"**：等于给 HTTP/1.1 队头阻塞贴胶布，探活/余额/ACP 之外仍会被任意长请求堵死；且与 ADR-0042 多路复用传输层矛盾。否决。
- **写命令也跳过持久回执**：违反 ADR-0042「断联不杀进程与幂等回执」不变量（断连重放会二次执行 Create/SendPrompt 等副作用）。否决。
- **把回执结果改为 `serde_json::Value` 或新增兼容列**：违反宪法第 6 条依赖级封杀 `serde_json::Value`。否决。
- **升 `SCHEMA_VERSION` 做列改名/迁移**：违反协议与存储换代物理隔离；改用既有列存 `postcard` 字节 + 仅增量幂等索引。否决。
- **`SessionRequest::Attach` 归写命令**：重连重放会命中旧回执跳过订阅登记，且每次切会话多一次 SQLite fsync。否决。
- **给 `DaemonEvents` 做带历史回放的全局 seq 环**：前端建连后本就要拉权威名册，订阅起点之后的实时事件 + 名册幂等 upsert 已足够；全局历史环徒增内存与游标协议面。否决。

## 验证（实测输出）

- `cargo test -p qaqh-protocol -p qaqh-client -p qaqh-session --lib`（core workspace）：exit 0（protocol 39 + 6、client 32、session 49 passed；含 `control_mux_serves_concurrent_calls_without_head_of_line_blocking` 与 `PROTOCOL_REV == 11`）。
- `cargo test -p qaqh-core --lib -- --test-threads=1`：**173 passed / 0 failed**，含：
  - `readonly_queries_skip_receipts_and_daemon_events_push_write_results`（只读零回执、写直返 Summary、DaemonEvents < 500ms 推达）；
  - `consecutive_patch_settings_each_return_authoritative_summary`（连续两次 PatchSettings 均直返 Summary 且修订号递增、两次回执）；
  - `daemon_events_are_scoped_to_device_authorized_sessions`（配对设备只收已授权会话，管理面事件/未授权会话零泄漏）；
  - `control_reader_dispatches_slow_read_request_without_head_of_line_blocking`（400ms 慢只读在飞时 Health < 150ms 且慢请求仍未完成）；
  - 迁移后的 `ringing_state::pending_store` 边界测试与 18 项 v3 不变量矩阵（含 iroh，全绿）。
- `CARGO_BUILD_WARNINGS=deny cargo check --manifest-path core/Cargo.toml --workspace --lib --bins -j2`：Finished 绿。
- `cargo test --manifest-path desktop/Cargo.toml -p qaqh-gpui-wire -p qaqh-gpui-session -p qaqh-gpui-shell -j2`：wire 3 passed、session **66 passed**、shell **15 passed**；新增反证：
  - `optimistic::tests::send_clears_composer_same_frame_and_shows_optimistic_bubble`
  - `optimistic::tests::authoritative_user_block_clears_optimistic_bubble`
  - `optimistic::tests::rejected_command_restores_draft_and_drops_optimistic_bubble`
  - `persist_writer::tests::debounce_coalesces_rapid_saves_into_final_snapshot` / `draft_updates_merge_into_shadow_and_survive_reload` / `load_seeds_missing_file_and_flushes_default` / `flush_propagates_last_disk_error`
  - `daemon_sync::tests::summary_response_unlocks_pending_settings_and_updates_sidebar` / `daemon_events_sync_roster_and_gate_management_refreshes` / `session_removed_drops_roster_row_and_clears_current` / `rejected_command_restores_pending_message_to_composer` / `config_write_is_optimistic_and_rolls_back_on_error`
  - `config_optimistic::tests::*`（补丁投影与越权档位拒绝）。
- `CARGO_BUILD_WARNINGS=deny cargo check --manifest-path desktop/Cargo.toml --workspace --lib --bins -j2`：Finished 绿；`-p qaqh-gpui --features acceptance --bins` 亦绿。
- `cargo check --manifest-path tui/Cargo.toml --locked` 绿；`cargo test --manifest-path tui/Cargo.toml --locked`：**374 passed**。
- 清剿红线：`rg -n 'ROSTER_PERIOD|v2_status_for_session|SyncCommandResult' core/ desktop/ tui/` → 0 命中。
- 附带观测（非本切片改动范围）：`cargo test -p qaqh-engine --lib` 179 passed / 3 failed，失败均位于未改动测试文件（`session_loop_tests.rs` 两项、`tool_job.rs` 一项），未与基线比对。

## 剩余未验范围（诚实声明）

- **真机桌面体感验收清单**（回车 1 帧清屏、公网不卡本地、设置连续拨动无回弹、侧栏 < 50ms）：待人工在桌面真机执行；自动化 headless 反证已覆盖行为语义但不等同真机体感。
- 真机跨端（配对设备移动端 UI）事件驱动同步未做真机验收（服务端作用域隔离已由自动化反证覆盖）。
