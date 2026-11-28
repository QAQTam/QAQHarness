# SPEC: P5-0 — `qaqh-core-vocab` 词表归口与 `qaqh-ringing-v3` 工具视图冻结

> **所属阶段**：`v4.10` 第 1 棒 · **上游依赖**：`main`（已含 `v4.9` `f8bf676c`）· **下游交付**：`P5-1`、`P5-2`
> **本切片职责**：把原本只存在于 `qaqh-ringing-contract`（及 `qaqh-tool-core::v2` 未入线缆的 `V3ToolView`）的领域原语一次性冻结进 `qaqh-core-vocab` 与 `qaqh-ringing-v3`。**零运行时行为改动、零 `serde_json`、零兼容层**。

---

## 1. Frozen Signatures（逐字冻结契约，严禁小模型自行改型）

### 1.1 `crates/qaqh-core-vocab` 新增领域原语（保持仅依赖 `serde` / `thiserror` / `hex`）

1. **`crates/qaqh-core-vocab/src/agent.rs`**（从 `qaqh-ringing-contract/src/fact/agent.rs` 精简纯化迁入）：
   - `pub const AGENT_PATH_ROOT: &str = "/root";`
   - `pub const AGENT_PATH_MORPHEUS: &str = "/morpheus";`
   - `pub struct AgentPath(String);`（含 `root()`、`child(name)`、`is_root()`、`parent()`、`as_str()`、`parse(raw)` 与强校验错误 `AgentPathError`）
   - `pub enum InterAgentActor { User, AgentPath(AgentPath), SessionId(SessionId) }`
   - `pub struct InterAgentEnvelope { pub from: InterAgentActor, pub to: InterAgentActor, pub reply_to: Option<SessionId> }`
   - `pub enum SubagentTerminalKind { Completed, Failed, Cancelled }`
   - `pub struct SubagentTerminalNotification { pub child_session_id: SessionId, pub child_path: AgentPath, pub kind: SubagentTerminalKind, pub summary: String }`
   - `pub struct SubagentSpawnConfig { pub agent_path: AgentPath, pub model: Option<String>, pub allow_tools: Vec<String> }`
   - `pub struct SubagentView { pub session_id: SessionId, pub agent_path: AgentPath, pub status: String }`

2. **`crates/qaqh-core-vocab/src/domain.rs`**（补齐原散落于 `qaqh-ringing-contract` 且与工具/会话共用的稳定枚举）：
   - `pub enum ExecOutputSource { Stdout, Stderr }`
   - `pub enum InteractionEndStatus { Resolved, Expired, Cancelled }`
   - `pub enum HookRunStatus { Succeeded, Blocked, Failed }`
   - `pub enum ProviderFinish { Stop, ToolUse, MaxTokens, Error, Cancelled }`
   - `pub enum AssistantBlockKind { Text, Reasoning }`
   - `pub enum PermissionDecisionKind { Approved, ApprovedForSession, Rejected, Answered, Dismissed }`
   - `pub enum ActorKind { User, System, Agent, Subagent }`
   - `pub enum InputPurpose { TriggerTurn, QueueOnly }`
   - `pub enum InputKind { Text, FollowUp, InterAgent, SubagentTerminal }`
   - `pub enum TitleSource { Auto, User, Tool }`
   - `pub struct SessionMetadataPatch { pub title: Option<String>, pub title_source: Option<TitleSource>, pub cwd: Option<String>, pub tool_mode: Option<ToolMode>, pub custom_tools: Option<Vec<String>>, pub model_selection: Option<SettingOverride<ModelSelection>>, pub requested_model_selection: Option<SettingOverride<ModelSelection>>, pub archived: Option<bool>, pub team_mode: Option<bool>, pub handoff_from_session_id: Option<SessionId>, pub handoff_sealed_at_ms: Option<u64> }`
   - `pub struct TodoItemView { pub title: String, pub status: String, pub owner: Option<String> }` & `pub struct TodoListSnapshot { pub items: Vec<TodoItemView> }`
   - `pub struct WorktreeView { pub id: String, pub branch: String, pub path: String, pub owner_session_id: Option<String>, pub missing_dir: bool }`
   - `pub struct WorktreeBindingView { pub worktree_id: String, pub branch: String, pub path: String }`
   - `pub struct GitSnapshot { ... }` / `pub struct GitFileStatus { ... }`（按 `qaqh-gitx` 消费最小字段冻结，禁 `serde_json::Value`）
   - `pub struct WidgetRef { pub id: String, pub kind: String }` & `pub struct WidgetContext { pub widget: WidgetRef, pub payload: JsonText }`

3. **`crates/qaqh-core-vocab/src/exec.rs`**（替代 `qaqh-ringing-contract/src/state.rs` 的 exec 执行会话枚举）：
   - `pub enum ExecSessionState { Running, Exited { exit_code: i32 }, Killed { reason: ExecStopReason }, TimedOut, Cancelled, Failed { reason: String } }`
   - `pub enum ExecStopReason { UserStop, TurnCancelled, IdleTimeout, Shutdown, QuotaExceeded }`

### 1.2 `crates/qaqh-ringing-v3` 强类型工具视图与脱敏错误卡

在 `crates/qaqh-ringing-v3/src/stream.rs` 新增（**必须带文档注释**，满足 `#![deny(missing_docs)]`）：

```rust
/// 文件变更操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolFileOp {
    Created,
    Updated,
    Patched,
    Deleted,
    RangeCopy,
    Preview,
}

/// 单条搜索命中视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSearchHitView {
    pub path: String,
    pub line: Option<u64>,
    pub excerpt: String,
}

/// 子代理工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolSubagentOpKind {
    Spawned,
    Messaged,
    Waited,
    Listed,
    Interrupted,
}

/// 共享任务板工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolTaskBoardOpKind {
    Created,
    Claimed,
    Updated,
    Closed,
    Listed,
}

/// Worktree 工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolWorktreeOpKind {
    Listed,
    Created,
    Bound,
    Unbound,
    Removed,
}

/// MCP 单工具描述视图（与 `qaqh-tool-core::v2::McpToolInfo` 同型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolView {
    pub name: String,
    pub description: String,
    pub params: Option<String>,
}

/// MCP 服务目录视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerView {
    pub server: String,
    pub tools: Vec<McpToolView>,
}

/// 内置与外部工具产出的 V3 强类型视图（对齐 `qaqh_tool_core::v2::V3ToolView`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolArtifactView {
    FileRead { path: String, content: ContentRef, line_count: Option<u64> },
    FileMutation { path: String, op: ToolFileOp, lines_added: u64, lines_removed: u64, diff: ContentRef, pending_id: Option<String> },
    ImageArtifact { source: String, mime: String, image: ContentRef },
    SearchHits { query: String, hits: Vec<ToolSearchHitView>, total_matches: Option<u64> },
    ExecOutput { exit_code: Option<i32>, output: ContentRef, exec_session_id: Option<String>, yielded: bool },
    SubagentOp { op: ToolSubagentOpKind, session_id: String, name: Option<String>, summary: String, task_text: Option<String> },
    TaskBoardOp { op: ToolTaskBoardOpKind, task_id: String, summary: String },
    WorktreeOp { op: ToolWorktreeOpKind, worktree_id: Option<String>, branch: Option<String>, summary: String },
    GoalState { status: String, summary: String },
    TodoSnapshot { items: Vec<qaqh_core_vocab::TodoItemView> },
    AskCard { question_count: u32, document_preview: String },
    WebDocument { url: String, content: ContentRef },
    SkillListing { names: Vec<String>, resources: Vec<String>, entries: Vec<String> },
    VisualizationAck { widget: String, message: String },
    McpCatalog { servers: Vec<McpServerView> },
    ControlAck { tool: String, message: String },
    External { server: String, tool: String, payload: ContentRef, preview: String },
}

/// 面向前端的脱敏工具失败卡片（物理无 `internal_cause_chain`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFailureView {
    pub stage: String,
    pub code: String,
    pub retryable: bool,
    pub summary: String,
    pub recovery_hint: Option<String>,
}
```

并在 `ToolCallView`（[crates/qaqh-ringing-v3/src/stream.rs](../../../../crates/qaqh-ringing-v3/src/stream.rs)）末尾新增两个强类型字段（**禁用 `#[serde(default)]` / `skip_serializing_if`**）：
```rust
    /// 工具产出的结构化前端消费视图（`v4.10` 起替代前端文本解析）。
    pub view: Option<ToolArtifactView>,
    /// 失败时的脱敏错误卡片（物理不含底层内部栈）。
    pub failure: Option<ToolFailureView>,
```

同步更新 [crates/qaqh-ringing-v3/protocol_rev.txt](../../../../crates/qaqh-ringing-v3/protocol_rev.txt) 数值 `+1`（触发 `PROTOCOL_REV` 与 `PROTOCOL_FINGERPRINT` 同步演进）。

### 1.3 `crates/qaqh-tool-core/src/v2/failure.rs` 补齐 V3 投影入口

新增 `V3ToolFailure` 与纯函数 `pub fn project_v3_failure(failure: &ToolFailure) -> V3ToolFailure`（从 `ModelToolFailure` 生成脱敏摘要，物理排除 `internal_cause_chain`）。

---

## 2. Field-Level Dataflow Matrix（禁止占位）

| 目标字段 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| `ToolArtifactView` 17 个变体 | `qaqh_tool_core::v2::project_v3_view(&artifact)` 逐字段转换（`ContentRef2` → `qaqh_core_vocab::ContentRef`） | 禁止把 `ExecOutput.yielded` / `SubagentOp.task_text` / `SkillListing.entries` / `McpToolView.params` 填成 `false`/`None`/`vec![]` | `P5-1` `tool_calls` 表、`P5-4` `v3_bridge`、`qaqh-gpui` |
| `ToolFailureView` | `qaqh_tool_core::v2::project_v3_failure(&failure)` | 禁止塞入 `failure.internal_cause_chain`；禁止把 `code` 硬编码 `"tool_error"` | `P5-1`、`P5-2`、`P5-4`、`qaqh-gpui` |
| `ToolCallView.{view, failure}` | 在已有构建 `ToolCallView` 的位置显式填入（本切片仅要求 `qaqh-daemon` / `qaqh-ringing-v3` 自洽编译，**本切片不强接 `v3_bridge` 运行时产图**，先传 `None` 的既有 V3 投影测试需如实标注 `P5-1/P5-4` 接通） | 禁止用 `#[serde(default)]` 绕开编译期调用点检查 | `P5-1` → `P5-4` |

---

## 3. Hard File & Dependency Boundaries

- **允许修改/新增文件白名单**：
  - `crates/qaqh-core-vocab/src/**`
  - `crates/qaqh-ringing-v3/protocol_rev.txt`、`crates/qaqh-ringing-v3/src/**`
  - `crates/qaqh-tool-core/src/v2/{failure.rs, mod.rs, tests.rs}`
  - 受 `ToolCallView` 新增两字段影响而需同步补齐构造字段的同仓测试/桥文件（仅补字段使编译通过，绝不改业务逻辑；如 `crates/qaqh-daemon/src/v3_bridge/projection/**`、`crates/qaqh-v3-transport/**`）。
- **禁止触碰**：
  - 严禁修改 `crates/qaqh-ringing-contract/`、`crates/qaqh-session/`、`crates/qaqh-agent-runtime/`（留待 `P5-1` / `P5-2`）；
  - 严禁在 `qaqh-core-vocab` 或 `qaqh-ringing-v3` 添加 `serde_json`、`qaqh-types` 或 `qaqh-ringing-contract` 依赖；
  - 新增模块单文件必须 `< 600` 行。

---

## 4. Red → Green Test Contract（不可弱化断言）

1. **`qaqh-ringing-v3/src/tests.rs`**：
   - 新增 `tool_call_view_with_all_artifact_variants_and_failure_roundtrips_through_postcard`：构造涵盖 `ToolArtifactView` 全部 17 个变体（含 `ExecOutput { yielded: true, .. }`、`SubagentOp { task_text: Some(..), .. }`、`McpCatalog { params: Some(..), .. }`）及 `ToolFailureView` 的 `ToolCallView` 与 `SessionEvent::ToolCallUpdated`，通过 `postcard::to_stdvec` → `postcard::from_bytes` 往返断言**逐字段完全相等**。
   - 新增 `tool_failure_view_struct_has_no_internal_cause_field` / `project_v3_failure_strips_internal_causes`（在 `qaqh-tool-core/src/v2/tests.rs`）：传入带 `.with_cause("SECRET_TOKEN")` 的 `ToolFailure`，验证 `V3ToolFailure.summary` 不含 `"SECRET_TOKEN"` 且 `code`/`retryable`/`recovery_hint` 精确保留。
2. **红线断言**：
   - `rg -n "skip_serializing_if|serde\(default|serde\(alias|V3" crates/qaqh-core-vocab/src/ crates/qaqh-ringing-v3/src/` 除允许的注释/文档或既有 `PROTOCOL_REV` 外不得出现协议违禁属性与带 `V3` 业务前缀的 DTO。

---

## 5. Escalation Triggers & Handoff Exit Criteria

### 越界停机条件（触及立即停工上报）
1. 发现 `qaqh-ringing-v3` 某新增类型需引入 `serde_json::Value` 才能表达；
2. `ToolCallView` 加字段导致工作区外（未在本仓）未知消费者报错且不在预期之内；
3. 同一编译/单测失败经两轮修改仍未通过。

### Handoff 交付必填
- `PROTOCOL_REV` 最新整数与测试观测到的指纹变化状态；
- `qaqh-core-vocab` 与 `qaqh-ringing-v3` 新增类型的准确模块路径清单（供 `P5-1` 直接 import）。

---

## 6. Machine Verification Script

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 零 JSON 解析库红线
! cargo tree -p qaqh-core-vocab -i serde_json 2>/dev/null
! cargo tree -p qaqh-ringing-v3 -i serde_json 2>/dev/null

# 2. 零 postcard 违禁 serde 属性
! rg -n "skip_serializing_if|serde\(default|serde\(alias" crates/qaqh-core-vocab/src/ crates/qaqh-ringing-v3/src/

# 3. 精准编译与单测门禁
cargo test -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core
cargo check -j2 --workspace --all-targets
```
