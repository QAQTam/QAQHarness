# `tui/` RingingV3 运行时契约与施工规矩（贡献者必读）

适用范围：`tui/`（独立 workspace）。本文件是迁移后的**运行时契约快照**——改 `ApiCtx`/`ActionResult`/`SessionState`/`runtime` 之前先读它，改完同步更新。
编译/检查命令（`tui/` 是独立 workspace，必须带 `--manifest-path`；只查单文件错误时这样过滤）：

```bash
cargo check --manifest-path tui/Cargo.toml -j2 --message-format short 2>&1 | rg '^src/<你的文件>'
```

## 现状（已落地，改动先对齐本表）

- `tui/src/protocol/mod.rs`：`pub use qaqh_protocol::*;` + `pub use qaqh_config::profile::{ConfigDto,ConfigPatch,ExecPatch};`。所有协议类型都从这里取（`crate::protocol::Xxx`），**禁止**直接 `use qaqh_ringing*` / `use qaqh_types` / `use qaqh_client::*`（V2 crate 已从依赖中删除）。
- `tui/src/runtime.rs`：V3 运行时。`Runtime::call(ControlRequest) -> Result<ControlResponse, String>`；`RuntimeMsg::{Conn, SessionEvent{session_id, frame}, SessionStreamOpen}`；`ConnEvent::{Opening, Ready{epoch,epoch_changed}, Lost, StreamIssue{stream}, StreamRecovered{stream}}`；`StreamKey::Session(String)`；`ConnectTarget::Local{launch_daemon_if_missing}`（**没有 Remote**）。
- `tui/src/app/mod.rs` 里的 `ApiCtx`（唯一 RPC 出口，全部 async，返回 `Result<_, String>`）：
  - `call(ControlRequest) -> ControlResponse`
  - `bootstrap(&str) -> Box<SessionSnapshot>`
  - `transcript_page(&str, before_ord: u64, limit: u32, timeline_epoch: u64) -> Box<TranscriptPage>`
  - `session_list(include_archived: bool) -> Vec<SessionSummary>`
  - `send_prompt(session_id, input_id: &str, text, attachments: Vec<ContentRef>, images: Vec<ImageRefView>) -> CommandResponse`
  - `cancel_turn(session_id) -> CommandResponse`
  - `respond_interaction(session_id, interaction_id, CommandInteractionResolution) -> CommandResponse`
  - `exec_control(CommandRequest) -> CommandResponse`
  - `set_goal/clear_goal(&str, ...) -> SessionResponse`、`todos(&str) -> TodoListSnapshot`、`team(&str) -> Box<TeamOverview>`、`session_response(SessionRequest) -> SessionResponse`
  - `config(ConfigRequest) -> ConfigResponse`、`provider_catalog() -> session::ProviderCatalog`
  - `workspace(WorkspaceRequest) -> WorkspaceResponse`
  - `pairing(PairingRequest) -> PairingResponse`、`create_pair_invite(ttl_ms) -> session::PairInvite{code,expires_at_ms}`、`list_devices() -> Vec<DeviceView>`、`revoke_device(id) -> ()`
  - `upload_content(session_id, bytes: Vec<u8>) -> ContentHash`、`fetch_content(&ContentHash) -> Vec<u8>`

- `ActionResult`（`app/mod.rs`，**已定稿，勿改**）：
  `Bootstrap{session_id, result: Result<Box<SessionSnapshot>,String>}`、
  `SessionCreated(Result<SessionSummary,String>)`、
  `Page{session_id, result: Result<Box<TranscriptPage>,String>}`、
  `Ack{session_id: Option<String>, label: &'static str, result: Result<(),String>}`、
  `SessionList(Result<Vec<SessionSummary>,String>)`、
  `Content{session_id, content_id, result: Result<String,String>}`、
  `Uploaded{session_id, path, result: Result<ContentHash,String>}`、
  `Workspaces{result: Result<Vec<WorkspaceEntry>,String>}`、
  `WorkspaceAck{label, result: Result<(),String>}`、
  `ProviderCatalog(Result<session::ProviderCatalog,String>)`、
  `ConfigLoaded(Result<ConfigDto,String>)`、
  `ConfigWrite{label, result: Result<ConfigDto,String>}`、
  `Todos{session_id, result: Result<TodoListSnapshot,String>}`、
  `Team{session_id, result: Result<Box<TeamOverview>,String>}`、
  `PairInvite(Result<session::PairInvite,String>)`、
  `Devices(Result<Vec<DeviceView>,String>)`、
  `DeviceRevoked{device_id, result: Result<(),String>}`、
  `RemoteReconnect{result: Result<String,String>}`、
  `Account(account_ops::AccountResult)`。

- `SessionState`（`app/session.rs`）关键字段：`cursor: EventCursor`（`accept`/`require_resync`/`rebaseline`）、`timeline: TimelineModel`、`activity: Option<ActivityState>`、`usage: Option<UsageInfo>`、`usage_totals: Option<UsageInfo>`（按回合累加）、`goal: Option<GoalView>`、`todos: Option<TodoListSnapshot>`、`transcript_content: HashMap<String,String>`、`pending_transcript_content: HashSet<String>`、`conversation: Option<ConversationCache>`、`pending_ask/pending_permissions/responded_permissions`、`composer`、`scroll`、`expanded_*`、`ready`、`rendering_epoch`、`is_read_only()`。
- 交互面板构造：`PermissionPanel::from_request_view(&str /*call_id*/, &PermissionRequestView)`；Ask 面板由 `app/mod.rs::ask_panel_from_view` 从 `InteractionView.questions` 生成（V3 结构化，**不再解析正文 JSON**）。
- 发送/应答：`CommandInteractionResolution::{Approve{scope}, Reject{text}, Answer{answers: Vec<AskAnswer>}, Dismiss}`；`AskAnswer{question_id, answers: Vec<String>}`。

## V2→V3 词表对照（关键）

| V2 | V3 |
|---|---|
| `SessionListEntry{meta, status, workspace_id}` | `SessionSummary{session_id,title,workspace_id,cwd,archived,model_selection,tool_mode,custom_tools,settings_revision,handoff_from,activity,created_at_ms,updated_at_ms}` |
| `SessionRunStatus` / `fact::ActivityState` | `ActivityState::{Idle,Running,WaitingUser,Cancelling}` |
| `QueryRequest::ConfigLoad` | `ConfigRequest::LoadFull` → `ConfigResponse::FullDocument{raw: JsonText}`（`serde_json::from_str(raw.as_str())`） |
| `RingingCommand::ConfigSave{patch}` | `ConfigRequest::PatchFull{patch: JsonText}` |
| `RingingCommand::ConfigSetPermissionLevel{level}` | `ConfigRequest::PatchFull`（把 `permission_level` 写进补丁 JSON） |
| `session.name/archive/delete/tool_mode/goal` | `SessionRequest::{Rename,Archive,Unarchive,Delete,SetToolMode,SetGoal,ClearGoal}` |
| `workspace.{create,move,set,list}` | `WorkspaceRequest::{Create,MoveSession,Rename,List}` / `WorkspaceResponse::{List,Created,Ack}` |
| `pairing/tokens` + `sessions/ping` | `PairingRequest::{CreateInvite{ttl_ms},ListDevices,RevokeDevice}` → `PairingResponse::{Invite{code,expires_at_ms},Devices,Revoked}` |
| `siwc.*` / `dsaccount.*` service_call | `AccountRequest::*` → `AccountResponse::*`（`SiwcStatus(SiwcStatusView)` 等，字段名见 `core/crates/qaqh-protocol/src/account.rs`） |
| `session.dashboard` | `SessionRequest::GetTodos` → `TodoListSnapshot`；任务板走 `SessionRequest::GetTeam` → `TeamOverview.tasks` |
| `UsageInfo{prompt_tokens,completion_tokens,...}` | `UsageInfo{input_tokens,output_tokens,cached_input_tokens: Option,reasoning_tokens: Option}` |
| `SessionTurnSnapshot` 分页 | `SessionRequest::TranscriptPage{before_ord,limit,timeline_epoch}` |

## 硬规矩（宪法条款在 `tui/` 的落地形态）

1. **只改你被分配的文件的实现细节**；`app/mod.rs`、`protocol/mod.rs`、`runtime.rs`、`session.rs`、`timeline_model.rs`、`transcript_view.rs`、`ui/v2/*`、`terminal/agent/*` 由主代理独占。需要新 helper 时，在 `impl App` 里**你自己的文件**内追加 `pub(super) fn`（app 是多个 `impl App` 块拼成的，可以直接加）。
2. 禁止 reintroduce V2：不许出现 `qaqh_ringing`、`qaqh_types`、`qaqh_client::`、`genui`、`/ringing/v2`、`daemon.json`、`legacy_*`、`compat_*`。
3. 禁止吞错：`Result` 必须 `toast`/`Err` 上抛，不许 `.ok()` 静默丢弃。
4. 禁止删除 UI 功能：键位、面板、鼠标命中语义、滚动、动画一律保留；只换数据源。
5. 测试（`#[cfg(test)] mod tests`）：若原测试依赖 V2 词汇，改成 V3 等价的，或删掉该测试并在注释里说明「V2 线缆词汇退役」。不要留 `#[ignore]`。
6. 提交前跑 `just check-tui` + `cargo test --manifest-path tui/Cargo.toml`，并在提交说明里写清用户可见的行为变化（含「本次不支持的路径」）。