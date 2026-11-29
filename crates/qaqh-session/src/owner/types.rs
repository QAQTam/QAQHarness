//! 泵消息与结算载荷(owner 域共享类型,自旧 `owner.rs` 领域拆分)。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use qaqh_core_vocab::ExecSessionState;
use qaqh_ringing_v3::{CodeDeltaView, ToolArtifactView, ToolEffectView, ToolFailureView, ToolMetricsView};

use super::pump::OwnerPump;
use crate::db::DbError;

/// ADR-0030:泵侧合帧窗口与批字节帽。常量,不设配置面(ADR-0029 决策 6 同律)。
/// 窗口自批内首条起算;洪峰下先被字节帽切断,窗口只兜低频尾批。
pub(crate) const EXEC_OUTPUT_COALESCE_WINDOW: Duration = Duration::from_millis(20);
pub(crate) const EXEC_OUTPUT_COALESCE_MAX_BYTES: usize = 256 * 1024;

/// 工具终态输出直存 inline 的字节上限;超过即外置进 `session_contents`,
/// 行与事件只带 ref(见 [`OwnerMsg::Settle`])。阈值取 32 KiB:edit/write 的
/// 回执与小 diff 保持 inline 即得,只有真正的大正文才走按需拉取。
pub(crate) const TOOL_OUTPUT_INLINE_MAX_BYTES: usize = 32 * 1024;

/// 泵请求的 future 形态。`'static` + `Send`:请求闭包拿到的是
/// `Arc<OwnerPump>`(泵字段本就全是 `Arc`/`Sender`),因此 future 不借调用方
/// 栈帧,直接进信箱由泵任务串行 `.await`。
pub(crate) type OwnerRequestFuture = Pin<Box<dyn Future<Output = Result<(), DbError>> + Send>>;

/// 泵请求:提交 + 发布打包在异步闭包里,由泵任务串行执行。
/// 返回 `Err` 时由泵记 error log;闭包内部必须保证"先落库、后 emit"。
pub(crate) type OwnerRequest = Box<dyn FnOnce(std::sync::Arc<OwnerPump>) -> OwnerRequestFuture + Send>;

pub(crate) enum OwnerMsg {
    Request(OwnerRequest),
    /// 无执行会话的普通工具输出增量(v3 `ToolOutputDelta`;流别由采集端定序,
    /// V3 wire 无流别字段)。
    Output {
        call_id: String,
        text: String,
        queued: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    },
    /// 工具终态:落库行 + `ToolCallUpdated` 事件的共同来源(spec §2)。
    Settle(Box<ToolSettlement>),
    /// 执行会话建立/迁移(v3 `ExecSessionUpdated` 单事件表达)。
    ExecSessionUpsert(Box<ExecSessionUpsert>),
    /// 执行会话输出增量(采集端已定序;owner 只做事件分配与合帧)。
    ExecSessionOutput {
        exec_session_id: String,
        start_offset: u64,
        end_offset: u64,
        text: String,
        next_offset: u64,
        /// 采集端每批克隆一次的 Arc 共享水位(ADR-0030 补充决策):
        /// 信箱积压时 preview 只有一份物理拷贝,泵合帧只取批内末条。
        output_preview: std::sync::Arc<str>,
        preview_start_offset: u64,
        capture_omitted_bytes: u64,
        stream_dropped_bytes: u64,
    },
    /// 执行会话终态:一次性落库 + `ExecSessionUpdated`。
    ExecSessionSettle(Box<ExecSessionSettlement>),
}

/// Metadata writes share the session pump and revision boundary.
#[derive(Debug, thiserror::Error)]
pub enum MetadataPatchError {
    #[error("session {session_id} not found")]
    NotFound { session_id: String },
    #[error("settings revision conflict: expected {expected}, current {actual}")]
    RevisionConflict { expected: u64, actual: u64 },
    #[error("{0}")]
    Storage(String),
}

/// 工具终态结算载荷(v4.10 P5-1 新签名):行与 `ToolCallUpdated` 事件的共同
/// 来源;`view`/`failure` 由 `project_v3_view`/`project_v3_failure` 生产后直传
/// (spec §2 禁止占位/中转旧契约)。
pub struct ToolSettlement {
    pub call_id: String,
    pub tool_name: String,
    pub args_json: Option<String>,
    /// 终态词表:'succeeded'|'failed'|'cancelled'|'indeterminate'。
    pub status: &'static str,
    pub output_text: Option<String>,
    pub output_truncated: bool,
    pub diff_text: Option<String>,
    pub metrics: Option<ToolMetricsView>,
    pub code_delta: Option<CodeDeltaView>,
    pub effects: Vec<ToolEffectView>,
    pub view: Option<ToolArtifactView>,
    pub failure: Option<ToolFailureView>,
    pub exec_session_id: Option<String>,
    pub interaction_id: Option<String>,
}

/// 执行会话建立/非终态迁移载荷(process-tools 状态机 vocab `ExecSessionState`
/// 一比一上报;归属空串回落宿主会话)。
pub struct ExecSessionUpsert {
    pub exec_session_id: String,
    pub owner_session_id: String,
    pub origin_turn_id: Option<String>,
    pub origin_call_id: Option<String>,
    pub tty: bool,
    pub command: String,
    pub cwd: Option<String>,
    pub state: ExecSessionState,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub next_offset: u64,
    pub output_complete: bool,
    pub output_preview: String,
    pub preview_start_offset: u64,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
}

/// 执行会话终态载荷:状态、完整性信息与最终输出引用(spec §8.2/§9.1)。
pub struct ExecSessionSettlement {
    pub exec_session_id: String,
    /// vocab `ExecSessionState` 终态。
    pub state: ExecSessionState,
    pub finished_at_ms: i64,
    pub output_complete: bool,
    /// 终态权威输出的 session_contents 引用(可空:无输出或外部化失败)。
    pub output_content_id: Option<String>,
    /// Captured head/tail transcript persisted atomically with the terminal row.
    pub output_text: Option<String>,
    pub output_truncated: bool,
    /// 有界尾窗摘要(≤16 KiB,UTF-8 边界)。
    pub output_preview: String,
    pub preview_start_offset: u64,
}
