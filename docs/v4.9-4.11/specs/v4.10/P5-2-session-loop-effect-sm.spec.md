# SPEC: P5-2 — `SessionLoop` 纯内存 Effect 状态机与 4 Trait 解耦

> **所属阶段**：`v4.10` 第 3 棒 · **前置要求**：`P5-1` 合入（`SessionOwner` 直接输出 `v3::SessionEvent` 与 `ToolSettlement` 承载 `view`/`failure`）· **下游交付**：`P5-3`、`P5-4`
> **本切片职责**：把 2,601 行单体 `crates/qaqh-agent-runtime/src/session_loop.rs` 重写为 **纯内存 Effect 状态机（`loop_sm/`）+ 4 个窄 Trait + 薄异步驱动器（`loop_driver.rs`）**；保留 `v4.9` 已验证的 `tool_batch.rs`（真并发波次 + 写失败短路）与 `tool_surface.rs`（首回合冻结）；彻底断开对 `qaqh-types::ToolResult` 与 `qaqh-ringing-contract` 的依赖。

---

## 1. Frozen Signatures（逐字冻结契约）

### 1.1 纯内存 Effect 状态机（`crates/qaqh-agent-runtime/src/loop_sm/`，零 `tokio` / 零磁盘 / 零网络）

```rust
// loop_sm/state.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopPhase {
    Idle,
    RequestingProvider { round: u32 },
    Streaming { round: u32, block_id: qaqh_core_vocab::BlockId },
    ExecutingToolBatch { round: u32 },
    AwaitingInteraction { interaction_id: qaqh_core_vocab::InteractionId, call_id: qaqh_core_vocab::ToolCallId },
    FoldingForHandoff { round: u32 },
    Closed,
}

pub struct LoopState {
    pub phase: LoopPhase,
    pub active_turn: Option<ActiveTurnState>,
    pub queued_inputs: std::collections::VecDeque<QueuedTurnInput>,
    pub last_context: Option<qaqh_core_vocab::UsageInfo>,
    pub handed_off_turn: Option<qaqh_core_vocab::TurnId>,
    pub slimmed_turn: Option<qaqh_core_vocab::TurnId>,
}

// loop_sm/input.rs
pub enum LoopInput {
    SendInput(QueuedTurnInput),
    CancelTurn { turn_id: Option<qaqh_core_vocab::TurnId> },
    TurnStarted { turn_id: qaqh_core_vocab::TurnId, input_id: qaqh_core_vocab::InputId },
    ProviderDelta { block_id: qaqh_core_vocab::BlockId, kind: qaqh_core_vocab::AssistantBlockKind, text: String },
    ProviderCompleted { round: u32, finish: qaqh_core_vocab::ProviderFinish, usage: Option<qaqh_core_vocab::UsageInfo>, tool_uses: Vec<DeclaredToolUse> },
    ProviderFailed { round: u32, retryable: bool, message: String },
    ToolBatchSettled { round: u32, results: Vec<SettledToolOutcome>, handed_off: bool },
    InteractionAnswered { interaction_id: qaqh_core_vocab::InteractionId, decision: qaqh_core_vocab::PermissionDecisionKind },
    Abandon,
}

// loop_sm/effect.rs
pub enum LoopEffect {
    PersistStartTurn { turn_id: qaqh_core_vocab::TurnId, input_id: qaqh_core_vocab::InputId },
    EmitActivity { state: qaqh_core_vocab::ActivityState, turn_id: Option<qaqh_core_vocab::TurnId> },
    EmitTurnPhase { turn_id: qaqh_core_vocab::TurnId, phase: qaqh_core_vocab::TurnPhase },
    CallProvider { turn_id: qaqh_core_vocab::TurnId, round: u32, messages: Vec<qaqh_types::Message> },
    ExecuteToolBatch { turn_id: qaqh_core_vocab::TurnId, uses: Vec<DeclaredToolUse> },
    RequestInteraction { interaction_id: qaqh_core_vocab::InteractionId, call_id: qaqh_core_vocab::ToolCallId },
    FoldModelToolOutputs,
    FinishTurn { turn_id: qaqh_core_vocab::TurnId, terminal: qaqh_core_vocab::TurnTerminal, usage: Option<qaqh_core_vocab::UsageInfo> },
    ScheduleNextQueuedTurn,
}

// loop_sm/reducer.rs
/// 纯函数状态转移：确定性、无副作用、零异步，覆盖全部异常/取消/折叠/交接路径。
pub fn step(state: &mut LoopState, input: LoopInput) -> Vec<LoopEffect>;
```

### 1.2 4 个窄 Trait 与薄驱动器（`crates/qaqh-agent-runtime/src/ports.rs` + `loop_driver.rs`）

```rust
pub trait ProviderPort: Send + Sync { ... }      // 对接 qaqh-gate SSE/Responses 流与取消
pub trait ToolExecutor: Send + Sync { ... }      // 承载 WorkspaceToolPort + tool_batch 波次调度
pub trait InteractionPort: Send + Sync { ... }   // 权限/Ask 登记与回答 await（不漏挂起交互）
pub trait SessionSink: Send + Sync { ... }       // 对接 SessionOwner（P5-1 已直接产出 v3::SessionEvent）
```

- `SessionLoop` 保留对外控制句柄签名（供 `qaqh-runtime` 调用，零破坏下一棒）：`send_input`、`cancel_turn`、`truncate_turn`、`respond_permission`、`respond_interaction`、`dismiss_ask`、`is_tool_surface_frozen`、`reload_runtime`、`shutdown`、`active_turn`、`activity_state`、`waiting_user`、`idle_secs`、`pending_inputs`、`tool_catalog`、`set_hooks`、`set_terminal_port`、`set_workspace_resolver`。
- 删除 `session_loop.rs` 原 2,601 行单体，拆为 `loop_sm/{mod, state, input, effect, reducer}.rs`、`ports.rs`、`loop_driver.rs`、`interaction_ctrl.rs`（**每文件非测试代码严格 `< 600` 行**）。

---

## 2. Field-Level Dataflow Matrix（禁止占位）

| 目标字段 / 流 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| 工具执行模型回传文本 | `ToolExecResult.content`（来自 `project_model` / `project_model_failure().model_text()`） | 禁止退回构造 `qaqh_types::ToolResult` 七层信封 | `ProviderPort` 请求体、`tool_messages` |
| `ToolSettlement.view` / `failure` | 经 `qaqh_workspace::execution::dispatch_authorized_v2_with_causal` 在 `ToolExecResult` 直接携带 `V3ToolView` / `V3ToolFailure` → `ToolArtifactView` / `ToolFailureView` | 禁止恒传 `None` | `SessionSink` → `SessionOwner` → SQLite / V3 流 |
| `tool_batch.rs` 并发波次 & 短路 | 复用并保留 `JoinSet` ≥2 连续只读波次 + 写失败 `record_skipped_call` | 禁止退回串行 `for` 循环 | `ToolExecutor` 实现 |
| `read_only` 标志 & 首回合冻结 | `!port.is_writeish(name, input)` & `port.is_surface_frozen()` | 禁止写死 `read_only: false` | `ToolRequest`、`SessionLoop::is_tool_surface_frozen` |

---

## 3. Hard File & Dependency Boundaries

- **允许修改/新增文件白名单**：
  - `crates/qaqh-agent-runtime/**`
  - `crates/qaqh-workspace/src/execution.rs`（若需在 `ToolExecResult` 中直接透传 `Option<V3ToolView>` 与 `Option<V3ToolFailure>` 供 `tool_job` 构造 `ToolSettlement`，仅限该最小结构增强）
- **禁止触碰**：
  - 不修改 `qaqh-session` 数据库 schema（由 `P5-1` 锁定）；
  - 不在本切片改动 `qaqh-runtime/src/registry/` 的锁结构（留待 `P5-3`）。
- **依赖与规模红线**：
  - `crates/qaqh-agent-runtime/Cargo.toml` 移除 `qaqh-ringing-contract`；
  - `crates/qaqh-agent-runtime/src/` 中 **0 处** `qaqh_ringing_contract` 与 `qaqh_types::ToolResult` 引用；
  - 删除 2,601 行单体 `session_loop.rs`（或保留 `< 120` 行仅做门面导出）；**所有 `.rs` 文件非测试部分 `< 600` 行**。

---

## 4. Red → Green Test Contract（不可弱化断言）

1. **纯状态机表驱动测试（`loop_sm/tests.rs`，零 Tokio runtime）**：
   - `sm_cancelling_while_awaiting_interaction_emits_cancel_terminal_without_provider_retry`
   - `sm_context_pressure_folds_once_then_fails_on_second_dead_end`
   - `sm_handoff_tool_seals_turn_and_never_schedules_extra_provider_round`
   - `sm_queued_input_drains_only_after_turn_finished`
2. **集成回归（原 `session_loop_tests.rs` 与 `tool_batch.rs` 全绿，禁止删减断言）**：
   - 保留并发波次 `contiguous_parallel_read_only_wave_executes_concurrently_and_settles_in_order` 与写短路 `failing_write_tool_short_circuits_remaining_calls_and_audits_skipped`；
   - 保留并验证图片回流（`ContentBlock::ImageRef`）、`context_footer`、`handoff`、`turn_cancel_during_permission`、持久化失败 Fail-Closed 用例。
3. **视图端到端断言**：在 `ToolExecutor` 单测中验证真实工具调用完成后 `SessionSink` 收到的 `ToolCallView.view` 与 `failure` 为强类型非空值。

---

## 5. Escalation Triggers & Handoff Exit Criteria

### 越界停机条件
1. 发现某现有 `session_loop_tests` 必须放宽或删掉断言才能通过（先停工排查状态机转移漏洞）；
2. 重写后任一 `crates/qaqh-agent-runtime/src/**/*.rs` 非测试代码超出 `600` 行；
3. 发现 `qaqh-gate` 对消息块的接口强依赖 `qaqh_types::ToolResult` 而超出 `P5-2` 预算（需确认是否在 `P5-2` 最小切换 `qaqh-gate` 的 `ToolResult` 模型文本投影或留待 `P5-4` 物理删除）。

### Handoff 交付必填
- `SessionLoop` 对外导出路径与构造签名；
- `qaqh-agent-runtime` 已全绿的单元测试 + 集成测试精确计数；
- `qaqh-types::ToolResult` 仅剩的外部引用点清单（供 `P5-4` 斩草除根）。

---

## 6. Machine Verification Script

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. qaqh-agent-runtime 彻底断绝 ringing-contract 与 old ToolResult
! rg -n "qaqh[-_]ringing[-_]contract" crates/qaqh-agent-runtime/
! rg -n "qaqh_types::ToolResult|ToolResultPayload" crates/qaqh-agent-runtime/src/

# 2. 全文件非测试代码 < 600 行（彻底消灭 2601 行 session_loop.rs）
python3 - <<'PY'
import glob, sys
bad = []
for p in glob.glob("crates/qaqh-agent-runtime/src/**/*.rs", recursive=True):
    lines = open(p).read().splitlines()
    cut = next((i for i, l in enumerate(lines) if l.strip().startswith("#[cfg(test)]")), len(lines))
    if cut >= 600:
        bad.append((p, cut))
if bad:
    print("FAIL >= 600 non-test lines:", bad)
    sys.exit(1)
print("OK: all agent-runtime modules < 600 non-test lines")
PY

# 3. 回归验证
cargo test -j2 -p qaqh-agent-runtime
cargo check -j2 --workspace --all-targets
```
