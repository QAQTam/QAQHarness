//! RingingV2 的唯一业务命令目录。

use qaqh_ringing_contract::commands::{
    AskAnswer, ImageBlock, InterAgentEnvelope, SubagentTerminalNotification, WidgetContext,
};
use qaqh_ringing_contract::fact::{ContentRef, InputPurpose};
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

// ── 命令信封词汇表(v4.8 自 v2/types.rs 迁入) ─────────────────────────────
//
// 这些类型是**命令/收据域**的幸存词表:SessionLoop、v3_bridge、runtime handlers
// 仍在消费(分别在 v4.9/v4.10 物理清零)。纯 V2 线缆面(open 握手/配对/设备/
// lease/approval/content)已随 v4.8 物理删除。

pub use qaqh_types::SettingValue;

/// 命令信封中的唯一目标位置。执行会话目标携带强类型 `ExecSessionId`;
/// 整数 registry ID 与系统 PID 不是操作凭据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum CommandTarget {
    Global,
    Session { session_id: String },
    Workspace { workspace_id: String },
    ExecSession { id: qaqh_types::ExecSessionId },
}

/// 命令**受理前**的领域拒绝类别 —— 客户端要按码分支,不能靠 `to_string` 猜文案。
///
/// `code()` 是命令回执词表里的稳定字符串;传输层按变体定状态(这里是唯一一次
/// 映射),所以 CLI/FFI 这些没有 HTTP 的调用方拿到的仍是同一条原型 + 同一份文案。
/// 新增变体属命令面词汇表扩面 ⇒ 契约记账(规则 15)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRejection {
    /// 有回合在飞:撤回不允许与活动回合冲突(先 `conversation.cancel`,再撤回)。
    TurnActive,
    /// 目标回合不存在(从未存在,或已被撤回过)。
    TurnNotFound,
    /// 会话已有未完成 goal:创建被拒(先 complete/clear,再创建)。ADR-0015。
    GoalExists,
    /// 会话没有 goal:仅改状态/预算的请求被拒。ADR-0015。
    NoGoal,
}

impl CommandRejection {
    pub const fn code(self) -> &'static str {
        match self {
            Self::TurnActive => "turn_active",
            Self::TurnNotFound => "turn_not_found",
            Self::GoalExists => "goal_exists",
            Self::NoGoal => "no_goal",
        }
    }
}

/// 命令目录代际。字段和语义变更需显式升级。
///
/// `-8`(2026-11-12):新增 `conversation.truncate` + `turn_active`/`turn_not_found`
/// 拒绝码 ⇒ bump。`-9`(2026-11-13,ADR-0015):goal 命令族 + `goal_exists`/
/// `no_goal` ⇒ bump。ADR-0033:`subagent.spawn` wire 命令删除 = 词表实变,bump。
pub const COMMAND_CONTRACT_REVISION: &str = "ringing-commands-11";

/// 会话读模型/事件词表契约代际(spec §11)。ADR-0038:ringing-session-4 → 5。
pub const SESSION_CONTRACT_REVISION: &str = "ringing-session-5";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<SettingValue<qaqh_types::ModelSelection>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolsSettingPatch>,
    /// AgentTeam 根开关(ADR-0033 切片D additive):按根会话保存,后代继承
    /// 存活根的模式;协作工具(task_*)按此条件注册,缺省关。仅根可改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_mode: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionCreateResult {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum ToolsSettingPatch {
    Default,
    All,
    None,
    Custom { names: Vec<String> },
    Preset { name: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ProviderUpsertDto {
    pub name: String,
    pub base_url: String,
    pub wire: qaqh_types::Wire,
    pub credential: qaqh_types::CredentialSource,
    pub headers: std::collections::BTreeMap<String, String>,
    pub compat: Option<qaqh_types::EndpointCompat>,
    pub api_key: SecretWrite,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "value", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum SecretWrite {
    #[default]
    Keep,
    Set(String),
    Clear,
}

/// 同步命令结果的 receipt 回放形状(B05):ACK 丢失后,重放原 `command_id`
/// 或轮询 status 都能拿回首次执行承诺的 result/operation/revision。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct RingingV2SyncResult {
    pub operation: String,
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum RingingV2AskOutcome {
    Answered,
    Dismissed,
}

/// Typed terminal payload of a command.
///
/// Only outcomes a client must be able to reconcile after losing an ACK are
/// represented. The reliable `causation_id = command_id` event remains the
/// source of truth; this payload exists so idempotent replay and status polling
/// do not degrade to string matching on `code`/`message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum RingingV2CommandResult {
    /// ask_user interaction was resolved by the command that owns this receipt.
    AskResolved {
        interaction_id: String,
        outcome: RingingV2AskOutcome,
    },
    /// tool permission was resolved by the command that owns this receipt.
    PermissionResolved {
        interaction_id: String,
        approved: bool,
    },
}

/// v2 command status. Superset of [`crate::RingingCommandStatus`] with the
/// typed terminal payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct RingingV2CommandStatus {
    pub command_id: String,
    pub state: crate::envelope::RingingCommandState,
    pub payload_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RingingV2CommandResult>,
    /// 同步命令结果回放(B05):succeeded 且缺失 = 引擎类命令,不携带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_result: Option<RingingV2SyncResult>,
}

/// Why a v2 submission collided with an already-recorded outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum RingingV2ExistingResult {
    /// The same `command_id` was submitted again inside the receipt TTL
    /// (typically because the first ACK was lost).
    CommandReceipt {
        state: crate::envelope::RingingCommandState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal_event_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        /// Typed terminal payload, when the command produced one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<RingingV2CommandResult>,
        /// 完整同步结果回放(B05):首次执行的 result/operation/revision 原样
        /// 恢复;`succeeded` 而此字段缺失 = 引擎类命令,不携带同步结果。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_result: Option<RingingV2SyncResult>,
    },
    /// A different command answered an interaction that was already resolved
    /// (first-answer-wins). Carries the winning verdict so the loser can
    /// reconcile without string-matching `code`.
    InteractionResolved { result: RingingV2CommandResult },
}

#[cfg(test)]
mod rejection_code_tests {
    use super::CommandRejection;

    /// 撤回的两种拒绝是**命令面词汇表**:客户端按码分支(前者引导「先停止」,
    /// 后者引导「历史已变,重读」)。改名 = 破坏用户空间契约,所以钉在这里。
    #[test]
    fn truncate_rejection_codes_are_stable() {
        assert_eq!(CommandRejection::TurnActive.code(), "turn_active");
        assert_eq!(CommandRejection::TurnNotFound.code(), "turn_not_found");
        // ADR-0015:goal 拒绝码同属命令面词汇表,改名 = 破坏用户空间契约。
        assert_eq!(CommandRejection::GoalExists.code(), "goal_exists");
        assert_eq!(CommandRejection::NoGoal.code(), "no_goal");
    }
}

/// 完整会话输入 payload。会话 owner 和 SDK 消费同一个值，不再投影成内部
/// `LoopInput` 或 channel-specific command。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ConversationSendMessage {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageBlock>,
    /// Electron main 上传后的会话附件引用；命令中不允许出现本地路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<ContentRef>>,
    /// Stable inter-agent message identity. User/UI messages may omit it and
    /// fall back to the command id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Trigger, queue or merge this message into a running turn at a safe point.
    #[serde(default)]
    pub input_purpose: InputPurpose,
    /// Set by trusted runtime invocation context, never accepted from public JSON.
    #[serde(default)]
    pub as_system: bool,
    /// Set by trusted runtime invocation context, never accepted from public JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inter_agent: Option<InterAgentEnvelope>,
    /// Set by trusted runtime invocation context, never accepted from public JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_terminal: Option<SubagentTerminalNotification>,
    /// widget-directive §4：用户确认 widget follow-up 时携带的 modelContent 快照。
    /// 直进回合 reminder（请求瞬态尾的 `<widget-state>`），绝不拼进用户可见文
    /// 本、永不落盘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_context: Option<WidgetContext>,
}

/// RingingV2 业务命令根。target、身份和 revision 只由提交信封表达。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum RingingCommand {
    #[serde(rename = "session.create")]
    SessionCreate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_selection: Option<qaqh_profile::ModelSelection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_tools: Option<Vec<String>>,
        /// ADR-0015 切片F：handoff fork 的来源会话 id(工具输出里的
        /// `from_session_id`)。内核据此建立工作链血缘,goal 沿链解析;
        /// 普通新建会话缺席。additive:旧客户端不传即无血缘。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handoff_from: Option<String>,
    },
    #[serde(rename = "session.settings.patch")]
    SessionSettingsPatch { patch: SessionSettingsPatch },
    #[serde(rename = "session.resume")]
    SessionResume {},
    #[serde(rename = "session.attach")]
    SessionAttach {},
    #[serde(rename = "session.close")]
    SessionClose {},
    #[serde(rename = "session.rename")]
    SessionRename { title: String },
    #[serde(rename = "session.archive")]
    SessionArchive {},
    #[serde(rename = "session.unarchive")]
    SessionUnarchive {},
    #[serde(rename = "session.delete")]
    SessionDelete {},
    #[serde(rename = "session.shutdown")]
    SessionShutdown,
    #[serde(rename = "agent.reload_config")]
    AgentReloadConfig,
    #[serde(rename = "conversation.send_message")]
    ConversationSendMessage(ConversationSendMessage),
    #[serde(rename = "conversation.cancel")]
    ConversationCancel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    /// 撤回:`turn_id` **含自身**及其后的全部回合硬截断,不落备份。
    /// 与活动回合冲突时当场拒(不允许冲突撤回);先 cancel,后 truncate。
    #[serde(rename = "conversation.truncate")]
    ConversationTruncate { turn_id: String },
    /// 设置会话目标(ADR-0015)。`objective` 给出 = 创建/改目标(无 goal 时
    /// 创建为 active);`status` 给出 = 状态迁移(resume=active,用户主权);
    /// `token_budget` 双层 Option:缺席=不动,null=清除,数值=设置(>0)。
    /// 已有未完成 goal 时创建被拒(`goal_exists`);仅改状态而无 goal 拒(`no_goal`)。
    #[serde(rename = "goal.set")]
    GoalSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        objective: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<qaqh_ringing_contract::state::GoalStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_budget: Option<Option<u64>>,
    },
    /// 读会话目标(ADR-0015);无 goal 时 result 为 null。
    #[serde(rename = "goal.get")]
    GoalGet {},
    /// 清除会话目标(ADR-0015);幂等,无 goal 也成功(cleared=false)。
    #[serde(rename = "goal.clear")]
    GoalClear {},
    #[serde(rename = "interaction.ask.respond")]
    InteractionAskRespond {
        interaction_id: String,
        answers: Vec<AskAnswer>,
    },
    #[serde(rename = "interaction.ask.dismiss")]
    InteractionAskDismiss { interaction_id: String },
    #[serde(rename = "tool.permission.respond")]
    ToolPermissionRespond {
        tool_call_id: String,
        approved: bool,
        #[serde(default)]
        trust_folder: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<qaqh_ringing_contract::fact::PermissionGrantScope>,
    },
    /// 执行会话统一控制(spec §6.2):interrupt 是中断请求;target 必须是
    /// `CommandTarget::ExecSession`。accepted 仅代表受理;最终事实由
    /// exec_session_finished 或读取相同 ExecSessionView 确认。
    #[serde(rename = "exec_session.interrupt")]
    ExecSessionInterrupt {},
    /// 执行会话进程树终止;共用执行管理器与 owner,不另建 kill 注册表。
    #[serde(rename = "exec_session.terminate")]
    ExecSessionTerminate {},
    #[serde(rename = "provider.list")]
    ProviderList {},
    /// 内置 provider 预设静态表（Spec §3.2）：设置页「选预设」的数据源，
    /// 只读，选中的默认值由前端复制进 provider.upsert 落目录。
    #[serde(rename = "provider.presets.list")]
    ProviderPresets {},
    #[serde(rename = "provider.upsert")]
    ProviderUpsert {
        id: String,
        provider: ProviderUpsertDto,
    },
    #[serde(rename = "provider.delete")]
    ProviderDelete { id: String },
    #[serde(rename = "provider.model.upsert")]
    ProviderModelUpsert {
        provider_id: String,
        model_id: String,
        model: qaqh_profile::ModelDef,
    },
    #[serde(rename = "provider.model.delete")]
    ProviderModelDelete {
        provider_id: String,
        model_id: String,
    },
    #[serde(rename = "model.selection.set_default")]
    ModelSelectionSetDefault {
        selection: qaqh_profile::ModelSelection,
    },
    #[serde(rename = "config.save")]
    ConfigSave { patch: serde_json::Value },
    #[serde(rename = "config.set_permission_level")]
    ConfigSetPermissionLevel { level: u8 },
    #[serde(rename = "workspace.set")]
    WorkspaceSet { path: String },
    #[serde(rename = "workspace.create")]
    WorkspaceCreate { path: String },
    #[serde(rename = "workspace.rename")]
    WorkspaceRename { title: String },
    #[serde(rename = "workspace.delete")]
    WorkspaceDelete {},
    #[serde(rename = "workspace.move_session")]
    WorkspaceMoveSession { workspace_id: String },
    #[serde(rename = "workspace.detach")]
    WorkspaceDetach {},
    #[serde(rename = "todo.set")]
    TodoSet { args: serde_json::Value },
    #[serde(rename = "todo.cancel")]
    TodoCancel { id: String },
    #[serde(rename = "plan.action")]
    PlanAction {
        item_id: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_comment: Option<String>,
    },
    #[serde(rename = "diagnostics.memory.start")]
    DiagnosticsMemoryStart {},
    #[serde(rename = "diagnostics.memory.stop")]
    DiagnosticsMemoryStop {},
}

impl RingingCommand {
    pub fn name(&self) -> &'static str {
        match self {
            Self::SessionCreate { .. } => "session.create",
            Self::SessionSettingsPatch { .. } => "session.settings.patch",
            Self::SessionResume {} => "session.resume",
            Self::SessionAttach {} => "session.attach",
            Self::SessionClose {} => "session.close",
            Self::SessionRename { .. } => "session.rename",
            Self::SessionArchive {} => "session.archive",
            Self::SessionUnarchive {} => "session.unarchive",
            Self::SessionDelete {} => "session.delete",
            Self::SessionShutdown => "session.shutdown",
            Self::AgentReloadConfig => "agent.reload_config",
            Self::ConversationSendMessage(_) => "conversation.send_message",
            Self::ConversationCancel { .. } => "conversation.cancel",
            Self::ConversationTruncate { .. } => "conversation.truncate",
            Self::GoalSet { .. } => "goal.set",
            Self::GoalGet {} => "goal.get",
            Self::GoalClear {} => "goal.clear",
            Self::InteractionAskRespond { .. } => "interaction.ask.respond",
            Self::InteractionAskDismiss { .. } => "interaction.ask.dismiss",
            Self::ToolPermissionRespond { .. } => "tool.permission.respond",
            Self::ExecSessionInterrupt {} => "exec_session.interrupt",
            Self::ExecSessionTerminate {} => "exec_session.terminate",
            Self::ProviderList { .. } => "provider.list",
            Self::ProviderPresets { .. } => "provider.presets.list",
            Self::ProviderUpsert { .. } => "provider.upsert",
            Self::ProviderDelete { .. } => "provider.delete",
            Self::ProviderModelUpsert { .. } => "provider.model.upsert",
            Self::ProviderModelDelete { .. } => "provider.model.delete",
            Self::ModelSelectionSetDefault { .. } => "model.selection.set_default",
            Self::ConfigSave { .. } => "config.save",
            Self::ConfigSetPermissionLevel { .. } => "config.set_permission_level",
            Self::WorkspaceSet { .. } => "workspace.set",
            Self::WorkspaceCreate { .. } => "workspace.create",
            Self::WorkspaceRename { .. } => "workspace.rename",
            Self::WorkspaceDelete { .. } => "workspace.delete",
            Self::WorkspaceMoveSession { .. } => "workspace.move_session",
            Self::WorkspaceDetach { .. } => "workspace.detach",
            Self::TodoSet { .. } => "todo.set",
            Self::TodoCancel { .. } => "todo.cancel",
            Self::PlanAction { .. } => "plan.action",
            Self::DiagnosticsMemoryStart { .. } => "diagnostics.memory.start",
            Self::DiagnosticsMemoryStop { .. } => "diagnostics.memory.stop",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConversationSendMessage, RingingCommand};
    use qaqh_ringing_contract::fact::InputPurpose;

    #[test]
    fn conversation_send_message_is_a_flat_ringing_command() {
        let command = RingingCommand::ConversationSendMessage(ConversationSendMessage {
            text: "hello".into(),
            images: Vec::new(),
            attachments: None,
            message_id: None,
            input_purpose: InputPurpose::default(),
            as_system: false,
            inter_agent: None,
            subagent_terminal: None,
            widget_context: None,
        });
        let value = serde_json::to_value(&command).expect("serialize command");
        assert_eq!(value["type"], "conversation.send_message");
        assert_eq!(value["text"], "hello");
        assert!(value.get("message").is_none());

        let decoded: RingingCommand =
            serde_json::from_value(value).expect("deserialize flat command");
        assert!(matches!(
            decoded,
            RingingCommand::ConversationSendMessage(ConversationSendMessage { text, .. })
                if text == "hello"
        ));
    }
}
