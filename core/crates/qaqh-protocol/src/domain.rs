//! 会话域纯净枚举与只读视图（线缆词汇表的语义面）。
//!
//! 这里的类型统统是**跨端共享的词汇**：后端生产、前端投影，因此一律零 JSON 依赖、
//! 零传输实现耦合，并且**只增不改**——`postcard` 用位置编码，字段顺序即线缆顺序，
//! 任何重排都会让老读者错位解释。新增字段只能追加在末尾并配合
//! `protocol_rev` 递增。

use serde::{Deserialize, Serialize};

use crate::ids::{ContentHash, SessionId};
use crate::tool_catalog::JsonText;
use crate::tool_mode::ToolMode;

/// 会话活跃状态（顶部横幅与侧边栏指示灯）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    /// 空闲，可直接接收新输入。
    #[default]
    Idle,
    /// 正在跑回合。
    Running,
    /// 回合挂起等待用户（审批 / 提问）。
    WaitingUser,
    /// 正在取消中（已发出中断，尚未收敛）。
    Cancelling,
}

/// 回合终态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTerminal {
    /// 正常完成。
    Completed,
    /// 失败（带机器码与可读说明）。
    Failed {
        /// 稳定错误码。
        code: String,
        /// 可读错误说明。
        message: String,
    },
    /// 被取消。
    Cancelled {
        /// 取消原因码。
        code: String,
    },
    /// 被外部打断（如守护进程重启）。
    Interrupted {
        /// 打断原因码。
        code: String,
    },
}

impl TurnTerminal {
    /// 是否算成功终态（只有 [`TurnTerminal::Completed`] 算）。
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// 一轮交互的 token 用量（遥测口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageInfo {
    /// 输入 token 数。
    pub input_tokens: u64,
    /// 输出 token 数。
    pub output_tokens: u64,
    /// 命中缓存的输入 token 数（`None` 表示提供方未上报）。
    pub cached_input_tokens: Option<u64>,
    /// 推理 token 数（`None` 表示提供方未上报）。
    pub reasoning_tokens: Option<u64>,
}

/// 内容引用（大内容一律外置，绝不把洪峰塞进帧里）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentRef {
    /// 小段内联文本。
    Inline {
        /// 正文。
        text: String,
    },
    /// 窗口化预览：只带首屏切片与全量长度，后续按偏移分页取。
    Windowed {
        /// 首屏预览文本。
        preview: String,
        /// 预览对应的起始字节偏移。
        start_offset: u64,
        /// 全量字节数（分页分母）。
        total_bytes: u64,
    },
    /// 内容寻址 blob：只带哈希与长度，字节走 Blob 流或 blob 读取 RPC。
    Blob {
        /// 内容哈希。
        hash: ContentHash,
        /// 全量字节数。
        len: u64,
    },
}

/// 权限授予的作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionGrantScope {
    /// 仅本次（默认，最小授权）。
    #[default]
    Once,
    /// 本会话内有效。
    Session,
    /// 持久化到配置（跨会话有效）。
    Persistent,
}

/// 目标（goal）状态（与 `crates/qaqh-gate` 的 `update_goal` 语义一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// 进行中。
    Active,
    /// 用户显式暂停。
    Paused,
    /// 连续受阻。
    Blocked,
    /// 用量预算耗尽。
    UsageLimited,
    /// token 预算耗尽。
    BudgetLimited,
    /// 已达成。
    Complete,
}

/// 回合阶段（与 [`ActivityState`] 分开：这里是回合内部相位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    /// 执行中。
    Running,
    /// 等待用户响应。
    WaitingUser,
    /// 取消收敛中。
    Cancelling,
}

/// OpenRouter 提供方路由偏好（原样透传给提供方，不做本地裁剪）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRouterProviderRouting {
    /// 只允许这些提供方。
    #[serde(default)]
    pub only: Vec<String>,
    /// 是否允许回退到其他提供方。
    #[serde(default)]
    pub allow_fallbacks: Option<bool>,
    /// 提供方优先顺序。
    #[serde(default)]
    pub order: Vec<String>,
    /// 排除这些提供方。
    #[serde(default)]
    pub ignore: Vec<String>,
    /// 是否要求提供方支持请求里的全部参数。
    #[serde(default)]
    pub require_parameters: Option<bool>,
}

impl OpenRouterProviderRouting {
    /// 是否所有字段都未设置（用于"无路由偏好就别上送"的判定）。
    pub fn is_empty(&self) -> bool {
        self.only.is_empty()
            && self.allow_fallbacks.is_none()
            && self.order.is_empty()
            && self.ignore.is_empty()
            && self.require_parameters.is_none()
    }
}

/// 模型选择的可选调参项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelectionOptions {
    /// 输出 token 上限。
    pub max_output_tokens: Option<u32>,
    /// 推理强度档位（提供方自定义字符串）。
    pub reasoning_effort: Option<String>,
    /// 是否启用模型原生联网搜索。
    pub native_web_search: Option<bool>,
    /// OpenRouter 提供方路由偏好。
    #[serde(default)]
    pub provider_routing: Option<OpenRouterProviderRouting>,
}

/// 模型选择（提供方 + 模型 + 调参项）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    /// 提供方 id。
    pub provider_id: String,
    /// 模型 id。
    pub model_id: String,
    /// 调参项。
    pub options: ModelSelectionOptions,
}

/// 设置项的显式覆盖语义（`Use` 覆盖 / `Inherit` 继承上一层）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingOverride<T> {
    /// 用给定值覆盖。
    Use(T),
    /// 继承上一层设置（默认）。
    #[default]
    Inherit,
}

/// 提供方线缆协议（决定请求/响应编解码形状）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Wire {
    /// OpenAI Chat Completions 形状。
    #[default]
    Chat,
    /// OpenAI Responses 形状。
    Responses,
    /// Anthropic Messages 形状。
    Messages,
    /// Google Gemini 形状。
    Gemini,
}

/// 凭据来源（决定鉴权方式与可用模型面）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    /// 普通 API Key（默认）。
    #[default]
    ApiKey,
    /// ChatGPT 订阅态（OAuth）。
    ChatgptPlan,
    /// DeepSeek 账号态。
    DeepseekAccount,
}

/// 执行输出的来源流。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecOutputSource {
    /// 标准输出。
    Stdout,
    /// 标准错误。
    Stderr,
}

/// 交互（审批 / 提问）的结束状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionEndStatus {
    /// 已获答复并正常结束。
    Resolved,
    /// 超时过期。
    Expired,
    /// 被取消。
    Cancelled,
}

/// 钩子运行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRunStatus {
    /// 成功。
    Succeeded,
    /// 被钩子拦截（阻断后续动作）。
    Blocked,
    /// 钩子自身失败。
    Failed,
}

/// 提供方流式响应的结束原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFinish {
    /// 自然结束。
    Stop,
    /// 因工具调用而结束。
    ToolUse,
    /// 达到输出 token 上限。
    MaxTokens,
    /// 提供方返回错误。
    Error,
    /// 被取消。
    Cancelled,
}

/// 助手输出块的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantBlockKind {
    /// 正文文本。
    Text,
    /// 推理过程。
    Reasoning,
}

/// 权限/提问交互的决策种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecisionKind {
    /// 本次批准。
    Approved,
    /// 本会话内批准。
    ApprovedForSession,
    /// 始终允许（仅限当前工作区/目标目录持久化，非全局放开）。
    ApprovedAlways,
    /// 拒绝。
    Rejected,
    /// 已回答（提问类交互）。
    Answered,
    /// 用户忽略/关闭。
    Dismissed,
}

/// 时间线块或输入的发起者类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// 用户。
    User,
    /// 系统（提示 / 横幅）。
    System,
    /// 主代理。
    Agent,
    /// 子代理。
    Subagent,
}

/// 用户输入的种类（决定回合如何被触发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// 普通文本输入。
    Text,
    /// 回合进行中的追加输入。
    FollowUp,
    /// 跨代理消息。
    InterAgent,
    /// 子代理终态通知。
    SubagentTerminal,
}

/// 会话标题的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    /// 模型自动生成。
    Auto,
    /// 用户手改。
    User,
    /// 工具写入（如 `set_title`）。
    Tool,
}

/// 会话元数据增量补丁（`None` = 不改该字段）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadataPatch {
    /// 标题。
    pub title: Option<String>,
    /// 标题来源。
    pub title_source: Option<TitleSource>,
    /// 工作目录。
    pub cwd: Option<String>,
    /// 工具模式。
    pub tool_mode: Option<ToolMode>,
    /// 自定义工具白名单。
    pub custom_tools: Option<Vec<String>>,
    /// 生效中的模型选择。
    pub model_selection: Option<SettingOverride<ModelSelection>>,
    /// 用户请求的模型选择（可能与生效值不同）。
    pub requested_model_selection: Option<SettingOverride<ModelSelection>>,
    /// 是否归档。
    pub archived: Option<bool>,
    /// 是否开启团队模式。
    pub team_mode: Option<bool>,
    /// 交棒来源会话 id。
    pub handoff_from_session_id: Option<SessionId>,
    /// 交棒封板时刻（毫秒）。
    pub handoff_sealed_at_ms: Option<u64>,
}

/// 待办事项状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// 待办。
    Pending,
    /// 进行中。
    InProgress,
    /// 已完成。
    Completed,
    /// 已取消。
    Cancelled,
}

/// 待办事项视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItemView {
    /// 事项 id（01-99 零填充序号）。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 补充说明。
    pub description: String,
    /// 当前状态。
    pub status: TodoStatus,
    /// 完成证据（`status` 为完成时必填）。
    pub evidence: Option<String>,
    /// 归属者（代理路径或用户名）。
    pub owner: Option<String>,
}

/// 会话绑定的 worktree 视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBindingView {
    /// worktree id。
    pub worktree_id: String,
    /// 分支名。
    pub branch: String,
    /// 绝对路径。
    pub path: String,
}

/// git 快照（会话头部状态条）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSnapshot {
    /// 仓库根路径。
    pub source_root: String,
    /// 当前分支（游离头时为 `None`）。
    pub branch: Option<String>,
    /// HEAD 提交 sha。
    pub head_sha: Option<String>,
    /// 是否游离头。
    pub detached: bool,
    /// 工作树是否脏。
    pub dirty: bool,
}

/// 单个文件的 git 状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStatus {
    /// 相对仓库根的路径。
    pub path: String,
    /// 索引区状态字母（`git status --porcelain` 第一列）。
    pub index: String,
    /// 工作树状态字母（第二列）。
    pub worktree: String,
}

/// 内联可视组件引用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetRef {
    /// 组件 id。
    pub id: String,
    /// 组件种类。
    pub kind: String,
}

/// 内联可视组件的上下文载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetContext {
    /// 组件引用。
    pub widget: WidgetRef,
    /// 组件载荷（原始文本，由前端组件自行解析）。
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