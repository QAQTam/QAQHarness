# SPEC: D1-1 — 结构化工具卡直通消费契约冻结与 `v4.10` 交接遗留收口

> **所属阶段**：`v4.11` 第 2 棒 · **前置要求**：`D1-0` 握手绿灯 · **下游交付**：`D1-2`
> **本切片职责**：① 冻结 GPUI 消费 `ToolArtifactView` / `ToolFailureView` 的直通契约与 Blob 预取扫描清单；② 收口 ADR-0050「未验范围」登记的 4 项遗留：`EmitActivity` 接通、`TodoItemView` 四合一单形状收敛、`qaqh-core-vocab` 枚举 JSON 面命名统一、apply_patch scenario 015 差异归档。
> **总计划**：[V4_11_EXECUTION_PLAN.md](../../V4_11_EXECUTION_PLAN.md) §三 `D1-1`；交接依据 [V4_10_TO_V4_11_HANDOFF.md](../../V4_10_TO_V4_11_HANDOFF.md)。

---

## 1. 勘察基线（2026-11-29 实测）

| # | 遗留项 | 实测现状 |
|---|---|---|
| 1 | `EmitActivity` no-op | `session_sink.rs:209` 默认空实现；`loop_driver.rs:125` 直调 sink；状态机仅 2 个发射点（`reducer.rs:92` Running/`turn_id: None`，`:306` Idle），`WaitingUser` / `Cancelling` **无发射点**；`SessionLoop::new` 生产装配点位于 `qaqh-agent-runtime/src/session_agent/assembly.rs:362` 与 `qaqh-runtime/src/registry/spawn.rs`；`directory.rs:330` 以 `waiting_user()` + `activity_state()` 实时派生，且 `seq` **恒 0**、`updated_at` 取查询时刻 |
| 2 | `TodoItemView` 四形状并存 | `rg "struct TodoItemView" crates/` 实测 **4 处**：① `core-vocab/src/domain.rs:332`（`{title, status: String, owner}`）；② `workspace/src/todo/typed.rs:78`（`{id, title, description, status: TodoStatusView, evidence}`，带 `JsonSchema`）；③ `ringing-v3/src/team.rs:76`（`{id, title, description, status: String, evidence}`，供 `service_methods.rs` 消费）；④ `tool-core/src/v2/artifact.rs:176`（`{status, title, description}`，供 `workspace/src/v2.rs:287` 产 `TodoSnapshot`） |
| 3 | vocab 枚举零 `rename_all` | `core-vocab/src/**` 全部 `pub enum` 无 `rename_all`（含 `ContentRef`，无任何 `serde(tag=...)`）；`core-vocab` 按宪法 #6 / `v3-ci.yml` **无 `ts` feature 且严禁引 `ts-rs`**（`ts-rs v12` 传递依赖 `serde_json`）；`runtime/src/ringing/views.rs` 为自有 DTO 且已 `snake_case` + `TS`；`qaqh-session/src/db/{schema.rs,exec_sessions.rs}` 将 vocab 枚举以 `serde_json` 落 `schema=20` 列 |
| 4 | scenario 015 红 | **实测复现**：`015_failure_after_partial_success_leaves_changes` 断言 `left: {}（实际零副作用）` vs `right: {created.txt}`（上游期望部分成功残留）。根因：`apply_patch_engine/mod.rs:433` 全量预检（`prepare_hunks`）先于任何落盘，Update 失败发生在预检期 → 0 副作用，属 **QAQH Fail-Closed 设计语义，非 bug** |

## 2. 冻结设计一：`EmitActivity` 接通（事件驱动单权威活动快照）

### 2.1 目标不变量
`directory.activities()`（`actors/directory.rs:330`）返回的每条 `SessionActivity` 满足：
- `state` 由**事件发射**驱动（非查询时刻派生）；
- `seq` 为该会话活动迁移的单调计数（首次发射即 ≥ 1）；
- `updated_at` 为最后一次迁移的墙钟毫秒；
- 已卸载会话不残留在 `cells` 中（防长驻 daemon 泄漏）。

### 2.2 机制（分层无越界）

```rust
// qaqh-agent-runtime（不改分层认知：agent-runtime 不知道 RootHandle）
// session_sink.rs — SessionLoop::emit_activity 生产实现（替换 :209 空实现）：
//   转发给构造期注入的回调（Option，None = 测试 sink 保持现语义）。
pub type ActivityEmit = dyn Fn(ActivityState, Option<&TurnId>) + Send + Sync;
// SessionLoop 构造期（或 builder/setter）注入 activity_out: Option<Arc<ActivityEmit>>（薄字段）。

// qaqh-runtime actors/root_actor.rs — 活动单元：
pub(crate) struct SessionActivityCell {
    pub(crate) state: SessionActivityState,
    pub(crate) turn_id: Option<String>,
    pub(crate) seq: u64,
    pub(crate) updated_at_ms: u64,
}
// RootHandle 新增：cells: Arc<RwLock<HashMap<String /*session_id*/, SessionActivityCell>>>
// + pub(crate) fn note_activity(&self, session_id: &str, state: ActivityState, turn_id: Option<&TurnId>)
//   （写锁内 seq+1 / updated_at_ms = unix_ms / state / turn_id 原位替换，短临界区无 IO）。
// refresh_activity（:304）保持重建 sessions 表（loop_ 句柄），并在写锁内
//   `cells.retain(|id, _| sessions.contains_key(id))` 回收已卸载会话条目（其余槽位不重置）；
// directory.activities()（:330）映射改为读 cells；无 cell 的已加载会话（尚未发射过）回退
// 既有 waiting_user/activity_state 派生并 stamp seq=0 —— 回退仅为「未开回合」初态服务，
// 一旦首条 EmitActivity 到达即由 cells 单权威接管。
```

### 2.3 发射点全覆盖清单（红测枚举断言）

| 迁移 | 发射位置（实施时核对） | state | turn_id |
|---|---|---|---|
| 回合开跑 | `reducer.rs:92`（已有，同步将 `None` 改为 `Some(turn_id.clone())`） | `Running` | 当前 turn |
| 交互等待（ask 卡 / 权限审批进入等待：`interaction_ctrl.rs::enter_awaiting_phase`） | **新增** | `WaitingUser` | 当前 turn |
| 交互恢复（`interaction_ctrl.rs::exit_awaiting_phase`） | **新增** | `Running` | 当前 turn |
| 取消发起（`reducer.rs:109` Cancelling 同相位点） | **新增** | `Cancelling` | 当前 turn |
| 回合终态 | `reducer.rs:306`（已有） | `Idle` | 已结 turn |

装配：在 `qaqh-runtime/src/registry/spawn.rs` 经 `qaqh-agent-runtime/src/session_agent/assembly.rs:362` 构造 `SessionLoop` 处注入闭包，捕获 `RootHandle`（或其 `Arc<RwLock<HashMap<...>>>`）——跨 crate 仅传 `Arc<ActivityEmit>`，**零新依赖边**。

### 2.4 禁止项
- 禁止在 `emit_activity` 路径引入阻塞 IO 或 Actor 消息往返（快照写必须亚微秒临界区）；
- 禁止为 GPUI 新增活动事件流（消费面仍为 `/activity` 快照 RPC，P5-4 冻结决定）；
- `registry/queries.rs::activity_of` 保持派生语义不动（其为非 Actor 遗留读路径；`v4.12` 反腐清场统一裁决，不在本切片扩散）。

## 3. 冻结设计二：`TodoItemView` 四合一单形状收敛

### 3.1 权威形状（vocab 单源，编译期消灭四处重复定义）

```rust
// crates/qaqh-core-vocab/src/domain.rs — 全仓唯一权威 TodoItemView：
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItemView {
    /// 稳定条目 id（workspace TodoStore 主键，前端渲染 key / 血缘跳转锚）。
    pub id: String,
    pub title: String,
    /// 明细描述（可为空串，保持字段恒在场避免前端 Option 分支）。
    pub description: String,
    pub status: TodoStatus,
    /// 完成证据（可选）。
    pub evidence: Option<String>,
    /// 多代理团队归属者（单代理为 None）。
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus { Pending, InProgress, Completed, Cancelled }
```

四处重复定义一次性清剿路线（零兼容壳，宪法 #2；遵守 `v3-ci.yml` 禁止 `qaqh-core-vocab` 引入 `schemars`/`serde_json`/`serde(alias)` 红线）：
1. **`crates/qaqh-core-vocab/src/domain.rs`**：扩为上述 6 字段 `TodoItemView` + `TodoStatus`；
2. **`crates/qaqh-ringing-v3/src/team.rs:76`**：**物理删除**自有 `pub struct TodoItemView`，改为 `pub use qaqh_core_vocab::{TodoItemView, TodoStatus};`，同步更新 `team.rs`、`ringing-v3/src/tests.rs` 与 `qaqh-runtime/src/ringing/service_methods.rs` 构造点（`owner: None`）；
3. **`crates/qaqh-tool-core/src/v2/artifact.rs:176`**：**物理删除**自有 `pub struct TodoItemView`，改为 `pub use qaqh_core_vocab::{TodoItemView, TodoStatus};`（`qaqh-tool-core` 已依赖 `qaqh-core-vocab` 或直接复用）；同步更新 `tool-core/src/v2/tests.rs`、`qaqh-workspace/src/v2.rs:287-302` 与 `qaqh-agent-runtime/src/tool_settlement.rs:294-302`（`TodoSnapshot { items }` 直接透传 `Vec<qaqh_core_vocab::TodoItemView>`，彻底消除字段丢弃与二次拷贝）；
4. **`crates/qaqh-workspace/src/todo/typed.rs:78`**：**物理删除**自有 `pub struct TodoItemView`；`TodoListOutput` / `TodoWriteOutput` / `TodoUpdateOutput` 去掉未使用的 `JsonSchema` derive 并直接持有 `qaqh_core_vocab::TodoItemView`；原 `TodoStatusView` 更名为 **`TodoStatusArg`**（保留 `JsonSchema` + `#[serde(alias = "complete" / "canceled")]` 仅供 `TodoUpdateArgs` 模型入参宽容解析，且实现 `From<TodoStatusArg> for TodoStatus`）——避免把 `schemars` 或 `serde(alias)` 污染进 `qaqh-core-vocab`。
- **JSON 与 postcard 影响**：`TodoStatus` 的 `snake_case` 序列化值与原 `status: String` 逐字节一致；postcard 线缆因 `TodoItemView` 扩字段且位于 `qaqh-core-vocab/src/domain.rs` → **`build.rs` 自动使 `PROTOCOL_FINGERPRINT` 失效**（见 §7）。

### 3.2 数据流矩阵

| 字段 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| `id` / `description` / `evidence` / `status` | `workspace TodoStore::TodoItem` 逐字段直填 | 禁止 `id: ""`、`status` 硬编码 `Pending` | 工具卡 `TodoSnapshot`、GPUI todo 面板、`team.rs` |
| `owner` | 团队板分配层（单代理恒 `None`） | 禁止以空串伪装 `None` | 团队协作视图 |
| `seq`（活动面） | `RootHandle.cells` 单调计数 | 禁止恒 0 | GPUI 活动面板去重/排序 |

## 4. 冻结设计三：vocab 枚举 JSON 面命名统一（snake_case 单一口径）

### 4.1 规则与 CI 红线
- **硬红线（宪法 #6 / `v3-ci.yml`）**：**严禁给 `qaqh-core-vocab` 增加 `ts-rs` 依赖或 `ts` feature**（`ts-rs v12` 传递依赖 `serde_json`，直接击穿 `v3-ci.yml` 依赖树清零门禁）；亦严禁使用 `serde(tag / flatten / untagged / alias)`。
- **判据**：任一 `qaqh-core-vocab` 业务枚举出现在 JSON 序列化面（SQLite `state_json`/`payload_json`、`qaqh-process-tools/src/exec_session/types.rs`、goal/approval/config JSON 面）→ 补 `#[serde(rename_all = "snake_case")]`（`v3-ci.yml` 允许 `rename_all`）。
- **豁免**：仅内存错误族（如 `IdError`、`AgentPathError`、`AgentPathSegmentError`、`ToolModeError`）与 `SettingOverride<T>` / `Wire` 保持不动，**不批量刷属性**。
- `rename_all` 不影响 postcard（变体按序号编码）；源码文本变化会触发 `build.rs` 重新计算 `PROTOCOL_FINGERPRINT`（与 §3 同窗更新）。

### 4.2 起点候选集（实施时按 4.1 判据逐个复核增删）

`domain.rs`：`ActivityState`、`TurnTerminal`、`ContentRef`（注意：无 `serde(tag=...)`，仅变体名 snake_case）、`TurnPhase`、`GoalStatus`、`CredentialSource`、`ExecOutputSource`、`PermissionGrantScope`、`PermissionDecisionKind`、`InteractionEndStatus`、`HookRunStatus`、`ProviderFinish`、`AssistantBlockKind`、`ActorKind`、`InputPurpose`、`InputKind`、`TitleSource`、`TodoStatus`；`exec.rs`：`ExecSessionState`、`ExecStopReason`；`tool_catalog.rs`：`ToolGroup`、`ToolRiskLevel`、`ToolConcurrency`、`ToolOrigin`、`ToolAvailability`、`ToolUnavailableReason`；`tool_mode.rs`：`ToolMode`；`agent.rs`：`InterAgentActor`、`SubagentTerminalKind`。

### 4.3 冻结面解除与 SQLite 存量影响登记（诚实留痕）
- `qaqh-runtime/src/ringing/views.rs` 为自有 JSON/TS DTO（已 `snake_case`），不受本次改动影响；
- `qaqh-session/src/db/{schema.rs,exec_sessions.rs}` 将 `qaqh_core_vocab::ExecSessionState` 与 `qaqh_ringing_v3::{BlockView,InteractionView}` 以 `serde_json` 落 `schema=20` 列。本次加 `rename_all = "snake_case"` 后，**既有 `v4.10.0` 开发机本地 `schema=20` 库里的旧 PascalCase 行将无法反序列化**（Fail-Closed）；鉴于 `v4.10.0` 仅本机内部流转、尚未桌面封板外发，采用「联调前删本机旧库重跑」，**严禁引入 `serde(alias)` 或 `migrate-on-read`**（宪法 #2/#6）。受影响枚举与 JSON 位点清单写入 ADR-0050 附录；
- **TS 导出重生成**：仅对已有 `ts` feature 的下游 crate（`qaqh-types` / `qaqh-runtime` / `qaqh-ringing` 等）执行 `cargo test -p <crate> --features ts`，同步刷新 `docs/api-surface/` 机器快照与 GPUI 消费副本（完成 ADR-0050 P5-4 遗留的 `ToolOutputPayload` TS 重生成）。

## 5. 冻结设计四：apply_patch scenario 015 差异归档（否决上游语义）

### 5.1 决断
**保留 QAQH Fail-Closed 全量预检语义**（宪法 #3：任何 `no_match` 失败保证 0 副作用，严格优于上游"部分成功残留"），**否决**上游部分成功残留语义。理由：残留状态对模型/用户呈现"补丁半途而废"的不一致文件系统视图，且重试不可幂等。

### 5.2 动作
1. fixture 目录改名并重设期望：`015_failure_after_partial_success_leaves_changes` → `015_fails_before_partial_success_zero_side_effects`，`expected/` 置空（与实测零副作用一致）；
2. 名含 `fails` → runner 既有 `expects_error` 判定（`apply_patch_engine_scenarios.rs:67-69`）自动命中（断言 `is_err` + 快照相等），runner 代码**零改动**；
3. `fixtures/apply_patch_scenarios/README.md` 增补「QAQH Fail-Closed divergence」小节（与 011 先例同款登记）；
4. ADR-0050 附录归档该差异决断（宪法 #10：被否决方案留痕；同时将 ADR-0050 头部状态由「待合入 main」刷新为「已合入 main @ `c015187e`」）。

红→绿：当前实测红（§1.4）→ 改后 `cargo test -p qaqh-workspace --test apply_patch_engine_scenarios` 全绿（25+ 场景）。

## 6. 姊妹仓契约冻结点（GPUI 执行项，本切片联调闸门）

1. `timeline.rs` 优先渲染 `tool.view: Option<ToolArtifactView>`（17 变体结构化卡）与 `tool.failure: Option<ToolFailureView>`（5 字段脱敏卡：`stage`/`code`/`retryable`/`summary`/`recovery_hint`），删除无 `exec_session` 时的 `serde_json::from_str(&raw_output)` 文本猜测解析；
2. `store.rs::collect_blob_hashes` 补扫 `tool.view` 内嵌 `ContentRef::Blob`：`FileRead.content` / `ImageArtifact.image` / `ExecOutput.output` / `WebDocument.content` / `External.payload`（同步核对 `FileMutation.diff` 如含 Blob 一并纳入）；
3. 活动面板消费 `SessionActivity.seq/updated_at`（§2 不变量）；
4. todo 面板按 §3.1 单形状消费（`TodoItemView` 6 字段 + `TodoStatus` 枚举）。

## 7. 协议版本位决策

- `PROTOCOL_REV` **维持 2**：`qaqh-ringing-v3/build.rs` 同时哈希 `qaqh-core-vocab/src/**/*.rs` 与 `qaqh-ringing-v3/src/**/*.rs` 的归一化源码，故 `TodoItemView` 换型与 `rename_all` 会自动使 `PROTOCOL_FINGERPRINT` 失效，握手失配即拒（Fail-Closed），REV 无需人工递增；决策留痕 ADR-0050 附录。
- 双仓 GPUI 在同一提交窗口同步重编（D1-0 最小联通冒烟**重跑**作为本切片收口动作）。

## 8. 允许修改白名单

- `crates/qaqh-agent-runtime/src/{session_sink.rs, session_loop.rs(≤10行), session_agent/assembly.rs, loop_sm/{reducer.rs, effect.rs}, interaction_ctrl.rs(≤10行), tool_settlement.rs}`；
- `crates/qaqh-runtime/src/{actors/{root_actor.rs, directory.rs, mod.rs}, registry/spawn.rs, ringing/service_methods.rs, host_impl.rs(仅命名核对)}`；
- `crates/qaqh-core-vocab/src/{domain.rs, exec.rs, tool_catalog.rs, tool_mode.rs, agent.rs, lib.rs}`；
- `crates/qaqh-ringing-v3/src/{team.rs, tests.rs}`；
- `crates/qaqh-tool-core/src/v2/{artifact.rs, tests.rs}`；
- `crates/qaqh-workspace/src/{todo/typed.rs, v2.rs}`；
- `crates/qaqh-workspace/tests/fixtures/apply_patch_scenarios/**`（015 改名重设 + README）；
- `docs/adr/0050-*.md`（附录 + 状态刷新）与 TS 导出快照。

**上帝文件纪律**：`session_loop.rs` 经 `v4.10 P5-2` 拆分后当前基线 589 行（已低于 1,000 行阈值），仍维持 ≤ 10 行薄接线；动工前 `wc -l` 留痕。

## 9. 红→绿反证契约（不可弱化）

1. `activity_snapshot_is_event_driven_with_monotonic_seq`：驱动 SessionLoop 走 5 迁移（§2.3）→ 断言 cells 序列 `(state, turn_id, seq)` 逐项递增、`directory.activities()` 读数同源，且会话卸载后 `cells` 无残留；红证明：拆掉 `note_activity` 接线 → `seq` 恒 0 / `WaitingUser` 丢失。
2. `todo_item_view_single_shape_end_to_end`：workspace 工具产出 → `project_v3_view` → `ToolCallUpdated` 往返断言 6 字段逐字段相等 + **`rg "struct TodoItemView" crates/` 仅命中 `qaqh-core-vocab/src/domain.rs` 一处**。
3. `json_face_vocab_enums_are_snake_case`：§4.2 终版清单逐枚举 `serde_json::to_value` 断言 `snake_case` 字符串（golden 表驱动）+ `cargo tree --locked -p qaqh-core-vocab -e normal,build` 仍零 `serde_json`。
4. `apply_patch_engine_scenarios` 全绿（§5.2）。

## 10. Machine Verification

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core
cargo test --locked -j2 -p qaqh-agent-runtime --lib
cargo test --locked -j2 -p qaqh-runtime --lib
cargo test --locked -j2 -p qaqh-workspace --test apply_patch_engine_scenarios
cargo check --locked -j2 --workspace --all-targets
```
