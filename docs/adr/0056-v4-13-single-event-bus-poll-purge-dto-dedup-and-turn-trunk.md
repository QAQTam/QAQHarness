# ADR-0056: `v4.13` 拆二道泵、清生产轮询、多胞胎 DTO 归一与 Loop 树干剥权（`turn_engine/`）

状态: `已采纳并实施（v4.13 P7-0..P7-4）` · 2026-11-30 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、6、8、10、12、13、14 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0049](0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[ADR-0053](0053-agent-teammate-peer-model.md)、[ADR-0054](0054-v4-12-async-service-and-v2-ghost-demolition.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md)、[V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) §五 · **决策人：仓库所有者**

> 一句话：在 `v4.12` 纯异步服务化 + 注释清剿基线（`main @ 14ec6404`）上，通过 `P7-0`–`P7-4` 五个受控切片完成**第二刀历史包袱卸载**：① 物理删除 `v3_bridge/projector.rs` 二道泵与 250ms SQLite 轮询，建立 `SessionOwner → V3Stream` 事件单总线；② 清剿生产路径的 `std::thread::sleep` 轮询与 `server.rs` 3s 僵尸回执巡检，对 OS 必然轮询建立机器可验的 `// ALLOW-POLL:` 登记豁免；③ 收敛全仓残存 7 组多胞胎 DTO 为单源定义并物理删除 0 生产调用者的 `ModelToolPlan` / `native-tool-plan`；④ 将 `qaqh-agent-runtime` 9,018 行生产代码中的纯 Loop 调度树干隔离锁死进 `turn_engine/`（`<= 1,500` 生产行、单文件 `< 450` 行、核心结构体 `<= 8` 字段、零具体工具名），同时为 `27.0.0-alpha.1`（ADR-0053）预留 `InteractionBroker`（任意 `SessionId` 对称）与 `HandoffSuccessorHook` 接缝。

---

## 一、背景（2026-11-30 `main @ 14ec6404` 实码核验）

经 `v4.12` 收官与 `ADR-0055` 全仓注释清剿后，对照实码核验出四类剩余病灶（并订正了初版蓝图中已被前置版本提前解决的旧条目）：

1. **二道贩子泵与 250ms SQLite 轮询（`v3_bridge/projector.rs`，148 行）**：
   - `SessionOwner` 本身已具备单调 `seq`、有界回放环与 broadcast 流；但 `v3_bridge/projector.rs` 仍为每个会话常驻一条后台 tokio 任务，把 `owner.attach_after(...)` 逐帧搬运进 `SessionRuntime::bus`（第二条内存总线），并每 `250ms` 经 `spawn_blocking` 轮询 SQLite `session_exists` 检测删会话；
   - `v3_bridge/session/views.rs` 的快照与分页早已直读 SQLite（不读 `SessionRuntime::timeline`），`projector.rs` 中 `runtime.compact(compact)` 在生产路径已无有效读者，仅剩 `session.rs:215` 读 `runtime.bus.last_seq()` 与 `streams.rs:42` 依赖 `ensure_projector_ready`。
2. **生产路径 `thread::sleep` 轮询与 3s 僵尸回执巡检**：
   - **实码订正**：`crates/qaqh-session/src/db/read_pool.rs` 早已使用 `Condvar`（`released.notify_one()`），其 100ms / 40ms `sleep` 均在 `#[cfg(test)]` 单测中；`pairing.rs:98` 与 `tool_api/context.rs:302` 亦为测试代码；
   - **真实生产待清项**：
     - `crates/qaqh-daemon/src/server.rs:123-147`：每 3s 锁一次 `Arc<Mutex<PendingCommandStore>>` 的 `warn_stale_running` 巡检任务；
     - `crates/qaqh-oauth-core/src/loopback.rs:115`（`ACCEPT_POLL = 20ms` 同步 accept 轮询）；
     - `crates/qaqh-runtime/src/shell/mod.rs:453`（`SHELL_EXIT_POLL = 100ms`）；
     - `crates/qaqh-runtime/src/registry/mod.rs:156`（`PROBE_POLL = 10ms`）；
     - `crates/qaqh-dsaccount/src/manager.rs:447`（后台撤销重试 `sleep`）；
      - `crates/qaqh-process-tools/`（盘点 14 处 OS/PTY/Pipe/资源护栏等待；P7-1 实施后实登记 **16** 处，见 §五.1）与 `crates/sbx-cli/src/win.rs:833`（Win32 等待）——需逐一复核，能改事件驱动则改，确属 OS 级必然轮询的须显式登记 `// ALLOW-POLL: <原因>`。
3. **残存 7 组多胞胎 DTO 与 0 生产调用者的 `ModelToolPlan`**：
   - **实码订正**：`TodoItemView`（v4.11 D1-1）、`GoalStatus` / `PermissionGrantScope`（v4.12 P6-2）、`ExecSessionState`（v4.10）已达 `count == 1`；
   - **真实残存重复（7 组）**：
     - `TodoListSnapshot`（2 处：`qaqh-core-vocab` 零调用者残壳 vs `qaqh-ringing-v3/src/team.rs` 真实线缆视图）；
     - `InputPurpose`（2 处：`qaqh-core-vocab` 零调用者 2 变体残壳 vs `qaqh-ringing-v3/src/session.rs` 4 变体权威定义）；
     - `WorktreeView`（3 处：`qaqh-core-vocab` 零调用者残壳 vs `qaqh-ringing-v3/src/control.rs` 线缆视图 vs `qaqh-gitx/src/wire.rs` 工具管理记录）；
     - `InterAgentEnvelope`（2 处：`qaqh-core-vocab` 零调用者 3 字段残壳 vs `qaqh-agent-runtime/src/session_input.rs` 10 字段运行态信封）；
     - `InterAgentDelivery`（2 处：`qaqh-subagent/src/host.rs` 与 `qaqh-agent-runtime/src/session_input.rs` 完全同构 5 变体枚举）；
     - `UsageInfo`（2 处：`qaqh-core-vocab` 规范统计 vs `qaqh-types/src/api_types.rs` LLM 原始响应统计）；
     - `ToolError`（3 处：`qaqh-tool-core/src/tool_api/error.rs` 权威结构 vs `qaqh-workspace/src/lib.rs` 执行枚举 vs `qaqh-types/src/tool_payload.rs` 旧 v1 载荷错误）；
   - **`ModelToolPlan` / `native-tool-plan`**：`qaqh-tool-core/src/model_tool_plan.rs`（850+ 行）及 `qaqh-gate/src/responses_sdk/` 全部 `#[cfg(feature = "native-tool-plan")]` 分支在生产构建中默认关闭、0 生产调用者。
4. **`SessionLoop` 仍承载 19 个字段与非树干寄生职责**：
   - `qaqh-agent-runtime/src/` 当前非测试生产代码 **9,018 行**（38 个生产文件）；
   - `SessionLoop` 结构体含 **19 个字段**，直接持有 3 把交互挂起锁（`permissions` / `asks` / `pending_interactions`）、`MAX_TURN_RETRIES` 重试逻辑（`loop_provider.rs` 547 行）、`is_control_plane_tool("ask" | "handoff" | "set_title")` 特权分支（`tool_dispatch.rs` 543 行；注：`session_title` 已于 `03dcb7ad` 更名为 `set_title`）、`<widget-state>` / 历史拼装（`session_input.rs` 384 行）、`handoff` 磁盘镜像落盘（`handoff.rs` 377 行）与 `spill_gate.rs`（332 行）。

---

## 二、决策

### 2.1 `P7-0`：拆除 `v3_bridge/projector.rs`，建立 `SessionOwner → V3Stream` 事件单总线
- `OwnerDirectory::delete_session_tree` 在写库删除完成并驱逐 `SessionOwner` 前，对被删树内全部在册 `SessionOwner` 广播 `SessionEvent::SessionRemoved { session_id }`（事件驱动，零 SQLite 轮询）。
- `RealBackend::serve_session_events` 直接消费 `SessionOwner::attach_after(since_seq)`，并复用 `v3_server::bus::DeltaCoalescer` 保持 `Replaceable` 增量合帧与 `CursorGap → ResyncRequired` 语义不变；`SessionRequest::Attach` 直接对照 `owner.current_seq()` 校验 `since_seq`。
- **物理删除** `crates/qaqh-daemon/src/v3_bridge/projector.rs` 及 `RealBackend` 内的 `ProjectorTasks` / `ensure_projector` / `ensure_projector_ready`。
- `v3_server` 的 `SkeletonBackend` 与 `SessionRuntime::bus` 保留给 `guard_01..06` 六大跨代不变量矩阵（45+ 用例零弱化全绿）。

### 2.2 `P7-1`：清剿生产路径 `thread::sleep` 轮询与 3s 僵尸巡检
- **物理删除** `crates/qaqh-daemon/src/server.rs:123-147` 的 3s 全表锁 `warn_stale_running` 定时巡检任务（命令生命周期已由请求/回执写口确定性收口）。
- `qaqh-oauth-core/src/loopback.rs` 消除 `ACCEPT_POLL` 20ms 轮询（改用异步 `tokio::net::TcpListener` 或 `mio`/阻塞带唤醒/超时机制，零忙等 sleep）；同步审计并消除 `registry/mod.rs`（`PROBE_POLL`）与可替换的 `shell/mod.rs`（`SHELL_EXIT_POLL`）轮询。
- 对 OS 级无法避免的同步内核等待（如 `qaqh-process-tools` 的 PTY/管道/子进程收尸与 `sbx-cli/src/win.rs` Win32 句柄等待），统一在 `sleep` 所在行或前一行标注 **`// ALLOW-POLL: <具体 OS 约束原因>`**。
- **与 ADR-0055 协同**：明确登记 `// ALLOW-POLL:` 为第 3 类「机器可判定硬约束注释」（供 `v4.15 HS-01` 静态闸校验），豁免于注释清剿。

### 2.3 `P7-2`：多胞胎 DTO 归一 + 物理处置 `ModelToolPlan`
- **零调用者残壳清零与单源归一**：
  - 删除 `qaqh-core-vocab` 中 0 外部调用者的 4 个旧残壳：`TodoListSnapshot`、`WorktreeView`、`InputPurpose`、`InterAgentEnvelope`；
  - 将完全同构的 `InterAgentDelivery` 提升为 `qaqh-core-vocab::InterAgentDelivery` 单一权威定义，`qaqh-subagent` 与 `qaqh-agent-runtime` 直接复用；
  - 重命名语义本就不同的领域类型以消灭同名歧义：`qaqh-gitx::wire::WorktreeView` → `ManagedWorktreeRecord`、`qaqh-types::api_types::UsageInfo` → `ProviderUsage`、`qaqh-workspace::ToolError` → `WorkspaceToolError`；删除 `qaqh-types/src/tool_payload.rs` 中已无生产用途的旧 `ToolError`（或收敛至 `qaqh-tool-core::tool_api::ToolError`）。
- **协议指纹变更显式登记**：因移除 `qaqh-core-vocab` 未用符号会令 `build.rs` 重算 `PROTOCOL_FINGERPRINT`（实际线缆帧布局不变），须同步递增 `crates/qaqh-ringing-v3/protocol_rev.txt`（`2 → 3`）并同窗验证 `../qaqh-gpui` 握手与 `check-capabilities.py`。
- **物理删除 `ModelToolPlan`**：删除 `crates/qaqh-tool-core/src/model_tool_plan.rs`、移除 `qaqh-tool-core` / `qaqh-gate` / `qaqh-runtime` 中的 `native-tool-plan` feature 与全部 `responses_sdk` 条件分支。

### 2.4 `P7-3`：Loop 轻量化树干剥权（`turn_engine/`）与 `27.0.0` 前置接缝
- 在 `crates/qaqh-agent-runtime/src/turn_engine/` 建立**独立隔离的极简树干目录**：
  - **体积铁律**：总非测试生产代码 **`<= 1,500` 行**，单文件 **`< 450` 行**，核心引擎结构体字段 **`<= 8` 个**，`LoopEffect` 变体 **`<= 9` 个**；
  - **零业务词铁律**：`turn_engine/` 内零出现 `"handoff"` / `"set_title"` / `"session_title"` / `"ask"` / `"ask_user"` / `"<widget-state>"` / `MAX_TURN_RETRIES` / `is_control_plane_tool`。
- **五大寄生职责剥离出树干**：
  1. **`ModelLayer`（重试与续写上提）**：将瞬态重试/退避与 A/B/D 路续写（原 `loop_provider.rs` + `MAX_TURN_RETRIES`）封装为 `ModelPort` 外层装饰器（`RetryLayer` / `ContinuationLayer`），树干只消费单次完整 `ProviderOutcome`；
  2. **统一 `ToolCapabilities` + `TurnDirective`（消灭特权工具硬编码）**：删除 `is_control_plane_tool("ask" | "handoff" | "set_title")`；`ask` / `handoff` / `set_title` 均通过统一工具执行端口返回 `TurnDirective::{Continue, PauseForInteraction, TerminateTurn}` 驱动树干状态迁移；
  3. **`InteractionBroker`（面向 ADR-0053 对称接缝）**：将 `permissions` / `asks` / `pending_interactions` 3 把 `Mutex` 抽出为独立 `InteractionBroker`，**按任意 `SessionId` 键控**（无 root-only 假设），供 `27.0.0-alpha.1` `InteractionPolicy::Interactive` 队友直接复用；
  4. **`ContextManager`**：将历史组装、折叠、系统提示词与 `<widget-state>` 注入收口到独立模块，树干仅通过薄接口取上下文；
  5. **`Handoff` 镜像与续推钩子外置 + `SpillGate` 中间件化**：`handoff` 磁盘镜像落盘与后继创建元数据钩子放在 `turn_engine/` 之外（供 `27.0.0-alpha.1` 推进 `team_members.head_session_id` 时零侵入树干）；`SpillGate` 挂入工具执行中间件链。

---

## 三、被否决方案（防反复重提）

| 被否决方案 | 否决理由 |
|---|---|
| 保留 `projector.rs` 仅把 `250ms` 轮询改成 `1000ms` | 仍是二道搬运泵 + 双份内存总线 + 伪防御轮询，未解决删会话延迟与内存冗余 |
| 在 `P7-0` 一并重写 `SkeletonBackend` 去掉 `SessionRuntime::bus` | 破坏 `v3_server` 三传输不变量测试矩阵（45+ 用例）的纯协议层隔离性 |
| 在 `P7-2` 为了规避 `PROTOCOL_FINGERPRINT` 变化而保留 `qaqh-core-vocab` 里的 4 个死残壳 | 留下多胞胎定义，直接违背 `count == 1` 单源铁律与宪法 #2 |
| 在 `P7-3` 把旧 `session_loop.rs` / `loop_driver.rs` 原样 `git mv` 进 `turn_engine/` 仅拆文件凑 `< 450` 行 | 假剥权真搬家；必须真正移除 5 大寄生职责与全部工具名硬编码，且以红→绿重试/指令测试证真 |
| 删掉 `// ALLOW-POLL:` 注释以服从 ADR-0055 | `// ALLOW-POLL:` 是 `v4.15 HS-01` 的机器静态闸白名单标记，属第 3 类机器可判定硬约束，不得删 |

---

## 四、后果与风险

1. **`P7-0` 事件序与合帧保真**：直连 `SessionOwner::attach_after` 时，必须保证 `StreamAttach.seq`、断链重连 `since_seq`、`Lagged` 重放补帧与 `DeltaCoalescer` 合帧行为与原路径等价，且不得丢弃 `SessionRemoved`。
2. **`P7-2` `protocol_rev` 递增联动**：`protocol_rev.txt` 由 `2 → 3` 后，`../qaqh-gpui` 需同窗验证（`check-capabilities.py` 与 `qaqh-gpui-wire` 编译绿灯），旧客户端与新 daemon 握手会 Fail-Closed 拒绝（预期行为）。
3. **`P7-3` 行为回归风险最高**：`qaqh-agent-runtime` 现有 103 个单测（尤其是 `handoff_tests`、`set_title`、`ask` 多选、`permission_reject_verify_tests`、`<widget-state>`、重试与续写用例）必须 **100% 不弱化全绿**，禁止通过修改或删除旧断言求编译通过。

---

## 五、落地清单与切片规格

所有切片规格统一落于 `docs/v4.12-4.15/specs/v4.13/`，严格遵循 `handoff` 一会话一切片协议（统一在平级 worktree `../qaqh-wt-v4.13` / 分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk` 施工）：

- [x] `P7-0`：`2bcc4229` — [P7-0-single-event-bus-and-demolish-projector.spec.md](../v4.12-4.15/specs/v4.13/P7-0-single-event-bus-and-demolish-projector.spec.md)
- [x] `P7-1`：`4e7686a0` — [P7-1-purge-prod-sleep-and-stale-receipt-sweep.spec.md](../v4.12-4.15/specs/v4.13/P7-1-purge-prod-sleep-and-stale-receipt-sweep.spec.md)
- [x] `P7-2`：`95fd02d9` — [P7-2-dedup-multi-twin-dtos-and-kill-model-tool-plan.spec.md](../v4.12-4.15/specs/v4.13/P7-2-dedup-multi-twin-dtos-and-kill-model-tool-plan.spec.md)
- [x] `P7-3`：`3b1c19d8` → `f2631ae5`（S1a/S1b/S2/S3/S4/S5/S6 七提交）+ 审查修正 `14efd91e` / `3ba6c4be` / `20105171`（①②③，见 §五.2） — [P7-3-turn-engine-trunk-extraction-and-plugin-seams.spec.md](../v4.12-4.15/specs/v4.13/P7-3-turn-engine-trunk-extraction-and-plugin-seams.spec.md)
- [x] `P7-4`：`e1fffc3a`（版本 `4.13.0` 封板 + 台账/ADR 回写）+ `7316d95c`（`protocol_rev` 3→4）+ 台账订正提交 — [P7-4-v4130-seal-and-reviewer-gate.spec.md](../v4.12-4.15/specs/v4.13/P7-4-v4130-seal-and-reviewer-gate.spec.md)

### 五.1 实测数据回写（2026-11-30）

| 项 | 实测值 |
|---|---|
| `turn_engine/` 非测试生产行 | **941**（审查修正①②③后终值：`driver.rs` 96 / `effect.rs` 20 / `engine.rs` 152 / `input.rs` 54 / `mod.rs` 8 / `ports.rs` 52 / `reducer.rs` 374 / `state.rs` 185；封板时点 1,070），红线 `<= 1,500` |
| 单文件上限 | 最大 `reducer.rs` 374 行，红线 `< 450` |
| `TurnEngine` 字段数 | **6**（`session_id`/`sm`/`effects_tx`/`driver`/`draining`/`last_activity_ms`；`runtime` 于修正①迁出为 `SessionLoop` 外观持有的 `turn_runtime.rs`），红线 `<= 8` |
| `LoopEffect` 变体数 | **9**（含修正③新增 `RequestInteraction`），红线 `<= 9` |
| 树干业务词 | `"handoff"`/`"set_title"`/`"session_title"`/`"ask"`/`"ask_user"`/`"<widget-state>"`/`MAX_TURN_RETRIES` 命中 **0** |
| `is_control_plane_tool` 全仓命中 | **0**（能力位改由 `control_plane.rs` 唯一声明表 + `ControlPlaneCapabilities` 承载） |
| `qaqh-agent-runtime` 单测 | **120 绿**（原 103 未弱化 + P7-3 新增 12：能力位 2 / InteractionBroker 3 / RetryLayer 5 / 后继钩子 1 / 429 端到端重试 1；+ main WIP 合并带入 2：OpenRouter routing / Qwen 签名跨回合；+ 修正②压力策略 1；+ 修正③树干反证 2） |
| `qaqh-tool-core` 单测 | **61 绿**（新增 `v2::turn` 2） |
| `qaqh-daemon --bin qaqh-daemon` | **72 绿**（`--test-threads=1`） |
| 红→绿反证 | `RetryLayer` 预算置 `0` 时端到端 429 重发测试必红（仅 1 次请求），预算 `1` 转绿 |
| `ALLOW-POLL` 登记 | **20 处**（订正：原写 22 有误；机器实测 `rg ALLOW-POLL crates/`（除 ffi/harmony）= 20 且全部位于生产段：`qaqh-process-tools` **16**（pipe 2 / pty_exec 1 / sbx_bypass 1 / exec_session/manager 8 / resource_guard 1 / process_registry 3）/ `sbx-cli/win.rs` 1 / runtime registry+shell 2 / `dsaccount` 退避 1） |
| `protocol_rev` / `PROTOCOL_FINGERPRINT` | **`4`**（`P7-2` 递增 `2→3`；main WIP 合并引入 `ModelSelectionOptions.provider_routing` 线缆布局变更后于 `7316d95c` 递增 `3→4`）。指纹真值（sha256 hex，build.rs 机器生成）：rev 3 封板源 `53472e3d529baf321b922adee076d2fcaae131106dad8aae9cd4614488112c49`（`git archive e1fffc3a` 提取后跑同一 build.rs 复核）→ rev 4 `2c6efa064cdf9dc81954ca269c0a9c6885461e3c3080c1889c6b40322284fc61`（构建产物 `contract.rs` 实测）。**订正**：原写「构建期生成指纹未在本切片改动」不准确——P7-2 删残壳即已重算指纹（`345f5823…` → `53472e3d…`），WIP 合并再变（`5247e3b5…` 中间态，未登记版本位，随即由 rev 4 收口） |
| 未验范围 | Windows 实机运行未验（`x86_64-pc-windows-msvc` 交叉 `cargo check` 因宿主缺 MSVC C 工具链无法完成 `aws-lc-sys`）；跨平台 GUI/真机行为未验；`guard_02_iroh` 空载复跑未执行（宿主常驻用户实时桌面，见 §五.3 负载抖动留痕） |

### 五.2 审查修正与 main 前进合并补记（2026-11-30）

封板后强模型审查发现三处冻结规格偏差，按宪法 #1/#12 以红→绿反证修正（不弱化任何旧断言）：

1. **修正①（`14efd91e`）重试完全上提**：树干删除 `retry_budget` / `max_turn_retries` / `ProviderFailed.retryable`；重试循环收进 `loop_provider.rs` 适配器（`arm_retry` 助手：退避/通知/续写种子/预算扣减）；`TurnRuntime` 迁出树干至独立 `turn_runtime.rs`（`retries_left` 由 `RetryLayer::default().budget()` 初始化），`SessionLoop` 外观持有。
2. **修正②（`3ba6c4be`）handoff/压力语义出树干**：新增 `ContextPressure{Normal,Fold,Exhausted{code,message}}`，策略收口 `context_manager::context_pressure`（含 `MISSING_HANDOFF_CODE` 与 handoff 文案）；reducer 删 `pressure()`/`Pressure`，`FoldingForHandoff`→`FoldingContext`；`handed_off_turn`/claim/release 迁 `SessionLoop`；`TurnStarted`/`ToolBatchSettled` 携带 pressure。
3. **修正③（`20105171`）`PauseForInteraction` 真接线**：树干新增 `AwaitingInteraction` 相位 + `RequestInteraction` Effect（无身份 fail-closed `interaction_pause_invalid`）；`interaction_ctrl` 重写为 raise/finish 两段式；`SuspendedBatch` 续接 + `spawn_suspend_waiter` 喂 `InteractionAnswered`；`host_finish_turn` 在挂起期终态时先按未应答收口交互（`complete_interaction` + `settle_cancelled`）并清扫剩余批次再清槽（修复挂起期取消残留 pending interaction 的病灶，2 个旧取消测试红→绿）。新增树干反证 2：pause 入相位发 `RequestInteraction`、无身份 fail-closed。

**main 前进合并（`a0bdf6b5`）**：main 前进 `84430361`（ADR-0057 v4.13.1 docs）+ `cf853877`（所有者授权代理提交的 OpenRouter/Qwen 特殊适配 WIP）。5 冲突按「更优长期架构为唯一准绳」解决：WIP 的 opaque items 装配移植入 `context_manager::assemble_messages_with_opaque` 与 `turn_host`（`load_opaque_items` + `pending_opaque` 提取），WIP 对 `loop_driver.rs` 的改动随该文件物理删除而移植，`responses_sdk` 保留 HEAD 的 plan 死函数删除。**WIP 给 `ModelSelectionOptions` 新增 `provider_routing` 字段属线缆形状变更，`protocol_rev` 3→4（`7316d95c`），`../qaqh-gpui` 须同窗刷新。**

### 五.3 P7-4 复跑留痕与负载抖动豁免（2026-11-30，所有者批准）

修正①②③ + rev 4 + 台账订正后复跑 P7-4 终极闸（spec §2 逐项）：

- **全绿项**：gate#1 物理删除断言；gate#2 11 DTO `count == 1`；gate#3 禁词/树干业务词 0；gate#4 v3-ci 源码红线 + 依赖树（core-vocab/ringing-v3/v3-transport 无 `serde_json`/`iroh`，daemon 无 `iroh`）；gate#5 生产未登记 `thread::sleep` = 0、`turn_engine` **941** 行（单文件最大 374 < 450）、上帝文件零增长、新文件 < 600；gate#6a 无新增 `#[ignore]`/`#[allow(dead_code)]`、`RUSTFLAGS="-D warnings" check --locked -j2 --workspace --lib --bins` **0 告警**、`--all-targets` 0 error；gate#6b 12 crate 套件全绿（agent-runtime **120**、gate 126+45+2、tool-core 61+12、session 32、core-vocab 25、ringing-v3 19、workspace 118、runtime 51+29 等）+ `shell_lock_tests` 1/1 + `cross_root_isolation` 1/1；gate#7 版本位 `4.13.0` + 主仓干净。
- **唯一红项（负载抖动豁免）**：`qaqh-daemon --bin qaqh-daemon` **71/72**，唯一失败 `v3_server::invariants::guard_02_backpressure_isolation_with_quantified_latency_iroh`——PTY 回显 P99 红线 16.6ms，6 次连红（5 组捕获数值 **17.976 / 19.704 / 17.893 / 19.786 / 19.893ms**，另 1 次隔离复跑数值未捕获），p50 7.4–8.3ms；同测试 `local_ipc`（P99 10.644ms）与 `yamux`（P99 5.292ms）变体全绿。
- **零触碰机器证据**：`git diff main..HEAD -- crates/qaqh-daemon/src/v3_server crates/qaqh-pty crates/qaqh-v3-transport crates/qaqh-runtime/src/shell` 仅 3 处非功能改动（`mod bus` 可见性、`compact` 加 `#[cfg(test)]`、`shell/mod.rs` ALLOW-POLL 注释），传输/PTY 数据路径零功能 diff。
- **负载源**：宿主常驻用户实时桌面（`msedge` 多进程 ~190% CPU、`qaqh-gpui` 47%、`kwin_wayland` 19%，load ~5.5/8 核），无法获得空载窗口；与 `V4_11_ACCEPTANCE_LOG` §M-08（重载 20.97ms 红 → 空载 13.01ms 绿）及本蓝图 §九 `P6-1`/`P6-2`/`P6-3` 登记的「同一宿主机常驻负载抖动」完全同型。
- **所有者裁决（2026-11-30）**：按 M-08/P6-1 先例如实登记留痕后 `--no-ff` 合入 `main`；空载复跑该守卫列为后续抽验项（不弱化 16.6ms 红线本身）。
- **诚实留痕（一次性未复现抖动）**：修正③后首轮 agent-runtime 复跑曾出现 1 次 119/1（失败名未及捕获），随后 **8 轮连续 120 全绿**未复现；同窗口宿主重载，按负载抖动留痕，不改动任何断言。
- **合入与 gpui 同窗同步（已完成）**：`--no-ff` 合入 `main` = **`61d0e565`**（101 文件 +3664/−3898，净 −234 行）；`../qaqh-gpui` 同窗刷新 = **`e4939ff`**（仅 `Cargo.lock`，7 个 path 依赖 4.12.0→4.13.0 零第三方漂移，gpui 侧用户 WIP 未触碰）；`check-capabilities.py` PASS（`protocol_rev=4, domains=12`）；`cargo check --locked -j2 -p qaqh-gpui-wire -p qaqh-gpui-session` exit 0（5m42s）。**未验**：gpui 真窗口握手运行比对（宿主常驻旧版 daemon/GPUI，未重启联调）；`guard_02_iroh` 空载复跑列后续抽验项。
