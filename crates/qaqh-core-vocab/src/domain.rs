
use serde::{Deserialize, Serialize};

use crate::ids::{ContentHash, SessionId};
use crate::tool_catalog::JsonText;
use crate::tool_mode::ToolMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {

    #[default]
    Idle,

    Running,

    WaitingUser,

    Cancelling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTerminal {

    Completed,

    Failed { code: String, message: String },

    Cancelled { code: String },

    Interrupted { code: String },
}

impl TurnTerminal {

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Completed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageInfo {

    pub input_tokens: u64,

    pub output_tokens: u64,

    pub cached_input_tokens: Option<u64>,

    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentRef {

    Inline { text: String },

    Windowed {
        preview: String,
        start_offset: u64,
        total_bytes: u64,
    },

    Blob { hash: ContentHash, len: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionGrantScope {

    #[default]
    Once,

    Session,

    Persistent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {

    Active,

    Paused,

    Blocked,

    UsageLimited,

    BudgetLimited,

    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {

    Running,

    WaitingUser,

    Cancelling,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRouterProviderRouting {
    #[serde(default)]
    pub only: Vec<String>,
    #[serde(default)]
    pub allow_fallbacks: Option<bool>,
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub require_parameters: Option<bool>,
}

impl OpenRouterProviderRouting {
    pub fn is_empty(&self) -> bool {
        self.only.is_empty()
            && self.allow_fallbacks.is_none()
            && self.order.is_empty()
            && self.ignore.is_empty()
            && self.require_parameters.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelectionOptions {

    pub max_output_tokens: Option<u32>,

    pub reasoning_effort: Option<String>,

    pub native_web_search: Option<bool>,

    #[serde(default)]
    pub provider_routing: Option<OpenRouterProviderRouting>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {

    pub provider_id: String,

    pub model_id: String,

    pub options: ModelSelectionOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingOverride<T> {

    Use(T),

    #[default]
    Inherit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Wire {

    #[default]
    Chat,

    Responses,

    Messages,

    Gemini,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {

    #[default]
    ApiKey,

    ChatgptPlan,

    DeepseekAccount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecOutputSource {

    Stdout,

    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionEndStatus {

    Resolved,

    Expired,

    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRunStatus {

    Succeeded,

    Blocked,

    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFinish {

    Stop,

    ToolUse,

    MaxTokens,

    Error,

    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantBlockKind {

    Text,

    Reasoning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecisionKind {

    Approved,

    ApprovedForSession,

    Rejected,

    Answered,

    Dismissed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {

    User,

    System,

    Agent,

    Subagent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputPurpose {

    TriggerTurn,

    QueueOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {

    Text,

    FollowUp,

    InterAgent,

    SubagentTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {

    Auto,

    User,

    Tool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadataPatch {

    pub title: Option<String>,

    pub title_source: Option<TitleSource>,

    pub cwd: Option<String>,

    pub tool_mode: Option<ToolMode>,

    pub custom_tools: Option<Vec<String>>,

    pub model_selection: Option<SettingOverride<ModelSelection>>,

    pub requested_model_selection: Option<SettingOverride<ModelSelection>>,

    pub archived: Option<bool>,

    pub team_mode: Option<bool>,

    pub handoff_from_session_id: Option<SessionId>,

    pub handoff_sealed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItemView {

    pub id: String,

    pub title: String,

    pub description: String,
    pub status: TodoStatus,

    pub evidence: Option<String>,

    pub owner: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoListSnapshot {

    pub items: Vec<TodoItemView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeView {

    pub id: String,

    pub branch: String,

    pub path: String,

    pub owner_session_id: Option<String>,

    pub missing_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBindingView {

    pub worktree_id: String,

    pub branch: String,

    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSnapshot {

    pub source_root: String,

    pub branch: Option<String>,

    pub head_sha: Option<String>,

    pub detached: bool,

    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStatus {

    pub path: String,

    pub index: String,

    pub worktree: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetRef {

    pub id: String,

    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetContext {

    pub widget: WidgetRef,

    pub payload: JsonText,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_state_defaults_to_idle() {
        assert_eq!(ActivityState::default(), ActivityState::Idle);
    }

    #[test]
    fn only_completed_counts_as_success() {
        assert!(TurnTerminal::Completed.is_success());
        assert!(
            !TurnTerminal::Failed {
                code: "exit_nonzero".into(),
                message: "boom".into()
            }
            .is_success()
        );
        assert!(
            !TurnTerminal::Cancelled {
                code: "user".into()
            }
            .is_success()
        );
        assert!(
            !TurnTerminal::Interrupted {
                code: "daemon_restart".into()
            }
            .is_success()
        );
    }

    #[test]
    fn absent_usage_stays_absent_instead_of_zero() {
        let usage = UsageInfo {
            input_tokens: 12,
            output_tokens: 34,
            ..UsageInfo::default()
        };
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.reasoning_tokens, None);
    }

    #[test]
    fn content_ref_keeps_big_payloads_out_of_the_frame() {
        let ref_ = ContentRef::Blob {
            hash: ContentHash::from_bytes([7u8; 32]),
            len: 200 * 1024 * 1024,
        };
        match ref_ {
            ContentRef::Blob { len, .. } => assert_eq!(len, 200 * 1024 * 1024),
            _ => panic!("必须是外置引用"),
        }
    }
}
