//! 纯净域枚举（`ADR-0042` 铁律 1）：`ActivityState` / `TurnTerminal` / `UsageInfo` /
//! `ContentRef`。
//!
//! "纯净"指**没有任何协议外衣**：不藏动态 JSON `Value`、不带通道/序号/连接
//! 元数据、不区分"哪个客户端看的版本"。这些是业务事实本身，`postcard` 直接编码。
//!
//! **与 V2 的关系**：V2 真源已随 v4.10 P5-4 契约清零退役（历史形状见 git 史，
//! `1C′` 纪律），本模块**不**提供 V2 ↔ V3 转换层——那正是宪法 #5 判死的懒政。
//! V3 的投影由 `v3_server` 在后端单向构造（`v4.6 P3-4`），V2 在 `v4.9` 物理处决。

use serde::{Deserialize, Serialize};

use crate::ids::{ContentHash, SessionId};
use crate::tool_catalog::JsonText;
use crate::tool_mode::ToolMode;

/// 会话活动状态（决定前端"正在想 / 等你 / 正在停"的转动指示）。
///
/// 变体集合刻意与 V2 事实层同构（`Idle` / `Running` / `WaitingUser` / `Cancelling`）：
/// 状态机没变，只是表达换成了二进制强类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    /// 无回合在跑。
    #[default]
    Idle,
    /// 回合执行中（模型在产 token 或工具在跑）。
    Running,
    /// 卡在等用户（审批 / Ask / 用户输入）。
    WaitingUser,
    /// 正在取消，尚未收口。
    Cancelling,
}

/// 回合终态（**终态一旦成立不可回退**；失败携带可诊断的错误码与文案）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTerminal {
    /// 正常完成。
    Completed,
    /// 失败；`code` 是稳定机读码，`message` 是给人看的文案。
    Failed { code: String, message: String },
    /// 被取消（用户 / 条件），细分原因走 `code`。
    Cancelled { code: String },
    /// 被中断（守护进程重启 / 执行丢失），`code` 标出是哪一类。
    Interrupted { code: String },
}

impl TurnTerminal {
    /// 是否成功终态（唯一"没出事"的终态）。
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// token 用量（`None` = 上游没给这份数据，**不是 0**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageInfo {
    /// 输入 token。
    pub input_tokens: u64,
    /// 输出 token。
    pub output_tokens: u64,
    /// 命中前缀缓存的输入 token（上游未报告时 `None`）。
    pub cached_input_tokens: Option<u64>,
    /// 推理 token（上游未报告时 `None`）。
    pub reasoning_tokens: Option<u64>,
}

/// 内容引用：**小内容内联，大内容外置**（`ADR-0042` 铁律"保护前端帧率与内存预算"）。
///
/// 前端只做薄投影：拿到 `Inline` 直接渲染，拿到 `Blob` 去引用的位置按需拉取。
/// 这与 V2 的 `ContentRef` 同精神但不共享类型——V3 的 blob 以 [`ContentHash`]
/// 定址，天然内容寻址、天然去重。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentRef {
    /// 内联全文（小内容；上限由投影方按帧预算把关）。
    Inline { text: String },
    /// 有界尾窗 + 偏移（权威全文另有出处，如 exec 的 append-only 日志）。
    Windowed {
        preview: String,
        start_offset: u64,
        total_bytes: u64,
    },
    /// 内容寻址外置（大输出走 blob 通道，`len` 用于前端预留进度）。
    Blob { hash: ContentHash, len: u64 },
}

/// 权限审批授予作用范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionGrantScope {
    /// 仅本次调用生效（单次凭证）。
    #[default]
    Once,
    /// 本对话默认授权（当前会话生命周期内同类调用自动放行）。
    Session,
    /// 持久信任（写入持久信任规则）。
    Persistent,
}

/// 会话持久目标状态机（六态同构）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// 活跃中（允许自动续跑）。
    Active,
    /// 已暂停（仅用户恢复）。
    Paused,
    /// 阻塞等待处置。
    Blocked,
    /// 触发用量配额限制。
    UsageLimited,
    /// 触发 token 预算上限。
    BudgetLimited,
    /// 已完成。
    Complete,
}

/// 回合执行子阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    /// 执行中（流式产出或工具运行）。
    Running,
    /// 等待用户输入。
    WaitingUser,
    /// 正在取消收口。
    Cancelling,
}

/// 模型选择附加参数（`None` = 沿用配置默认）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelectionOptions {
    /// 单次输出 token 上限。
    pub max_output_tokens: Option<u32>,
    /// 推理强度档位。
    pub reasoning_effort: Option<String>,
    /// 原生联网检索开关。
    pub native_web_search: Option<bool>,
}

/// 会话级模型绑定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    /// 服务商 id。
    pub provider_id: String,
    /// 模型 id。
    pub model_id: String,
    /// 覆盖选项。
    pub options: ModelSelectionOptions,
}

/// 可继承设置统一表达：`Use(v)` 明确覆盖，`Inherit` 退回上层默认。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingOverride<T> {
    /// 明确覆写。
    Use(T),
    /// 清除覆盖、继承默认。
    #[default]
    Inherit,
}

/// 端点线缆协议类别（与 `qaqh-profile` 预设及 `ProviderDef` 同源，纯值枚举）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Wire {
    /// OpenAI Chat Completions (`/chat/completions`)。
    #[default]
    Chat,
    /// OpenAI Responses (`/responses`)。
    Responses,
    /// Anthropic Messages (`/v1/messages`)。
    Messages,
    /// Google Gemini (`generateContent`)。
    Gemini,
}

/// 端点凭据来源类别。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    /// 常规 BYOK API 密钥。
    #[default]
    ApiKey,
    /// ChatGPT 套餐 OAuth 共享。
    ChatgptPlan,
    /// DeepSeek 官方账号 OAuth。
    DeepseekAccount,
}

// ── P5-0 冻结：工具/会话共用稳定枚举与视图（自旧公共契约 crate 归口，
//    一次性归口进本 crate；零动态 JSON 值、零跳过空值属性）──

/// 执行会话输出块来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecOutputSource {
    /// 标准输出。
    Stdout,
    /// 标准错误。
    Stderr,
}

/// 交互（审批/Ask）结束状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionEndStatus {
    /// 已处置（批准/拒绝/回答）。
    Resolved,
    /// 超时失效。
    Expired,
    /// 被取消。
    Cancelled,
}

/// Hook 运行结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookRunStatus {
    /// 执行成功且未拦截。
    Succeeded,
    /// 执行成功但拦截了本次动作（阻断语义）。
    Blocked,
    /// 执行失败。
    Failed,
}

/// Provider 侧回合收尾原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFinish {
    /// 正常收尾，内容完整。
    Stop,
    /// 停下来调用工具。
    ToolUse,
    /// token 上限截断。
    MaxTokens,
    /// Provider 报错。
    Error,
    /// 被取消。
    Cancelled,
}

/// 助手消息块类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantBlockKind {
    /// 可见回答文本。
    Text,
    /// 推理过程文本。
    Reasoning,
}

/// 权限决策类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecisionKind {
    /// 单次批准。
    Approved,
    /// 本会话批准。
    ApprovedForSession,
    /// 拒绝。
    Rejected,
    /// 已回答 Ask。
    Answered,
    /// 关闭/忽略（dismiss）。
    Dismissed,
}

/// 时间线参与方类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// 人类用户。
    User,
    /// 系统注入。
    System,
    /// 代理自身。
    Agent,
    /// 子代理。
    Subagent,
}

/// 待处理输入的目的地。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputPurpose {
    /// 立即触发一个回合。
    TriggerTurn,
    /// 仅入队不触发。
    QueueOnly,
}

/// 输入类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// 普通文本输入。
    Text,
    /// 回合内 follow-up。
    FollowUp,
    /// 跨代理消息。
    InterAgent,
    /// 子代理终态通知。
    SubagentTerminal,
}

/// 会话标题来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    /// 自动生成。
    Auto,
    /// 用户显式指定。
    User,
    /// 工具产出。
    Tool,
}

/// 会话元数据补丁：`None` 字段表示"不改"，`Some` 表示"覆写"。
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
    /// 自定义工具清单。
    pub custom_tools: Option<Vec<String>>,
    /// 模型选择覆盖。
    pub model_selection: Option<SettingOverride<ModelSelection>>,
    /// 请求中的模型选择覆盖（生效前的待决值）。
    pub requested_model_selection: Option<SettingOverride<ModelSelection>>,
    /// 归档标记。
    pub archived: Option<bool>,
    /// 团队模式标记。
    pub team_mode: Option<bool>,
    /// 交接来源会话 id。
    pub handoff_from_session_id: Option<SessionId>,
    /// 交接封箱时刻（毫秒）。
    pub handoff_sealed_at_ms: Option<u64>,
}

/// todo 状态（JSON 面 snake_case；与原 `status: String` 词表逐字节一致，
/// postcard 按序号编码不受影响）。全仓唯一权威（D1-1 §3.1 四合一收敛）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

/// todo 单项视图（全仓唯一权威形状；workspace / ringing-v3 / tool-core
/// 三处重复定义已物理清剿，统一 `pub use` 本定义）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItemView {
    /// 稳定条目 id（workspace TodoStore 主键，前端渲染 key / 血缘跳转锚）。
    pub id: String,
    /// 条目标题。
    pub title: String,
    /// 明细描述（可为空串，保持字段恒在场避免前端 Option 分支）。
    pub description: String,
    pub status: TodoStatus,
    /// 完成证据（可选）。
    pub evidence: Option<String>,
    /// 多代理团队归属者（单代理为 `None`）。
    pub owner: Option<String>,
}

/// todo 清单权威快照（整表替换语义）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoListSnapshot {
    /// 有序条目。
    pub items: Vec<TodoItemView>,
}

/// Worktree 视图（`worktree_list` 行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeView {
    /// worktree id。
    pub id: String,
    /// 完整分支名。
    pub branch: String,
    /// worktree 绝对路径。
    pub path: String,
    /// 占用会话（`None` = 空闲可绑定）。
    pub owner_session_id: Option<String>,
    /// 目录缺失（残废 worktree）。
    pub missing_dir: bool,
}

/// Worktree 绑定视图（绑定成功回执）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBindingView {
    /// worktree id。
    pub worktree_id: String,
    /// 完整分支名。
    pub branch: String,
    /// worktree 绝对路径。
    pub path: String,
}

/// `git.snapshot` 读模型：源工作区的 branch/head/dirty 最小消费面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSnapshot {
    /// 源工作区根。
    pub source_root: String,
    /// 当前分支（`None` = detached HEAD 或无提交）。
    pub branch: Option<String>,
    /// HEAD 哈希（`None` = 无提交）。
    pub head_sha: Option<String>,
    /// 是否 detached HEAD。
    pub detached: bool,
    /// 是否有未提交变更（porcelain 含未跟踪）。
    pub dirty: bool,
}

/// 单文件 git 状态（porcelain 双列原值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStatus {
    /// 相对路径。
    pub path: String,
    /// index 列。
    pub index: String,
    /// worktree 列。
    pub worktree: String,
}

/// Widget 引用（结构化可视化的最小寻址面）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetRef {
    /// widget id。
    pub id: String,
    /// widget 类别。
    pub kind: String,
}

/// Widget→模型的结构化上下文回流（载荷是原始文本，解释权在接收层）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetContext {
    /// widget 引用。
    pub widget: WidgetRef,
    /// 载荷全文（[`JsonText`] 搬运工，不解释）。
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
