//! 桥消息面：GPUI ↔ 桥线程的强类型信封（载荷全是 V3 强类型，零业务语义翻译）。
//!
//! 从 `bridge.rs` 拆出以守住 `check-capabilities.py` 的 650 行硬闸（ADR-0042）；
//! `bridge.rs` 只做 `pub use` 薄接线，外部路径 `bridge::BridgeMsg` 不变。

use std::path::PathBuf;
use std::sync::Arc;

use qaqh_protocol::{
    AccountRequest, AccountResponse, CommandRequest, CommandResponse, ConfigRequest, ConfigResponse,
    ContentHash, ContentRef, DaemonEvent, FsRequest, FsResponse, GitxRequest, GitxResponse,
    MarketplaceRequest, MarketplaceResponse, McpRequest, McpResponse, SessionEventFrame, SessionId,
    SessionRequest, SessionResponse, SessionSnapshot, SessionSummary, ShellRequest, ShellResponse,
    ShellView, SystemRequest, SystemResponse, ToolCatalogRequest, ToolCatalogResponse,
    TranscriptPage, TurnId, WorkspaceEntry, WorkspaceRequest, WorkspaceResponse,
};

use super::{ConnectionState, PreparedAttachment, ShellUiStatus, StreamProgress};

/// 桥 → GPUI 方向的消息（载荷全是 V3 强类型）。
pub enum BridgeMsg {
    /// Executor ownership：旧连接的回调一律丢弃。
    FromConnection(u64, Box<BridgeMsg>),
    Connection(ConnectionState),
    /// 人类可读状态行（命令受理/失败报告）。
    Line(String),
    /// 名册（`session.list`）。
    Sessions(Vec<SessionSummary>),
    /// 工作区分组（`workspace.list`）。
    Workspaces(Vec<WorkspaceEntry>),
    /// 首屏/重灌快照（尾部窗口）。
    Snapshot(Box<SessionSnapshot>),
    /// 向上翻页结果。
    Transcript(Box<TranscriptPage>),
    /// 会话事件帧（**前端状态唯一真相源**）。
    Event(SessionId, SessionEventFrame),
    /// 守护进程全局事件（名册/工作区/配置/MCP 的实时变更，替代轮询）。
    Daemon(DaemonEvent),
    /// 单流体检迁移。
    Stream(SessionId, StreamProgress),
    /// 会话域回执（UI 自己构造请求，自己解释回执）。
    Session(Result<SessionResponse, String>),
    /// 命令域回执。
    Command {
        session_id: Option<SessionId>,
        command_id: String,
        result: Result<CommandResponse, String>,
    },
    Config(Result<ConfigResponse, String>),
    System(Result<SystemResponse, String>),
    Account(Result<AccountResponse, String>),
    /// MCP 管理面回执（全局快照 / 增删 / 单服启停 / 探活）。
    Mcp(Result<McpResponse, String>),
    /// 市场与插件回执（检索 / 安装 / 卸载 / 启停 / 市场注册）。
    Marketplace(Result<MarketplaceResponse, String>),
    Workspace(Result<WorkspaceResponse, String>),
    /// 文件系统域回执（始终携带 `session_id` + `request_id`，防止多会话 id 撞车且报错必解除 loading）。
    Fs {
        session_id: SessionId,
        request_id: u64,
        result: Result<FsResponse, String>,
    },
    /// Gitx 域回执（始终携带 `session_id` + `request_id`，防止多会话 id 撞车且报错必解除 loading）。
    Gitx {
        session_id: SessionId,
        request_id: u64,
        result: Result<GitxResponse, String>,
    },
    ToolCatalog {
        session_id: SessionId,
        result: Result<ToolCatalogResponse, String>,
    },
    /// Shell 域回执（write/resize 等）。
    Shell(Result<ShellResponse, String>),
    /// `shell.list` 全量。
    Shells(Vec<ShellView>),
    /// `shell.open` 单条结果（UI 追加并聚焦）。
    ShellOpened(ShellView),
    /// `shell.close` 成功（UI 移除标签）。
    ShellRemoved(String),
    /// Shell PTY 下行原始字节（零拷贝直传终端模拟器）。
    ShellBytes { shell_id: String, bytes: bytes::Bytes },
    /// Shell 流生命周期。
    ShellStatus { shell_id: String, status: ShellUiStatus },
    /// Shell 操作/订阅失败。
    ShellError(String),
    /// 按内容哈希取回的内容（图片字节或文本）。
    Blob { hash: ContentHash, bytes: Vec<u8> },
    /// 附件上传完成。
    Attachment {
        session_id: SessionId,
        result: Result<PreparedAttachment, String>,
    },
    /// 引用内容审阅（diff 面板按需读全文）。
    ReviewContent {
        session_id: SessionId,
        turn: TurnId,
        request: usize,
        texts: Vec<Result<String, String>>,
    },
    /// 取消看门狗到点。
    Watchdog(String),
}

/// GPUI → 桥方向的请求。
pub enum BridgeRequest {
    Reconnect,
    /// 附着会话事件流（`since_seq` = 已收到的最后序号；`0` = 由服务端回放尾决定）。
    Select { session_id: SessionId, since_seq: u64 },
    RefreshRoster,
    /// 重灌快照 + todo + team。
    Refill(SessionId),
    /// 向上翻页。
    LoadTranscript {
        session_id: SessionId,
        before_ord: u64,
        limit: u32,
        timeline_epoch: u64,
    },
    /// 会话域直通（创建/重命名/归档/设置/目标/todo/team/技能目录……）。
    Session(SessionRequest),
    /// 命令域（`command_id` 是幂等键，重放返回原回执）。
    Command {
        command_id: String,
        request: CommandRequest,
    },
    Config(ConfigRequest),
    System(SystemRequest),
    Account(AccountRequest),
    /// MCP 管理面直通（RingingV3 第 13 域；密钥永不上线缆，只传键名与 Secret 引用）。
    Mcp(McpRequest),
    /// 市场与插件直通（Claude Code / Codex 双生态并集）。
    Marketplace(MarketplaceRequest),
    Workspace(WorkspaceRequest),
    /// 文件系统域直通（范围由会话授权根决定）。
    Fs {
        session_id: SessionId,
        request_id: u64,
        request: FsRequest,
    },
    /// Gitx 域直通（worktree / 状态 / 差异 / 全量提交）。
    Gitx {
        session_id: SessionId,
        request_id: u64,
        request: GitxRequest,
    },
    ToolCatalog(ToolCatalogRequest),
    /// Shell 域直通（`Open`/`Close`/`List` 由桥附带流订阅/退订副作用）。
    Shell(ShellRequest),
    /// 重建某 tab 的 PTY 订阅（`from_offset = 0` 表示清屏重建）。
    ShellAttach { shell_id: String, from_offset: u64 },
    /// 按内容哈希取回内容（图片字节或文本）。
    FetchBlob(ContentHash),
    /// 附件落盘读取 → `upload_blob`。
    AttachFile { session_id: SessionId, path: PathBuf },
    /// 内存字节直传 → `upload_blob`（剪贴板截图与本地暂存附件免落临时文件）。
    AttachBytes {
        session_id: SessionId,
        bytes: Arc<[u8]>,
        display_name: Option<String>,
    },
    /// 逐个内容引用取全文。
    ReviewContent {
        session_id: SessionId,
        turn: TurnId,
        request: usize,
        references: Vec<ContentRef>,
    },
    Watchdog { label: String, after_ms: u64 },
}
