//! App 状态机：输入路由、wire 事件消费、命令发送、覆盖层。
//!
//! 事件驱动（无轮询泵）：所有后端状态变化经 runtime 消息到达后立即生效，
//! UI 在同一帧内重绘。

/// 账号面（ChatGPT 套餐 / DeepSeek 账号）的纯状态与判定逻辑。
pub mod account;
mod account_ops;
pub(crate) mod anim;
/// 用系统浏览器打开授权页（只放行 http(s)）。
pub mod browser;
mod composer_ops;
pub(crate) mod conversation_transcript;
pub(crate) mod exec_panel;
pub(crate) mod export;
mod interaction;
pub(crate) mod keymap;
mod overlay_ops;
pub(crate) mod pager;
mod paste_guard;
/// 终端二维码（半块渲染）：`/remote` 页给手机扫码用。
pub mod qr;
/// `/remote` 页状态：远端直连目标与设备配对（见模块头的三条边界）。
pub mod remote;
pub(crate) mod remote_ops;
pub mod render_line;
pub mod session;
mod session_ops;
pub mod settings;
mod settings_ops;
pub mod sidebar_ops;
pub mod slash;
pub mod subagent;
pub mod team;
pub mod timeline_model;
pub(crate) mod transcript_view;
mod transcript_ops;
/// RingingV3 权威载荷的测试构造器（快照/事件/工具视图）。
#[cfg(test)]
pub(crate) mod v3_fixtures;

use self::keymap::{GlobalKey, ModalRoute};
use self::paste_guard::PasteGuard;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyEvent, MouseEvent};

use crate::app::slash::SlashCmd;
use crate::protocol::{
    ActivityState, BlockKind, CommandInteractionResolution, CommandRequest, CommandResponse,
    ConfigDto, ConfigRequest, ConfigResponse, ContentHash, ContentRef, ControlRequest,
    ControlResponse, ImageRefView, InputId, InteractionId, InteractionKind,
    InteractionView, PairingRequest, PairingResponse, SessionEvent, SessionEventFrame, SessionId,
    SessionRequest, SessionResponse, SessionSnapshot, SessionSummary, TeamOverview,
    TodoListSnapshot, TranscriptPage, TurnTerminal, WorkspaceEntry, WorkspaceId, WorkspaceRequest,
    WorkspaceResponse,
};
use crate::runtime::{ConnEvent, Runtime, RuntimeMsg, StreamKey};
use session::{
    AskPanel, AskQuestion, Composer, PermissionPanel, SessionState, StreamPhase,
    sync_streaming_from_timeline,
};
use team::TeamState;

// 单会话内存回合**不设硬上限**。
//
// 历史上这里有个 `TURNS_CAP = 400` 的计数切片。删除它的理由：
//
// 1. **已有内存节省机制，但不是活跃会话字节数的硬上限**：
//    - 后端：seal 后 offload 壳化（正文截 512、`tool.output`/`diff` 清空、
//      全文落 `ringing-offload` sidecar）。实测 daemon 快照 5e34cca4：
//      102 回合 / 71 已 offload，每回合 140KB → 10KB（14×）。
//    - 前端：最近 4 会话渲染缓存 LRU；块行 Arc 共享、只复制可见窗口。
//      当前仍缓存已加载块的渲染结果，不是“只保视口附近段”的完全虚拟化。
// 2. **计数切片会丢数据且违反「丢弃必须可见」**：整回合消失，比后端 offload
//    的「保留 512 字符预览 + 全文可回取」差。
// 3. **它是性能悬崖**：`cap_turns` 每回合从头部丢 1 个，配合旧的
//    `turn_idx` 编号会让每个回合的缓存键都失效（实测丢 1 个 → 19/19 全量重渲）。
//    现已改用稳定编号 `turn_number()` 消解；`cap_turns` 函数保留作兜底能力。

/// app 后台任务回传的结果。
// 大变体承载完整协议响应；Box 化属性能优化，推迟到独立任务（不影响正确性）。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum ActionResult {
    Bootstrap {
        session_id: String,
        result: Result<Box<SessionSnapshot>, String>,
    },
    /// 向上翻页（`SessionRequest::TranscriptPage`）的结果。
    Page {
        session_id: String,
        result: Result<Box<TranscriptPage>, String>,
    },
    /// 新建会话（`SessionResponse::Created` 携带权威摘要）。
    SessionCreated(Result<SessionSummary, String>),
    /// 工作区注册表快照（`WorkspaceRequest::List`）。
    Workspaces {
        result: Result<Vec<WorkspaceEntry>, String>,
    },
    /// 工作区命令（create/move/detach/set）的ack：Ok = 刷新注册表与会话列表。
    WorkspaceAck {
        label: &'static str,
        result: Result<(), String>,
    },
    /// 大内容按哈希取回（工具输出/附件预览）。
    Content {
        session_id: String,
        content_id: String,
        result: Result<String, String>,
    },
    /// 会话/命令域的一次性受理回执（调用方已把具体应答折成 `Result<(), _>`）。
    ///
    /// 只保留「成功/失败 + 标签」：V3 的受理语义是 `CommandResponse`（`Accepted`
    /// 表示已入队，真正开始由 `TurnStarted` 宣告），没有 V2 那套 receipt 轮询，
    /// 所以除新建会话外都不需要回执载荷。
    Ack {
        session_id: Option<String>,
        label: &'static str,
        result: Result<(), String>,
    },
    SessionList(Result<Vec<SessionSummary>, String>),
    /// `provider.list` 的 typed 结果（model_selection 的目录来源）。
    ProviderCatalog(Result<session::ProviderCatalog, String>),
    ConfigLoaded(Result<ConfigDto, String>),
    ConfigWrite {
        label: &'static str,
        /// 写后权威配置读模型（`PatchFull` 直返 `FullDocument` 解析结果；目录写口为 `None`，配置未变）。
        result: Result<Option<ConfigDto>, String>,
    },
    Uploaded {
        session_id: String,
        path: String,
        result: Result<ContentHash, String>,
    },
    /// `/remote`：一次性配对邀请（邀请码 + 到期时刻）。
    PairInvite(Result<session::PairInvite, String>),
    /// `/remote`：设备列表结果（内容不含 token 材料，可直接上屏）。
    Devices(Result<Vec<crate::protocol::DeviceView>, String>),
    /// `/remote`：吊销结果。`device_id` 随结果回传，用来精确清掉两步确认的置位——
    /// 失败时不能把用户的「再按一次确认」状态一起吞掉。
    DeviceRevoked {
        device_id: String,
        result: Result<(), String>,
    },
    /// `/remote`：换连接目标的重连结果（`Ok` 带目标描述，页面直接显示连上了哪)。
    RemoteReconnect {
        result: Result<String, String>,
    },
    Todos {
        session_id: String,
        result: Result<TodoListSnapshot, String>,
    },
    Team {
        session_id: String,
        result: Result<Box<TeamOverview>, String>,
    },
    /// 账号面（`siwc.*` / `dsaccount.*`）的一次服务调用结果。
    ///
    /// 载荷保持 `Value`：typed DTO 在 `account_ops` 里落地（解析失败必须可见，
    /// 而不是在这一层悄悄换成默认值）。
    Account(account_ops::AccountResult),
}

/// Toast 级别（纯展示层概念；v3 事件不再携带级别字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

// 小变体（Key/Mouse/Tick）与大负载变体混排；Box 化推迟到独立性能任务。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum AppMsg {
    Runtime(RuntimeMsg),
    Action(ActionResult),
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize,
    Tick,
    /// 终端窗口失去焦点：指针的 hover/pressed/capture 必须全部作废。
    ///
    /// 由终端输入层在收到 `Event::FocusLost` 时合成（spec §3.3 / P0-C-2）。
    FocusLost,
    /// 原生目录选择器关闭（`C` 注册工作区）：None = 用户取消。
    ///
    /// 选择器在独立线程上跑 Win32 IFileDialog（rfd + spawn_blocking），
    /// 结果经本帧回主循环——渲染线程绝不等待对话框。
    FolderPicked(Option<String>),
}

// ───────────────────────── ask 交互：结构化题目 ─────────────────────────
//
// RingingV3 把 Ask 题目做成 `InteractionView.questions: Vec<AskQuestionView>`
// 随交互帧直供（`ADR-0042`「开箱即渲染」）：本仓不再解析 ASK v1 散文，也没有
// 「正文畸形」这条失败路径。唯一需要兜底的是**零题目**——空面板会吞掉全部按键
// （见 `interaction::ask_key`），此时给一道自由文本题，让用户至少能交回文字。
fn ask_panel_from_view(interaction: &InteractionView) -> (session::AskMode, Vec<AskQuestion>) {
    let questions: Vec<AskQuestion> = interaction
        .questions
        .iter()
        .map(|question| AskQuestion {
            id: question.id.clone(),
            question: question.prompt.clone(),
            options: question.options.clone(),
            allow_custom: question.allow_free_text,
            multiple: question.multiple,
        })
        .collect();
    if questions.is_empty() {
        return (
            session::AskMode::Single,
            vec![AskQuestion {
                id: "q1".to_string(),
                question: if interaction.body.is_empty() {
                    interaction.title.clone()
                } else {
                    interaction.body.clone()
                },
                options: interaction.options.clone(),
                allow_custom: true,
                multiple: false,
            }],
        );
    }
    let mode = if questions.len() > 1 {
        session::AskMode::Batch
    } else {
        session::AskMode::Single
    };
    (mode, questions)
}

/// 后台任务取用的 API 句柄。
///
/// T-01 阶段 1.5 后本仓**不再持有自己的 HTTP 客户端**——连接生命周期、三条
/// 频道流、per-session_id v2 stream、命令面（`send_command`）与服务面
/// （`query`/`action`）全由 `qaqh-client` 一处承担，凭据热更新因此也只有一份。
#[derive(Clone)]
pub struct ApiCtx {
    /// `None` = 没有连接（只有 [`crate::runtime::Runtime::stub_for_test`] 的测试
    /// 替身会这样）。任务照常运行，取用连接时立刻返回 `Err`，而不是去碰 daemon。
    pub runtime: Option<Arc<Runtime>>,
}

/// 交互应答（permission / ask / plan）的 ack 上限。
///
/// **为什么单列这一类**：这三个命令会**乐观下架 modal**（`respond_*` 先把面板置空
/// 再发命令），所以 ack 永不返回时用户既看不到 modal、也看不到任何反馈——界面看起来
/// 「什么都没发生」。daemon 是同机进程，正常应答在毫秒级，超过这个上限就是故障，
/// 必须可见（B1：丢弃必须可见）。
///
/// **为什么不加在 `spawn_api` 上**：其余命令（compact / undo / session.delete …）
/// 可能合法地长耗时，一刀切会误伤。`spawn_api` 的注释早写了「今后如需统一超时……
/// 叠加在此处」，这里刻意**不**走那条路。
///
/// 后端对应钩子：`QAQH_TEST_INTERACTION_FAULT=permission-hang|ask-hang`
/// （见后端 `docs/spec/2026-09-23-TUI契约测试钩子-spec.md` §1.2）。
pub(crate) const INTERACTION_ACK_TIMEOUT: Duration = Duration::from_secs(10);

impl ApiCtx {
    /// 取出运行时；没有连接时给出可读的错误（测试替身路径）。
    fn runtime(&self) -> Result<&Arc<Runtime>, String> {
        self.runtime
            .as_ref()
            .ok_or_else(|| "无连接（测试替身）".to_string())
    }

    /// 控制面一问一答（**本仓唯一 RPC 出口**）。
    pub async fn call(&self, request: ControlRequest) -> Result<ControlResponse, String> {
        self.runtime()?.call(request).await
    }

    /// 会话 bootstrap（`SessionSnapshot` 原子恢复：块 + 工具 + 未决交互 + 执行会话）。
    pub async fn bootstrap(&self, session_id: &str) -> Result<Box<SessionSnapshot>, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        let mut last: Option<String> = None;
        // 新会话在首个事实落盘前可能尚未可见（`NotFound`）——这是**瞬态**，
        // 短退避重试而不是立刻报错。
        for _ in 0..120 {
            let request = SessionRequest::GetSessionSnapshot {
                session_id: session.clone(),
                tail_blocks: Self::BOOTSTRAP_TAIL_BLOCKS,
                tail_turns: Self::BOOTSTRAP_TAIL_TURNS,
            };
            match self.call(ControlRequest::Session(request)).await {
                Ok(ControlResponse::Session(SessionResponse::Snapshot(snapshot))) => {
                    return Ok(snapshot);
                }
                Ok(other) => return Err(format!("快照回执形状不符：{other:?}")),
                Err(error) => {
                    last = Some(error.clone());
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
        Err(format!(
            "bootstrap: 会话未在预期时间内物化（最后一次：{}）",
            last.unwrap_or_default()
        ))
    }

    /// 向上翻页（`StaleCursor` 由调用方重拉快照，绝不拼接假历史）。
    pub async fn transcript_page(
        &self,
        session_id: &str,
        before_ord: u64,
        limit: u32,
        timeline_epoch: u64,
    ) -> Result<Box<TranscriptPage>, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        match self
            .call(ControlRequest::Session(SessionRequest::TranscriptPage {
                session_id: session,
                before_ord,
                limit,
                timeline_epoch,
            }))
            .await?
        {
            ControlResponse::Session(SessionResponse::Page(page)) => Ok(page),
            other => Err(format!("翻页回执形状不符：{other:?}")),
        }
    }

    /// 会话列表（`include_archived` 由调用方按侧栏过滤口径决定）。
    pub async fn session_list(&self, include_archived: bool) -> Result<Vec<SessionSummary>, String> {
        match self
            .call(ControlRequest::Session(SessionRequest::List {
                include_archived,
            }))
            .await?
        {
            ControlResponse::Session(SessionResponse::Sessions(sessions)) => Ok(sessions),
            other => Err(format!("会话列表回执形状不符：{other:?}")),
        }
    }

    /// 投递用户输入。
    pub async fn send_prompt(
        &self,
        session_id: &str,
        input_id: &str,
        text: &str,
        attachments: Vec<ContentRef>,
        images: Vec<ImageRefView>,
    ) -> Result<CommandResponse, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        let input = InputId::new(input_id).map_err(|error| error.to_string())?;
        match self
            .call(ControlRequest::Command(CommandRequest::SendPrompt {
                session_id: session,
                input_id: input,
                text: text.to_string(),
                attachments,
                images,
            }))
            .await?
        {
            ControlResponse::Command(response) => Ok(response),
            other => Err(format!("发送回执形状不符：{other:?}")),
        }
    }

    /// 取消当前回合。
    pub async fn cancel_turn(&self, session_id: &str) -> Result<CommandResponse, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        match self
            .call(ControlRequest::Command(CommandRequest::CancelTurn {
                session_id: session,
            }))
            .await?
        {
            ControlResponse::Command(response) => Ok(response),
            other => Err(format!("取消回执形状不符：{other:?}")),
        }
    }

    /// 交互应答（审批 / 多题 Ask）。带 [`INTERACTION_ACK_TIMEOUT`] 上限：面板已
    /// 乐观下架，ack 永不返回时用户既看不到面板也看不到反馈。
    pub async fn respond_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        resolution: CommandInteractionResolution,
    ) -> Result<CommandResponse, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        let interaction =
            InteractionId::new(interaction_id).map_err(|error| error.to_string())?;
        let request = ControlRequest::Command(CommandRequest::RespondInteraction {
            session_id: session,
            interaction_id: interaction,
            resolution,
        });
        match tokio::time::timeout(INTERACTION_ACK_TIMEOUT, self.call(request)).await {
            Ok(Ok(ControlResponse::Command(response))) => Ok(response),
            Ok(Ok(other)) => Err(format!("交互回执形状不符：{other:?}")),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(format!(
                "应答超时（{}s 未收到 daemon 确认）",
                INTERACTION_ACK_TIMEOUT.as_secs()
            )),
        }
    }




    /// `todo` 快照（工作区页/仪表盘）。
    pub async fn todos(&self, session_id: &str) -> Result<TodoListSnapshot, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        match self
            .session_response(SessionRequest::GetTodos {
                session_id: session,
            })
            .await?
        {
            SessionResponse::Todos(todos) => Ok(todos),
            other => Err(format!("todo 回执形状不符：{other:?}")),
        }
    }

    /// 显式 StopTeam：统一取消全队（含 lead）在飞回合（`ADR-0053`）。
    pub async fn stop_team(&self, team_id: &str) -> Result<(), String> {
        match self
            .call(ControlRequest::Command(CommandRequest::StopTeam {
                team_id: team_id.to_owned(),
            }))
            .await?
        {
            ControlResponse::Command(CommandResponse::CancelAccepted) => Ok(()),
            other => Err(format!("StopTeam 回执形状不符：{other:?}")),
        }
    }

    /// Team 协作与任务板快照（roster / inbox / task board 的唯一权威来源）。
    pub async fn team(&self, session_id: &str) -> Result<Box<TeamOverview>, String> {
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        match self
            .session_response(SessionRequest::GetTeam {
                session_id: session,
            })
            .await?
        {
            SessionResponse::Team(team) => Ok(team),
            other => Err(format!("team 回执形状不符：{other:?}")),
        }
    }

    /// 会话域请求的通用出口（形状校验在调用方按变体落地）。
    pub async fn session_response(
        &self,
        request: SessionRequest,
    ) -> Result<SessionResponse, String> {
        match self.call(ControlRequest::Session(request)).await? {
            ControlResponse::Session(response) => Ok(response),
            other => Err(format!("会话回执形状不符：{other:?}")),
        }
    }

    /// 配置域请求。
    pub async fn config(&self, request: ConfigRequest) -> Result<ConfigResponse, String> {
        match self.call(ControlRequest::Config(request)).await? {
            ControlResponse::Config(response) => Ok(response),
            other => Err(format!("配置回执形状不符：{other:?}")),
        }
    }

    /// 工作区分组域请求。
    pub async fn workspace(&self, request: WorkspaceRequest) -> Result<WorkspaceResponse, String> {
        match self.call(ControlRequest::Workspace(request)).await? {
            ControlResponse::Workspace(response) => Ok(response),
            other => Err(format!("工作区回执形状不符：{other:?}")),
        }
    }

    /// 一次配对域调用。
    pub async fn pairing(&self, request: PairingRequest) -> Result<PairingResponse, String> {
        match self.call(ControlRequest::Pairing(request)).await? {
            ControlResponse::Pairing(response) => Ok(response),
            other => Err(format!("配对回执形状不符：{other:?}")),
        }
    }

    /// 上传附件/图片（内容寻址：`sha256(bytes)` 由客户端算，服务端复核）。
    pub async fn upload_content(&self, session_id: &str, data: Vec<u8>) -> Result<ContentHash, String> {
        let runtime = self.runtime()?;
        let client = runtime
            .client_opt()
            .ok_or_else(|| "无连接（测试替身）".to_string())?;
        let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
        client
            .upload_blob(&session, &data)
            .await
            .map_err(|error| error.to_string())
    }

    /// 按内容哈希取回正文（大工具输出、附件、图片字节）。
    pub async fn fetch_content(&self, hash: &ContentHash) -> Result<Vec<u8>, String> {
        let runtime = self.runtime()?;
        let client = runtime
            .client_opt()
            .ok_or_else(|| "无连接（测试替身）".to_string())?;
        client
            .fetch_blob(hash)
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(|error| error.to_string())
    }

    /// 首屏 bootstrap 的尾窗块预算（`timeline_tail`，后端按回合边界回退）。
    ///
    /// 长会话全量快照的解析/物化成本随回合数线性涨；400 块在典型会话里约几十
    /// 个回合，窗口外回合以「未载入存根」在场（编号/过滤不受影响，渲染为空），
    /// 正文由 `session.turn` 按 PageUp 批量取回（`load_older`）。
    const BOOTSTRAP_TAIL_BLOCKS: u32 = 400;

    /// 首屏 bootstrap 的尾窗回合预算（与块预算一起给出，两侧都按回合边界回退）。
    const BOOTSTRAP_TAIL_TURNS: u32 = 80;

    /// 申请一次性配对邀请（默认 120 秒有效）。二维码由 `/remote` 页渲染。
    pub async fn create_pair_invite(&self, ttl_ms: u64) -> Result<session::PairInvite, String> {
        match self
            .pairing(PairingRequest::CreateInvite { ttl_ms })
            .await?
        {
            PairingResponse::Invite {
                code,
                expires_at_ms,
            } => Ok(session::PairInvite {
                code,
                expires_at_ms,
            }),
            other => Err(format!("配对邀请回执形状不符：{other:?}")),
        }
    }

    /// 已配对设备列表（不含任何令牌材料）。
    pub async fn list_devices(&self) -> Result<Vec<crate::protocol::DeviceView>, String> {
        match self.pairing(PairingRequest::ListDevices).await? {
            PairingResponse::Devices(devices) => Ok(devices),
            other => Err(format!("设备列表回执形状不符：{other:?}")),
        }
    }

    /// 吊销设备（**即踢流**：`ADR-0042` 铁律 5）。
    pub async fn revoke_device(&self, device_id: &str) -> Result<(), String> {
        match self
            .pairing(PairingRequest::RevokeDevice {
                device_id: device_id.to_string(),
            })
            .await?
        {
            PairingResponse::Revoked => Ok(()),
            other => Err(format!("吊销回执形状不符：{other:?}")),
        }
    }

    /// 服务商与模型目录（`ConfigRequest::ListProviders`，配置修订号随回执给出）。
    pub async fn provider_catalog(&self) -> Result<session::ProviderCatalog, String> {
        match self.config(ConfigRequest::ListProviders).await? {
            ConfigResponse::Providers { raw, revision } => {
                let mut catalog: session::ProviderCatalog = serde_json::from_str(raw.as_str())
                    .map_err(|error| format!("provider 目录解析失败: {error}"))?;
                catalog.revision = revision;
                Ok(catalog)
            }
            other => Err(format!("provider 目录回执形状不符：{other:?}")),
        }
    }
}

fn transcript_content_preview(bytes: Vec<u8>) -> String {
    const MAX_PREVIEW_BYTES: usize = 64 * 1024;
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    let visible = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
    let mut text = String::from_utf8_lossy(visible).into_owned();
    if truncated {
        let mut end = text.len().min(MAX_PREVIEW_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n… [正文预览仅显示前 64 KiB]");
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnPhase {
    Opening,
    Ready,
    /// 连接本身还在（session 已协商、可继续收发），但有流报了非致命问题
    /// （断开重连中 / v2 stream结束等）。
    ///
    /// 与 [`ConnPhase::Lost`] 是**两件事**：`Lost` 是「连不上 daemon，需要
    /// 手动重连」，这里是「daemon 还连着，某条流在自愈」。所以它不能复用
    /// `Ready`（告警会被静默丢弃，用户无从得知流有问题），也不能落到 `Lost`
    /// （会误导用户去按 Ctrl+R 重连一条健康的连接）。
    ReadyWithIssue,
    Lost,
}

impl ConnPhase {
    /// 结合「当前是否有流处于告警」重算相位（纯函数，便于回归测试）。
    ///
    /// 判据：
    /// - `Ready` 家族：有告警 → `ReadyWithIssue`，告警清空 → `Ready`。
    /// - `Lost` → 不变：失联的原因比流告警更重要，相位本身也已可见。
    /// - `Opening` → 不变：还没协商出 session，「连接中」已经表达了状态。
    pub fn with_stream_issues(&self, any_issue: bool) -> ConnPhase {
        match self {
            ConnPhase::Ready | ConnPhase::ReadyWithIssue => {
                if any_issue {
                    ConnPhase::ReadyWithIssue
                } else {
                    ConnPhase::Ready
                }
            }
            other => other.clone(),
        }
    }
}

/// 进程启动意图。
///
/// `New` 显示品牌首屏，用户提交后才创建会话；`Resume` 直接进入当前工作区的
/// 会话列表，不在首屏做任何隐式会话创建。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupIntent {
    New,
    Resume,
}

/// 「当前有哪些流在告警」的账本：流身份 → 最近一条告警文案。
///
/// **按流记账，而不是一个全局布尔**：某条 v2 stream断开的同时另一条频道流恰好
/// 重连成功，不能把前者的告警当成「一切正常」清掉（反向顺序下文案还会串成后者）。
///
/// 同一 `StreamKey` 重复告警只**覆盖**文案并把它挪到最新，不堆积条目。
#[derive(Debug, Clone, Default)]
pub struct StreamIssues {
    /// 最近告警在后的顺序（[`StreamIssues::latest`] 取末位）。
    order: Vec<StreamKey>,
    messages: HashMap<StreamKey, String>,
}

impl StreamIssues {
    /// 记一条告警；返回该流此前是否**不在**告警集合里。
    ///
    /// 返回值是**为可测性保留的观察值**：生产代码不看它（调用点只关心账本状态，
    /// 相位由 [`reconcile_conn`] 统一推导），测试用它断言「同一条流重复告警不算
    /// 新增」。不要把它当成「调用方需要知道是否新增」的契约。
    pub fn raise(&mut self, stream: StreamKey, message: String) -> bool {
        let already = self.messages.contains_key(&stream);
        if already {
            // 同一条流重复告警：只覆盖文案并挪到最新，顺序表里不堆积重复项。
            self.order.retain(|k| k != &stream);
        }
        self.order.push(stream.clone());
        self.messages.insert(stream, message);
        !already
    }

    /// 该流恢复：只移除**它自己**那条告警；返回它此前是否在告警集合里
    /// （同样是为可测性保留的观察值，生产代码不看）。
    pub fn clear(&mut self, stream: &StreamKey) -> bool {
        let existed = self.messages.remove(stream).is_some();
        if existed {
            self.order.retain(|k| k != stream);
        }
        existed
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// 最近一条告警文案（状态栏展示用）。
    pub fn latest(&self) -> Option<&str> {
        let stream = self.order.last()?;
        self.messages.get(stream).map(String::as_str)
    }
}

/// 由「当前有哪些流在告警」重算可见的连接指示（纯函数，便于回归测试）。
///
/// 返回 `(相位, conn_error)`：
/// - 相位由 [`ConnPhase::with_stream_issues`] 给出；
/// - `Lost` 相位下 `conn_error` **原样保留**——那是「为什么失联」，比「某条流在
///   重连」重要，不能被流告警覆盖（失联分支靠它给用户原因）；
/// - 其余相位下 `conn_error` 恒等于账本里最近一条告警（没有告警就是 `None`），
///   所以某条流恢复后不会残留它自己的旧文案。
pub fn reconcile_conn(
    phase: &ConnPhase,
    issues: &StreamIssues,
    conn_error: Option<String>,
) -> (ConnPhase, Option<String>) {
    let phase = phase.with_stream_issues(!issues.is_empty());
    let error = if phase == ConnPhase::Lost {
        conn_error
    } else {
        issues.latest().map(str::to_owned)
    };
    (phase, error)
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub level: NoticeLevel,
    pub text: String,
    pub at: Instant,
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeleteSession(String),
    ArchiveSession(String),
    CloseTab(String),
    UndoTurn {
        session_id: String,
        turn_id: String,
    },
    /// `/export` 指向已存在文件或隐藏路径（审计 F4）：写入前二次确认。
    /// 导出内容取 `session_id` 那个会话——判据说属于谁，执行就落在谁身上。
    ExportOverwrite {
        session_id: String,
        path: std::path::PathBuf,
    },
}

// Settings 变体内嵌完整编辑态，尺寸差较大；Box 化推迟到独立性能任务。
/// 管理台的工作区选择模式（会话行按 `m` / `M` 进入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspacePick {
    pub action: WorkspacePickAction,
    pub selected: usize,
}

/// 选择模式确认后的落点。两条正交轴照后端口径分开：
/// 归属移动（`move_session`/`detach`）不碰运行目录；改运行目录（`workspace.set`）
/// 写 canonical cwd，归属随注册表 canonical 匹配收敛。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePickAction {
    Move,
    SetCwd,
}

/// 选择确认后的抽象落点（决策与命令发送解耦，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkspacePickTarget {
    /// 目标工作区（协议强类型 id，不再过一遍字符串镜像）。
    Move { workspace_id: WorkspaceId },
    Detach,
    SetCwd { path: String },
}

/// 管理台一行的身份：分组头（注册表组或未分组）或会话行。
///
/// 行序 = 注册表组序（daemon 按 order 排好）+ 组内会话序，「未分组」固定最后。
/// 注册表为空（旧 daemon / 未拉到）时只有 `Session` 行 = 平面列表，与旧版完全一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagerRow {
    /// `workspace` = `self.workspaces` 的下标；`None` = 未分组组头。
    Group { workspace: Option<usize> },
    /// 会话行；`list_index` 指向 `session_list_cache`。
    Session { list_index: usize },
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Overlay {
    SessionList {
        selected: usize,
        show_archived: bool,
        /// 工作区选择模式；Some 时键盘焦点在选择列表上，Esc 只退模式不退页。
        pick: Option<WorkspacePick>,
    },
    Settings(settings::SettingsState),
    /// `/remote`：远端 daemon 直连 + 设备配对。**应用级**，不绑定某个会话。
    Remote(remote::RemoteState),
    Help,
    AttachPath {
        input: Vec<char>,
        cursor: usize,
        session_id: String,
    },
    Confirm {
        action: ConfirmAction,
    },
    /// 二级：/new 的工作区路径输入（/ 本身的一级菜单为就地浮层，非 overlay）
    CwdInput {
        input: Vec<char>,
        cursor: usize,
    },
    /// `/history`：按回合浏览当前会话。
    ///
    /// 数据源是 **app 自己的 timeline 模型**，不依赖终端回滚缓冲。
    /// （没有标准序列），而且会被终端 evict。`detail` 为真时进入该回合的只读
    /// 详情视图（`selected` 指向 `timeline.turns` 的下标）。
    History {
        selected: usize,
        detail: bool,
        scroll: usize,
    },
    /// `/subagents`：Team projection roster + inbox。
    Subagents {
        selected: usize,
        filter: String,
    },
    /// 思考回放浮层（§4.5）：当前活动回合的 reasoning body（内存零抓取）。
    /// 只读 + 滚动；Esc 关闭。body 在推入时快照（后续 delta 不刷新——回放语义）。
    Thinking {
        session_id: String,
        scroll: usize,
        body: String,
    },
    /// 账号登录面板（ChatGPT 套餐 / DeepSeek 账号）。
    ///
    /// **全局** overlay：登录是 daemon 级身份，与活动会话无关（spec §0.1：
    /// 登录类方法不要求 seed、不要求 attach）。
    Account(account::AccountState),
}

impl ConfirmAction {
    /// 该确认动作最终作用的会话 session_id。
    pub fn session_id(&self) -> &str {
        match self {
            ConfirmAction::DeleteSession(session_id)
            | ConfirmAction::ArchiveSession(session_id)
            | ConfirmAction::CloseTab(session_id) => session_id,
            ConfirmAction::UndoTurn { session_id, .. } => session_id,
            ConfirmAction::ExportOverwrite { session_id, .. } => session_id,
        }
    }
}

impl Overlay {
    /// 该 overlay 绑定的会话 session_id；`None` = 全局 overlay，与活动标签无关。
    ///
    /// 判据是「它的确认/提交动作会落到哪个 session_id 上」，不是「它看起来像不像弹窗」：
    ///
    /// - **session_id 绑定**：`Confirm`（三个动作都携带 session_id，按 `y` 直接作用于那个
    ///   session_id）与 `AttachPath`（附件上传落在某个会话上）。切标签后它们就是过期
    ///   指令——确认类 overlay 绝不能跨标签生效。
    /// - **全局**：`SessionList`（daemon 全局会话列表）、`Settings`（全局配置）、
    ///   `Help`、`CwdInput`（`/new` 的工作区输入，此时还没有 session_id）。它们与当前标签
    ///   无关，切标签**不该**把它们关掉——一刀切清空会误伤设置页这类全局面板。
    ///
    /// `AttachPath` 的判据与执行必须同源：它的上传目标由
    /// [`Overlay::attach_submit`] 给出，取的就是这里的 `session_id`（不是提交那一刻的
    /// 活动标签）。此前 `bound_session_id()` 说「属于 session_id X」而上传查 `active_session_id()`，
    /// 两条路径结论相反，`AttachPath.session_id` 沦为死字段。
    pub fn bound_session_id(&self) -> Option<&str> {
        match self {
            Overlay::Confirm { action } => Some(action.session_id()),
            Overlay::AttachPath { session_id, .. } => Some(session_id),
            Overlay::Thinking { session_id, .. } => Some(session_id),
            // History 渲染的是**当前活动会话**的 timeline，自己不持有 session_id：
            // 切标签时让它跟着走，不关掉（与 SessionList/Settings 同属全局面）。
            Overlay::SessionList { .. }
            | Overlay::Settings(_)
            | Overlay::Account(_)
            | Overlay::Remote(_)
            | Overlay::Help
            | Overlay::History { .. }
            | Overlay::Subagents { .. }
            | Overlay::CwdInput { .. } => None,
        }
    }

    /// `AttachPath` 按 Enter 的提交动作：目标 session_id + 去空白后的路径。
    ///
    /// 取 `AttachPath` 的**字段**而不是 `&self`：只有 Enter 分支需要它，且只可能是
    /// `AttachPath`——放在 `overlay_key` 的 `match` 之前会让每次按键（包括输入路径
    /// 的每个字符）都白做一次 `String` 分配，也让「只有 AttachPath 有这个动作」
    /// 这件事变成运行期判断。
    ///
    /// - 目标 session_id **恒取 overlay 自己存的那个**——这是附件目标 session_id 的单一事实源，
    ///   与 [`Overlay::bound_session_id`] 的判据一致（判据说属于谁，执行就落在谁身上）；
    /// - 空路径（或纯空白）→ `None`：不提交。
    pub fn attach_submit(input: &[char], session_id: &str) -> Option<AttachSubmit> {
        let path = input.iter().collect::<String>().trim().to_owned();
        (!path.is_empty()).then(|| AttachSubmit {
            target_session_id: session_id.to_owned(),
            path,
        })
    }
}

/// 附件上传的目标：**只能**由 [`Overlay::attach_submit`] 产生（`overlay_key` 的
/// `AttachPath` Enter 分支是唯一调用点）。
///
/// 这样「上传挂到哪个会话」不可能与 overlay 的身份漂移：上传入口拿不到
/// `active_session_id()`，只有一个来源。判据（`bound_session_id()`）、剪枝（切标签即关闭）、
/// 执行（用存量 session_id 上传）三条路径由此自洽。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachSubmit {
    target_session_id: String,
    path: String,
}

impl AttachSubmit {
    /// 拆成 `(目标 session_id, 路径)`——上传入口只通过它取值。
    pub fn into_parts(self) -> (String, String) {
        (self.target_session_id, self.path)
    }
}

/// 清掉「不属于 `session_id`」的 session_id 绑定 overlay（纯函数，便于回归测试）。
///
/// 全局 overlay（`bound_session_id() == None`）原样保留且保持相对顺序；删掉的若是栈顶，
/// 下面那层自然接管——渲染与按键路由都取 `overlays.last()`，两处一致。
pub fn prune_session_id_bound_overlays(overlays: &mut Vec<Overlay>, session_id: Option<&str>) {
    overlays.retain(|o| match (o.bound_session_id(), session_id) {
        (None, _) => true,
        (Some(bound), Some(active)) => bound == active,
        (Some(_), None) => false,
    });
}

use self::settings::{FieldKind, SettingsState};

/// 弹窗里一个**可点目标**。
///
/// 这是"语义目标"，不是坐标：坐标由渲染层按同一套布局算（见
/// `ui::v2::modal::hit_test`），命中后回填到这里，绘制时按它上色。
/// 刻意不含任何 ratatui 类型，保持 app 层不依赖渲染细节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHit {
    /// ask 的第 `question` 题的第 `option` 个选项。
    AskOption {
        question: usize,
        option: usize,
    },
    /// ask 的「自定义输入」项。
    AskCustom {
        question: usize,
    },
    /// 批准（仅本次）。
    PermissionApprove,
    /// 批准（本会话内同类请求放行）。
    PermissionApproveSession,
    /// 批准（持久放行，落配置）。
    PermissionApprovePersistent,
    PermissionDeny,
    PermissionTrust,
}

/// Workspace 里一个可点目标。
///
/// 与 [`ModalHit`] 一样只保存语义索引，不保存终端坐标；实际坐标由
/// `ui::v2::workspace` 的共享几何函数在绘制与命中测试时各算一次，但两边
/// 使用同一份布局/窗口算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceHit {
    SessionRow(usize),
    /// 管理台的分组头行（`SessionRow` 的下标空间与它共享）。点击无动作，
    /// 仅提供 hover 高亮——动作在键盘（分组头上 n = 在该工作区新建）。
    GroupRow(usize),
    HistoryTurn(usize),
    TodoTask(usize),
    SubagentRow(usize),
    SettingsRow(usize),
    Account(account::AccountAction),
    Back,
}

pub struct App {
    pub quit: bool,
    pub runtime: Arc<Runtime>,
    pub msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>,

    pub tabs: Vec<String>,
    pub sessions: HashMap<String, SessionState>,
    /// root session_id → Team projection（roster / inbox）。
    pub teams: HashMap<String, TeamState>,
    /// Child id → live status observed before the owning Team snapshot arrived.
    ///
    /// Team deltas are ephemeral; a child can become `running` while the root
    /// snapshot is still in flight. Keep the hint until the Team projection can
    /// supply the agent identity.
    pending_team_status: BTreeMap<String, crate::protocol::TeamAgentStatus>,
    pub active: usize,

    pub overlays: Vec<Overlay>,
    pub conn_phase: ConnPhase,
    pub epoch: String,
    /// 最近一次发送的原草稿（session_id, text）：发送被拒（如 turn_busy）时
    /// 回填 composer，避免用户整段重打。发送被接受或回填后清空。
    pub last_rejected_send: Option<(String, String)>,
    pub conn_error: Option<String>,
    /// 处于告警状态的流账本（相位与 `conn_error` 由它推导，见 [`reconcile_conn`]）。
    pub stream_issues: StreamIssues,

    /// 鼠标当前悬停的弹窗目标（`?1003h` 移动上报；只对弹窗有意义）。
    pub modal_hover: Option<ModalHit>,
    /// 鼠标**按下且未松开**的目标。松开时若仍命中同一目标才提交——
    /// 这是按钮的基本语义（按下后拖出去 = 取消）。
    pub modal_pressed: Option<ModalHit>,
    /// Workspace 鼠标悬停/按下目标；绘制与点击共用语义。
    pub workspace_hover: Option<WorkspaceHit>,
    pub workspace_pressed: Option<WorkspaceHit>,
    /// 本进程已提交的交互 id（ask / plan / permission）。提交后不能再被
    /// bootstrap 快照复活成幽灵面板；超时反馈必须能留在可见的 Agent 状态栏。
    suppressed_interactions: HashSet<String>,

    pub toasts: VecDeque<Toast>,
    /// 新建会话的 command_id → 发起时间（等 causation_id 关联）。
    pub pending_creates: HashMap<String, Instant>,
    pub session_list_cache: Vec<SessionSummary>,
    pub session_list_at: Option<Instant>,
    /// provider 目录（`provider.list` 快照）：`session.create` 强制
    /// `model_selection`（backend-v3），这是它的唯一权威来源。
    pub provider_catalog: session::ProviderCatalog,
    /// 目录是否已收到过至少一次快照。首启引导（「尚未配置任何 provider」）
    /// 只在拉到过目录之后才允许出现——连接早期目录还在路上，不能瞎报。
    pub provider_catalog_fetched: bool,
    session_list_refresh: session_ops::SessionListRefresh,
    /// `qaqh-tui resume` 的当前工作区过滤；普通启动为 `None`。
    pub session_cwd_filter: Option<String>,
    /// 无活动会话时的品牌首屏输入框。提交后才创建会话。
    pub draft_composer: Composer,
    /// 品牌首屏提交的首条消息：等 `SessionCreate` 落成后自动发送。
    pub pending_initial_prompt: Option<String>,
    pub startup_intent: StartupIntent,
    pub activity_cache: HashMap<String, ActivityState>,
    /// `SessionRequest::GetTodos` 在途集合（防重入）。
    todos_fetching: HashSet<String>,
    /// 配置读模型快照（`ConfigRequest::LoadFull` 的 typed 结果；写后与重连时重拉）。
    pub config: Option<ConfigDto>,
    pub local_config: crate::local_config::LocalConfig,
    pub(crate) local_store: Option<crate::local_config::Store>,
    pub(crate) local_dot_dim: bool,
    /// 两种账号档的最近快照（登录面板关闭后设置页仍要能显示状态与模型目录）。
    pub account: account::AccountBook,
    /// 工作区注册表快照（`workspace.list`）。管理台分组的数据源；空 = 注册表
    /// 未拉到或旧 daemon 无此服务，此时管理台退化为平面列表。
    pub workspaces: Vec<WorkspaceEntry>,
    /// workspace.list 在途标记（防重入，与 todos_fetching 同款）。
    pub(crate) workspaces_fetching: bool,
    /// settings 保存请求在途标记（防 config.save 双发——事故 R4）。
    pub settings_saving: bool,
    /// 右侧 workspace 面板开关（F4；窄终端自动隐藏）。
    pub show_workspace: bool,
    pub sidebar: sidebar_ops::SidebarState,
    pub terminal_width: u16,
    pub a2ui_collapsed: bool,
    pub active_a2ui_surface: usize,
    pub tracked_session_ids: HashSet<String>,
    /// todo 详情折叠（F6）。
    pub show_todo_detail: bool,
    pub last_tick: Instant,
    /// 粘贴护栏：按键洪流检测（抑制不支持括号粘贴终端的 Enter 自动发送）。
    pub paste_guard: PasteGuard,
    /// Ctrl+C 二次确认。
    pub quit_armed: Option<Instant>,
    /// 首页会话列表选中与归档显隐（tabs.is_empty() 时生效）。
    pub home_selected: usize,
    pub home_show_archived: bool,
    /// 一级斜杠菜单选中（Tab/↑↓ 循环）
    pub slash_selected: usize,
    /// 启动时的进程 cwd（hybrid 回退 3），捕获后不再随 cd 变化
    pub initial_cwd: Option<String>,
    /// 子代理观测视图栈：当前正在查看的子代理 session_id（None = 正常标签视图）。
    pub inspect: Option<String>,
    /// 正在跟踪 v2 stream的子代理 session_id 集（attach 后建立，终态后移除）。
    pub(crate) subagent_session_ids: HashSet<String>,
    /// M4（T15）：待交给 `$PAGER` 的文本——Ctrl+T 浮层按 `e` 置位；
    /// main.rs 主循环在帧间消费（挂起终端 → 分页器 → 恢复）。
    pub pending_pager: Option<String>,
    /// 普通画面变化只请求差分绘制，不清空终端。生命周期恢复由 terminal 层负责。
    pub(crate) redraw_requested: bool,
    status_minute: i64,
    /// 激活标签切换时刻（选中底色渐显用）；未切换时为 None。
    pub(crate) active_switch: Option<Instant>,
    /// 首页品牌画面的出现时刻：logo 入场扫光与示例 prompt 轮换的时间锚。
    pub(crate) brand_shown_at: Instant,
}

impl App {
    pub(crate) fn has_work_indicator(&self) -> bool {
        self.sessions.values().any(|session| {
            session.streaming.is_some()
                || session.activity == Some(ActivityState::Running)
        }) || self
            .activity_cache
            .values()
            .any(|state| *state == ActivityState::Running)
    }

    /// Tick 本身不是画面变化；全局动画时钟前进也不意味着需要绘制。
    /// 定时状态变化由 handle_tick 显式置脏，动画结束的收尾帧由 shell 保证。
    pub fn needs_draw(&self) -> bool {
        self.redraw_requested || self.is_animating()
    }

    /// 只为真正的动画保持快速 tick。Toast 是静态文案，列表刷新是异步结果驱动，
    /// 都不需要持续绘制；禁用动画时也不应为了 working 状态空转。
    pub fn is_animating(&self) -> bool {
        if !anim::enabled() || self.local_config.performance_mode {
            return false;
        }
        // 任何会话仍在工作或流式（菊花/正文都在动），或有滚动 tween 未收敛。
        if self.sessions.values().any(|session| {
            session.streaming.is_some()
                || session.activity == Some(ActivityState::Running)
                || session.scroll.tween_active()
        }) {
            return true;
        }
        // 选中底色渐显窗口内。
        if self
            .active_switch
            .is_some_and(|at| at.elapsed().as_millis() < crate::app::anim::TAB_FADE_MS)
        {
            return true;
        }
        // 侧栏也可能展示未打开标签的 working 会话。
        if self
            .activity_cache
            .values()
            .any(|state| *state == ActivityState::Running)
        {
            return true;
        }
        // 首页有 logo 入场与示例 prompt 扫光。
        if self.tabs.is_empty() {
            return true;
        }
        false
    }
}

impl App {
    pub fn new(runtime: Arc<Runtime>, msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>) -> Self {
        Self::new_with_cwd(
            runtime,
            msg_tx,
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
        )
    }

    /// **测试用构造**：没有连接的 `Runtime` 替身 + 一条可观察的 `AppMsg` 通道。
    ///
    /// 返回 `(App, rx)`：测试从 `rx` 读回后台任务投递的结果（例如
    /// `ActionResult::Uploaded { session_id, .. }` 里的归属 session_id）。只用于 `App` 层
    /// 按键/事件路径的单测——`overlay_key`、`handle`、`upload_attachment` 这些
    /// 以前只能靠纯函数间接覆盖的路径。
    #[cfg(test)]
    pub fn new_for_test() -> (Self, tokio::sync::mpsc::UnboundedReceiver<AppMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Self::new_with_cwd(Runtime::stub_for_test(), tx, None);
        (app, rx)
    }

    pub fn new_with_cwd(
        runtime: Arc<Runtime>,
        msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>,
        initial_cwd: Option<String>,
    ) -> Self {
        Self {
            quit: false,
            runtime,
            msg_tx,
            tabs: Vec::new(),
            sessions: HashMap::new(),
            teams: HashMap::new(),
            pending_team_status: BTreeMap::new(),
            provider_catalog: session::ProviderCatalog::default(),
            provider_catalog_fetched: false,
            active: 0,
            overlays: Vec::new(),
            conn_phase: ConnPhase::Opening,
            epoch: String::new(),
            last_rejected_send: None,
            conn_error: None,
            stream_issues: StreamIssues::default(),
            modal_hover: None,
            modal_pressed: None,
            workspace_hover: None,
            workspace_pressed: None,
            suppressed_interactions: HashSet::new(),
            toasts: VecDeque::new(),
            pending_creates: HashMap::new(),
            session_list_cache: Vec::new(),
            session_list_at: None,
            session_list_refresh: session_ops::SessionListRefresh::default(),
            session_cwd_filter: None,
            draft_composer: Composer::default(),
            pending_initial_prompt: None,
            startup_intent: StartupIntent::New,
            activity_cache: HashMap::new(),
            todos_fetching: HashSet::new(),
            config: None,
            local_config: crate::local_config::LocalConfig::default(),
            local_store: None,
            local_dot_dim: false,
            account: account::AccountBook::default(),
            workspaces: Vec::new(),
            workspaces_fetching: false,
            settings_saving: false,
            show_workspace: true,
            sidebar: sidebar_ops::SidebarState::default(),
            terminal_width: 0,
            a2ui_collapsed: false,
            active_a2ui_surface: 0,
            tracked_session_ids: HashSet::new(),
            show_todo_detail: true,
            last_tick: Instant::now(),
            paste_guard: PasteGuard::default(),
            quit_armed: None,
            home_selected: 0,
            home_show_archived: false,
            slash_selected: 0,
            initial_cwd,
            inspect: None,
            subagent_session_ids: HashSet::new(),
            pending_pager: None,
            redraw_requested: false,
            status_minute: chrono::Local::now().timestamp().div_euclid(60),
            active_switch: None,
            brand_shown_at: Instant::now(),
        }
    }

    /// 切换激活标签（**唯一入口**：记录选中底色渐显的时间锚，sidebar 绘制
    /// 据此对选中行做 120ms 的颜色插值）。
    pub(crate) fn select_tab(&mut self, index: usize) {
        if self.active != index {
            self.active = index;
            self.active_switch = Some(Instant::now());
        }
    }

    // ───────────────────────── 消息入口 ─────────────────────────

    pub fn handle(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Runtime(m) => self.handle_runtime(m),
            AppMsg::Action(a) => self.handle_action(a),
            AppMsg::Key(k) => self.handle_key(k),
            AppMsg::Mouse(_) => {}
            AppMsg::Paste(text) => self.handle_paste(text),
            AppMsg::Resize => {}
            AppMsg::Tick => self.handle_tick(),
            // 指针状态由终端层持有；App 层无需处理。
            AppMsg::FocusLost => {}
            AppMsg::FolderPicked(picked) => self.handle_folder_picked(picked),
        }
    }

    /// `C`（注册工作区）的原生目录选择器回程。取消 = 静默；选中 = 全局
    /// `workspace.create`（canonical 去重，重复注册幂等成功）。
    fn handle_folder_picked(&mut self, picked: Option<String>) {
        let Some(path) = picked else {
            return;
        };
        if path.trim().is_empty() {
            self.toast(NoticeLevel::Error, "选择的目录为空");
            return;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api
                .workspace(WorkspaceRequest::Create { path })
                .await
                .map(|_| ());
            let _ = tx.send(AppMsg::Action(ActionResult::WorkspaceAck {
                label: "注册工作区",
                result,
            }));
        });
    }

    fn handle_tick(&mut self) {
        let previous_tick = self.last_tick;
        self.last_tick = Instant::now();
        let dot_dim = anim::reduced_dot_dim(anim::wall_millis());
        if dot_dim != self.local_dot_dim {
            self.local_dot_dim = dot_dim;
            if self.local_config.performance_mode && anim::enabled() && self.has_work_indicator() {
                self.redraw_requested = true;
            }
        }
        // 反闪烁等待不是动画：即使 ANIM=0，工作开始 400ms 后也要补出静态提示。
        if self.active_session().is_some_and(|session| {
            session.streaming.as_ref().is_some_and(|stream| {
                let due = stream.armed_at + session::STREAM_ANTI_FLASH;
                previous_tick < due && self.last_tick >= due
            })
        }) {
            self.redraw_requested = true;
        }
        let minute = chrono::Local::now().timestamp().div_euclid(60);
        if minute != self.status_minute {
            self.status_minute = minute;
            self.redraw_requested = true;
        }
        // 动画关闭时首页示例仍每 6s 轮换，但不必为此每拍重绘。
        if self.tabs.is_empty()
            && previous_tick
                .saturating_duration_since(self.brand_shown_at)
                .as_millis()
                / anim::BRAND_EXAMPLE_ROTATE_MS
                != self
                    .last_tick
                    .saturating_duration_since(self.brand_shown_at)
                    .as_millis()
                    / anim::BRAND_EXAMPLE_ROTATE_MS
        {
            self.redraw_requested = true;
        }
        // 配对码倒计时由 tick 推，渲染层不读时钟（draw 保持纯函数）。秒数变了才
        // 置重绘——B3 的绘制门控会丢弃「什么都没变」的帧。
        if let Some(Overlay::Remote(mut st)) = self.overlays.last().cloned()
            && st.advance_clock(self.last_tick)
        {
            self.replace_overlay(Overlay::Remote(st));
            self.redraw_requested = true;
        }
        // 账号登录的轮询/超时：判定在 `account::next_poll`（纯函数），这里只发请求。
        self.tick_account();
        // 过期 toast / 未命中的 create 关联。
        while let Some(front) = self.toasts.front() {
            if front.at.elapsed() > Duration::from_secs(6) {
                self.toasts.pop_front();
                self.redraw_requested = true;
            } else {
                break;
            }
        }
        let create_timed_out = self
            .pending_creates
            .values()
            .any(|at| at.elapsed() >= Duration::from_secs(15));
        if create_timed_out {
            self.abort_pending_create("新会话创建超时，请重试");
        } else {
            self.pending_creates
                .retain(|_, at| at.elapsed() < Duration::from_secs(15));
        }
        if let Some(armed) = self.quit_armed
            && armed.elapsed() > Duration::from_secs(3)
        {
            self.quit_armed = None;
            self.redraw_requested = true;
        }
        // 首页自动刷新：无 tab 时保持列表新鲜（对齐 opencode Home 的常驻列表感）。
        // 有在途 create 时**同样**刷新：新会话的落地结果靠列表兜底发现，
        // 而那时用户可能已经有别的 tab 开着（`tabs` 非空）。
        if self.tabs.is_empty() || !self.pending_creates.is_empty() {
            let stale = self
                .session_list_at
                .map(|t| t.elapsed() > Duration::from_secs(3))
                .unwrap_or(true);
            if stale {
                self.fetch_session_list();
            }
            // 选中越界时回绕
            let count = self.filtered_sessions(self.home_show_archived).len();
            if count > 0 && self.home_selected >= count {
                self.home_selected = count - 1;
                self.redraw_requested = true;
            }
        } else {
            // 侧栏低速刷新（会话进行中）：实时状态由 D::Activity 推送覆盖，
            // 这里兜底捕获推送表达不了的语义（Failed / running 翻转 / 新激活）。
            let stale = self
                .session_list_at
                .map(|t| t.elapsed() > Duration::from_secs(8))
                .unwrap_or(true);
            if stale {
                self.fetch_session_list();
            }
        }
    }

    fn handle_paste(&mut self, text: String) {
        // 覆盖层输入框优先。
        if let Some(Overlay::AttachPath { input, .. }) = self.overlays.last_mut() {
            for ch in text.chars() {
                if ch != '\n' && ch != '\r' {
                    input.push(ch);
                }
            }
            return;
        }
        // 设置页编辑态：粘贴进当前字段缓冲。
        if let Some(Overlay::Settings(st)) = self.overlays.last_mut()
            && let Some(buf) = st.editing.as_mut()
        {
            for ch in text.chars() {
                if ch != '\n' && ch != '\r' {
                    buf.buf.insert(buf.cursor.min(buf.buf.len()), ch);
                    buf.cursor += 1;
                }
            }
            return;
        }
        if self.overlays.is_empty() && self.tabs.is_empty() {
            self.draft_composer.insert_str(&text);
            return;
        }
        if self.inspecting() {
            // 观测模式只读：粘贴不落到隐藏的父会话 composer。
            return;
        }
        let Some(sess) = self.active_session_mut() else {
            return;
        };
        if let Some(panel) = sess.pending_ask.as_mut()
            && panel.editing_custom.is_some()
        {
            panel.input.push_str(&text);
            return;
        }
        sess.composer.insert_str(&text);
    }

fn handle_runtime(&mut self, msg: RuntimeMsg) {
        match msg {
            RuntimeMsg::Conn(ev) => self.handle_conn(ev),
            RuntimeMsg::SessionEvent { session_id, frame } => {
                self.handle_event_frame(session_id, *frame)
            }
            RuntimeMsg::SessionStreamOpen { session_id } => {
                // 规范顺序 open -> snapshot -> subscribe：流只从快照 `seq` 起放
                // replay，快照本身不进流。故每次流建立/重连都重取快照，补齐
                // 「流未连上期间」写入的交互/状态。
                self.spawn_bootstrap(session_id);
            }
        }
    }

    /// 手动重连（状态栏 `R` 与 `/remote` 页共用）。
    fn request_reconnect(&mut self) {
        let runtime = self.runtime.clone();
        let tx = self.msg_tx.clone();
        tokio::spawn(async move {
            if let Err(error) = runtime.rebuild().await {
                let _ = tx.send(AppMsg::Action(ActionResult::RemoteReconnect {
                    result: Err(error),
                }));
            }
        });
    }

    fn handle_conn(&mut self, ev: ConnEvent) {
        match ev {
            ConnEvent::Opening => {
                self.conn_phase = ConnPhase::Opening;
            }
            ConnEvent::Ready {
                epoch,
                epoch_changed,
            } => {
                self.conn_phase = ConnPhase::Ready;
                if self.epoch != epoch {
                    self.epoch = epoch.clone();
                }
                self.conn_error = None;
                // 新连接（首次握手 / 手动重连 / daemon 重启）：所有流都随旧客户端
                // 作废，告警账本整体清空——否则旧代遗留的告警会永久挂在状态栏上
                // （那条流再也不会发 `Recovered` 来撤自己）。
                self.stream_issues = StreamIssues::default();
                // 重拉配置（设置页读模型）与 provider 目录：目录是 `session.create`
                // 的 model_selection 与上下文分母的唯一权威来源。
                self.fetch_config();
                self.fetch_provider_catalog();
                // 重 open：重新取全部 open 会话与在跟踪子代理的快照并 re-baseline。
                let mut session_ids = self.tabs.clone();
                session_ids.extend(self.subagent_session_ids.iter().cloned());
                for session_id in session_ids {
                    self.spawn_bootstrap(session_id);
                }
                if epoch_changed {
                    self.toast(NoticeLevel::Warn, "daemon 重启：已重建连接并恢复会话");
                }
            }
            ConnEvent::Lost(reason) => {
                self.conn_phase = ConnPhase::Lost;
                self.conn_error = Some(reason);
            }
            ConnEvent::StreamIssue { stream, error } => {
                // 按流记账：只把**这条**流标成告警，相位/文案由账本统一推导。
                self.stream_issues.raise(stream, error);
                self.reconcile_conn_view();
            }
            ConnEvent::StreamRecovered { stream } => {
                // 只撤这条流自己的告警——别的流仍在自愈时必须继续显示告警，
                // 否则「A 流断开 + B 流重连成功」会把 A 的告警静默吞掉。
                self.stream_issues.clear(&stream);
                self.reconcile_conn_view();
            }
        }
    }

    /// 依据流告警账本刷新相位与 `conn_error`（唯一入口，规则见 [`reconcile_conn`]）。
    fn reconcile_conn_view(&mut self) {
        let (phase, error) = reconcile_conn(
            &self.conn_phase,
            &self.stream_issues,
            self.conn_error.take(),
        );
        self.conn_phase = phase;
        self.conn_error = error;
    }

    // ───────────────────────── 会话事件（RingingV3 单流） ─────────────────────────

    /// 一条权威会话事件帧（单会话单 `seq`）。
    ///
    /// 游标（[`session::EventCursor`]）负责单调去重与 resync 闸；事件本体按 V3
    /// 词表分派。`ResyncRequired` 是**普通事件**（协议原语），收到即关闸并重取快照
    /// ——绝不在旧代际上继续拼接增量。
    fn handle_event_frame(&mut self, session_id: String, frame: SessionEventFrame) {
        if let SessionEvent::ResyncRequired {
            reason,
            timeline_epoch,
            ..
        } = &frame.event
        {
            let delay = if let Some(sess) = self.sessions.get_mut(&session_id) {
                sess.cursor.require_resync(*timeline_epoch);
                sess.cursor.resync_backoff()
            } else {
                Duration::ZERO
            };
            log::warn!("session {session_id} requires resync: {reason:?}");
            self.toast(
                NoticeLevel::Warn,
                format!("会话 {session_id} 需要重同步，已重取快照"),
            );
            // 先停掉已失效的事件流，等 `Bootstrap` 拿到权威水位 `snapshot.seq` 后再续订；
            // 严禁硬传 `0` 抢跑重连（回放尾淘汰后会直接引发 0ms CursorGap 活锁风暴）。
            self.runtime.stop_stream(&session_id);
            self.spawn_bootstrap_after(session_id, delay);
            return;
        }
        let accepted = self
            .sessions
            .get_mut(&session_id)
            .is_some_and(|sess| sess.cursor.accept(&frame));
        if !accepted {
            log::debug!(
                "drop event seq={} for {session_id}: below watermark or awaiting resync",
                frame.meta.seq
            );
            return;
        }
        self.handle_session_event(session_id, frame.event);
    }

    /// 按权威 `SessionEvent` 词表分派。
    ///
    /// **ingress 必须响**（B3 纪律延续）：每个分支要么消费、要么显式注释为何忽略。
    fn handle_session_event(&mut self, session_id: String, event: SessionEvent) {
        match &event {
            // ── transcript 家族：reducer 改模型，随后做 UI 旁路记账 ──
            SessionEvent::TimelineAppended { .. }
            | SessionEvent::AnswerDelta { .. }
            | SessionEvent::ReasoningDelta { .. }
            | SessionEvent::BlockFinal { .. }
            | SessionEvent::ToolCallUpdated { .. }
            | SessionEvent::ToolArgumentsDelta { .. }
            | SessionEvent::ToolOutputDelta { .. } => {
                let mut todo_refresh = false;
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    // 流式指示器跟随工具事件（V3 事件携带工具名）。
                    match &event {
                        SessionEvent::ToolCallUpdated { call, .. } => {
                            if let Some(s) = sess.streaming.as_mut() {
                                s.phase = match call.status {
                                    crate::protocol::ToolCallStatus::AwaitingInteraction
                                    | crate::protocol::ToolCallStatus::Running => {
                                        StreamPhase::ToolCalling
                                    }
                                    _ => StreamPhase::Answering,
                                };
                                s.tool_name = Some(call.tool_name.clone());
                            }
                            if !session::tool_is_terminal(call.status)
                                && crate::ui::v2::transcript::is_todo_tool(&call.tool_name)
                            {
                                todo_refresh = false;
                            }
                        }
                        SessionEvent::ToolArgumentsDelta { tool_name, .. } => {
                            if let Some(s) = sess.streaming.as_mut() {
                                s.phase = StreamPhase::ToolCalling;
                                s.tool_name = Some(tool_name.clone());
                            }
                        }
                        _ => {}
                    }
                    conversation_transcript::apply_event(sess, &event);
                    // 工具终态：todo 工具收口后刷新任务板。
                    if let SessionEvent::ToolCallUpdated { call, .. } = &event
                        && session::tool_is_terminal(call.status)
                        && crate::ui::v2::transcript::is_todo_tool(&call.tool_name)
                    {
                        todo_refresh = true;
                    }
                    // `Input` 块兜着回合的 user_text：吸顶 pin 在这里兑现
                    // （V3 时序：TurnStarted 先到、Input 块后到）。
                    if let SessionEvent::TimelineAppended { block, .. } = &event
                        && block.kind == BlockKind::User
                        && let Some(turn_id) = block.turn_id.as_ref()
                    {
                        let turn_id = turn_id.as_str().to_owned();
                        let turn_text = sess
                            .timeline
                            .turns
                            .iter()
                            .find(|turn| turn.turn_id == turn_id)
                            .map(|turn| turn.user_text.clone())
                            .unwrap_or_default();
                        if !turn_text.is_empty()
                            && sess.pending_user_pin.as_deref() == Some(turn_text.as_str())
                        {
                            sess.pending_user_pin = None;
                            sess.pinned_user_turn = Some(turn_id);
                            sess.scroll.follow = false;
                            sess.scroll.tween = None;
                        }
                    }
                    if matches!(
                        event,
                        SessionEvent::ToolCallUpdated { .. } | SessionEvent::BlockFinal { .. }
                    ) {
                        sync_streaming_from_timeline(sess);
                    }
                }
                if todo_refresh {
                    self.fetch_todos(session_id.clone());
                }
                let content_ids = conversation_transcript::content_ids_from_event(&event);
                if !content_ids.is_empty() {
                    self.download_transcript_contents(session_id.clone(), content_ids);
                }
                self.redraw_requested = true;
            }
            // ── 回合生命周期 ──
            SessionEvent::TurnStarted { turn_id, .. } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                conversation_transcript::apply_event(sess, &event);
                sess.streaming = Some(session::StreamingState {
                    turn_id: turn_id.as_str().to_string(),
                    phase: StreamPhase::Thinking,
                    round_num: 0,
                    tool_name: None,
                    armed_at: Instant::now(),
                });
                sess.last_error = None;
                // 吸顶 pin 等 Input 块兑现；此处只保证跟随。
                if sess.pending_user_pin.is_none() && sess.pinned_user_turn.is_none() {
                    sess.scroll.follow = true;
                    sess.scroll.offset = 0;
                }
                self.redraw_requested = true;
            }
            SessionEvent::TurnFinished {
                turn_id,
                terminal,
                usage,
                ..
            } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                // transcript 先封口（终态单调落进模型：任一侧丢失都不允许把 UI
                // 永久钉在 working）。
                conversation_transcript::apply_event(sess, &event);
                session::streaming_done(sess, Some(turn_id.as_str()));
                session::accumulate_turn_usage(&mut sess.usage_totals, usage);
                sess.usage = Some(usage.clone());
                if let TurnTerminal::Failed { code, message } = terminal {
                    sess.last_error = Some(crate::app::transcript_view::TimelineFailure {
                        code: code.clone(),
                        message: message.clone(),
                        retryable: false,
                        recovery_hint: None,
                    });
                }
                sess.last_turn_finished = Some((turn_id.as_str().to_owned(), now_unix_ms()));
                sync_streaming_from_timeline(sess);
                self.redraw_requested = true;
            }
            SessionEvent::TurnPhaseChanged { .. } => {
                // 非终态 phase（waiting_user/cancelling）已由权威 `ActivityChanged`
                // 与挂起面板表达；流式指示器由模型收敛负责。
            }
            SessionEvent::ContextUsageObserved { usage, .. } => {
                // 单次请求用量（上下文占用/吐字速率的分母）：只服务 HUD 表盘，
                // 不进 transcript、不参与累计（累计只认 `TurnFinished`）。
                if let Some(sess) = self.sessions.get_mut(&session_id)
                    && sess.usage.as_ref() != Some(usage)
                {
                    sess.usage = Some(usage.clone());
                    self.redraw_requested = true;
                }
            }
            // ── 活动状态 ──
            SessionEvent::ActivityChanged {
                activity,
                current_turn_id: _,
                ..
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.activity = Some(*activity);
                }
                self.activity_cache.insert(session_id.clone(), *activity);
                if *activity == ActivityState::WaitingUser && !self.tabs.contains(&session_id) {
                    self.toast(NoticeLevel::Warn, format!("会话 {session_id} 等待输入"));
                }
                self.redraw_requested = true;
            }
            // ── 交互（permission / ask 统一交互面）──
            SessionEvent::InteractionRequested { interaction, .. } => {
                let interaction_id = interaction.interaction_id.as_str().to_owned();
                let requested = self.sessions.get_mut(&session_id).is_some_and(|sess| {
                    sess.cursor.note_interaction(interaction_id.as_str())
                });
                if requested {
                    self.request_interaction(session_id, interaction.as_ref().clone());
                }
            }
            SessionEvent::InteractionResolved {
                interaction_id, ..
            } => {
                let known = self
                    .sessions
                    .get_mut(&session_id)
                    .is_some_and(|sess| sess.cursor.resolve_interaction(interaction_id.as_str()));
                if known {
                    self.clear_interaction(&session_id, interaction_id.as_str());
                }
            }
            // ── 子代理 ──
            SessionEvent::SubagentUpdated { subagent, .. } => {
                let child = subagent.session_id.as_str().to_owned();
                if matches!(
                    subagent.status,
                    crate::protocol::TeamAgentStatus::Completed
                        | crate::protocol::TeamAgentStatus::Errored
                        | crate::protocol::TeamAgentStatus::Shutdown
                ) {
                    // 终态：只停 live 订阅；roster 仍以 `SessionRequest::GetTeam` 为权威。
                    self.untrack_subagent(&child);
                } else {
                    // 快照/增量不是 roster 权威，但它是「子会话已存在、应该在
                    // TeamOverview/tool-card 追赶上来之前先 attach」的可靠早期信号。
                    self.ensure_subagent_tracked(&session_id, &child);
                    self.apply_child_residency_hint(&child, subagent.residency);
                    self.fetch_team(session_id.clone());
                }
            }
            // ── meta ──
            SessionEvent::SessionMetaChanged { title, .. } => {
                if let Some(title) = title {
                    if let Some(sess) = self.sessions.get_mut(&session_id) {
                        sess.title = Some(title.clone());
                    }
                    self.session_list_at = None;
                    self.redraw_requested = true;
                }
            }
            // ── 执行会话（ADR-0087 阶段一）：快照/增量喂底部尾窗面板 ──
            SessionEvent::ExecSessionUpdated { exec, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.exec_panel.upsert_snapshot(exec);
                }
                self.redraw_requested = true;
            }
            SessionEvent::ExecOutputDelta {
                exec_session_id,
                start_offset,
                end_offset,
                text,
                spilled,
                ..
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.exec_panel.append_delta(
                        exec_session_id.as_str(),
                        *start_offset,
                        *end_offset,
                        text.as_str(),
                        *spilled,
                    );
                }
                self.redraw_requested = true;
            }
            // ── 硬截断（ADR-0015 前的 timeline 回滚）──
            SessionEvent::TimelineTruncated {
                removed_turn_ids,
                timeline_epoch,
                ..
            } => {
                // 内核已把 from_turn_id 起(含)的整段历史从事实源删除。客户端按权威
                // `removed_turn_ids` 整枝本地视图——集合是内核算出的，客户端不得
                // 自行按顺序推断。
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                sess.cursor.set_timeline_epoch(*timeline_epoch);
                sess.timeline.turns.retain(|turn| {
                    !removed_turn_ids
                        .iter()
                        .any(|id| id.as_str() == turn.turn_id.as_str())
                });
                // 指向已整枝回合的旁路口账一并失效，否则滚动 pin / working
                // 指示器会钉在一条已经不存在的回合上。
                let pinned_removed = sess
                    .pinned_user_turn
                    .as_deref()
                    .is_some_and(|id| removed_turn_ids.iter().any(|r| r.as_str() == id));
                if pinned_removed {
                    sess.pinned_user_turn = None;
                    sess.pending_user_pin = None;
                }
                let streaming_removed = sess
                    .streaming
                    .as_ref()
                    .is_some_and(|s| removed_turn_ids.iter().any(|r| r.as_str() == s.turn_id));
                if streaming_removed {
                    sess.streaming = None;
                }
                // 整枝后 fullscreen transcript 行缓存按代重建。
                sess.timeline.rebaseline_epoch =
                    sess.timeline.rebaseline_epoch.saturating_add(1);
                self.redraw_requested = true;
            }
            SessionEvent::GoalUpdated { goal, .. } => {
                // ADR-0015：会话目标变化（set/迁移/记账/清除）。状态行 goal 段只
                // 读这里。记账帧频率高，只重绘不 toast。
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.goal = goal.clone();
                }
                self.redraw_requested = true;
            }
            SessionEvent::HandoffSealed { .. } => {
                // ADR-0016：内核 fork 完成的纯信息广播（双发：封箱线与后继线）。
                // TUI 不跟踪工作链血缘，后继会话由 `SessionRequest::List` 接入。
                log::debug!("handoff sealed for {session_id}");
            }
            SessionEvent::MemberSessionAdvanced {
                previous_session_id,
                new_session_id,
                ..
            } => {
                // ADR-0053：成员链头推进。观测焦点自动切到后继会话并重新拉取
                // roster；封箱头的 live 订阅即刻停止，绝不双挂。
                self.apply_member_head_advanced(
                    previous_session_id.as_str(),
                    new_session_id.as_str(),
                );
            }
            SessionEvent::ProviderRetrying {
                attempt,
                max_attempts,
                delay_ms,
                reason,
                ..
            } => {
                // gate 侧重试的瞬态旁路帧。TUI 无重试 HUD 投影，显式忽略、只留日志
                // （B3 纪律）——不发 watermark 之外的本地状态。
                log::info!(
                    "provider retrying for {session_id}: attempt {attempt}/{max_attempts} in {delay_ms}ms ({reason})"
                );
            }
            SessionEvent::PinnedCompactionChanged { .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    conversation_transcript::apply_event(sess, &event);
                }
                self.redraw_requested = true;
            }
            SessionEvent::CatalogChanged { .. } => {
                // 工具目录变更：前端据此重取 `ToolCatalogRequest::Get`。本仓的工具
                // 面板以 timeline 工具卡为准，目录只用于名称/风险提示，忽略即可。
                log::debug!("tool catalog changed for {session_id}");
            }
            SessionEvent::PromptBlocked { reason, .. } => {
                // hook 拒了这次输入：不入库、不建回合、不进上下文。吞掉它 =
                // 用户输入凭空消失且零回执，所以这条必须显式 toast。
                log::info!("prompt blocked for {session_id}: {reason}");
                self.toast(
                    NoticeLevel::Error,
                    format!("hook 拦下本次输入：{}", reason.replace('\n', " ")),
                );
            }
            SessionEvent::SessionRemoved { .. } => {
                self.toast(NoticeLevel::Warn, format!("会话 {session_id} 已被删除"));
                self.tabs.retain(|tab| tab != &session_id);
                self.sessions.remove(&session_id);
                self.sync_tracked();
                self.redraw_requested = true;
            }
            SessionEvent::SurfaceUpdated { op, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    crate::ui::v2::a2ui::apply_surface_op(&mut sess.surfaces, (**op).clone());
                }
                self.redraw_requested = true;
            }
            SessionEvent::AcpOptionsUpdated { .. } => {
                // TUI 不渲染 ACP 动态选项控件；重取快照时由 SessionSnapshot 权威同步。
            }
            SessionEvent::TodosUpdated { todos, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.todos = Some((**todos).clone());
                }
                self.redraw_requested = true;
            }
            SessionEvent::ResyncRequired { .. } => {
                // 已在 `handle_event_frame` 入口处理（关闸 + 重取快照）。
            }
        }
    }

    /// 权威 `InteractionView` → 本仓挂起面板。
    ///
    /// V3 把审批详情与 Ask 题目都做成**结构化字段**随交互帧下发，本仓不再取正文
    /// 内容、不再解析 JSON——面板弹出路径没有「正文取不到」这条失败分支。
    fn request_interaction(&mut self, session_id: String, interaction: InteractionView) {
        let interaction_id = interaction.interaction_id.as_str().to_owned();
        let call_id = interaction
            .tool_call_id
            .as_ref()
            .map(|id| id.as_str().to_owned());
        if self.suppressed_interactions.contains(&interaction_id)
            || call_id
                .as_deref()
                .is_some_and(|call_id| self.suppressed_interactions.contains(call_id))
        {
            return;
        }
        if self.has_pending_interaction(&session_id, &interaction_id, call_id.as_deref()) {
            return;
        }
        let kind = interaction.kind;
        match kind {
            InteractionKind::Permission => {
                let Some(view) = interaction.permission.as_ref() else {
                    log::warn!(
                        "interaction {interaction_id} for {session_id}: permission without details"
                    );
                    self.toast(NoticeLevel::Warn, "审批请求缺少结构化详情，面板未弹出");
                    return;
                };
                let Some(call_id) = call_id else {
                    log::warn!(
                        "interaction {interaction_id} for {session_id}: permission without call id"
                    );
                    return;
                };
                let panel = PermissionPanel::from_request_view(&interaction_id, &call_id, view);
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.restore_permission_from_snapshot(panel);
                }
            }
            InteractionKind::Ask => {
                let (mode, questions) = ask_panel_from_view(&interaction);
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.pending_ask = Some(AskPanel::new(interaction_id, mode, questions));
                    sess.scroll.follow = true;
                }
            }
            InteractionKind::Auth => {
                let msg = if let Some(auth) = interaction.auth.as_ref() {
                    format!(
                        "{} 登录：请打开 {} 输入验证码 {}",
                        auth.provider, auth.verification_uri, auth.user_code
                    )
                } else {
                    interaction.body.clone()
                };
                self.toast(NoticeLevel::Info, msg);
            }
        }
        self.redraw_requested = true;
    }

    fn has_pending_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        call_id: Option<&str>,
    ) -> bool {
        self.sessions.get(session_id).is_some_and(|sess| {
            sess.pending_ask
                .as_ref()
                .is_some_and(|panel| panel.interaction_id == interaction_id)
                || call_id.is_some_and(|call_id| {
                    sess.pending_permissions
                        .iter()
                        .any(|panel| panel.tool_call_id == call_id)
                })
        })
    }

    /// 大内容按哈希取回（有界预览，避免整块工具输出一次性进 TUI 内存）。
    fn download_transcript_contents(
        &mut self,
        session_id: String,
        content_ids: impl IntoIterator<Item = String>,
    ) {
        let Some(sess) = self.sessions.get_mut(&session_id) else {
            return;
        };
        let requested: Vec<_> = content_ids
            .into_iter()
            .filter(|content_id| {
                !sess.transcript_content.contains_key(content_id)
                    && sess.pending_transcript_content.insert(content_id.clone())
            })
            .collect();
        if requested.is_empty() {
            return;
        }
        self.spawn_api(move |api, tx| async move {
            use futures::StreamExt;
            futures::stream::iter(requested)
                .map(|content_id| {
                    let api = api.clone();
                    let tx = tx.clone();
                    let session_id = session_id.clone();
                    async move {
                        let result = match crate::protocol::ContentHash::from_hex(&content_id) {
                            Ok(hash) => api
                                .fetch_content(&hash)
                                .await
                                .map(transcript_content_preview),
                            Err(error) => Err(error.to_string()),
                        };
                        let _ = tx.send(AppMsg::Action(ActionResult::Content {
                            session_id,
                            content_id,
                            result,
                        }));
                    }
                })
                .buffer_unordered(8)
                .collect::<Vec<_>>()
                .await;
        });
    }

    /// 交互 resolved / dismissed：按 `interaction_id` 清对应挂起面板。
    fn clear_interaction(&mut self, session_id: &str, interaction_id: &str) {
        let Some(sess) = self.sessions.get_mut(session_id) else {
            return;
        };
        if sess
            .pending_ask
            .as_ref()
            .is_some_and(|p| p.interaction_id == interaction_id)
        {
            sess.pending_ask = None;
        }
    }


    fn restore_pending_interaction(&mut self, session_id: String, interaction: InteractionView) {
        self.request_interaction(session_id, interaction);
    }    // ───────────────────────── 后台结果 ─────────────────────────
    // ───────────────────────── 后台结果 ─────────────────────────

    fn handle_action(&mut self, action: ActionResult) {
        match action {
            ActionResult::Bootstrap { session_id, result } => {
                let snapshot = match result {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        self.toast(
                            NoticeLevel::Error,
                            format!("快照拉取失败[{session_id}]：{error}"),
                        );
                        return;
                    }
                };
                let transcript_content_ids =
                    conversation_transcript::content_ids_from_snapshot(&snapshot);
                let pending_interactions = snapshot.pending_interactions.clone();
                let subagents: Vec<String> = snapshot
                    .subagents
                    .iter()
                    .filter(|subagent| {
                        !matches!(
                            subagent.status,
                            crate::protocol::TeamAgentStatus::Completed
                                | crate::protocol::TeamAgentStatus::Errored
                                | crate::protocol::TeamAgentStatus::Shutdown
                        )
                    })
                    .map(|subagent| subagent.session_id.as_str().to_owned())
                    .collect();
                let activity = snapshot.activity;
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                // 游标先接管水位（快照是权威基线），再由 UI 投影消费同一快照；
                // 后续事件只经游标放行。
                let was_awaiting_resync = sess.cursor.awaiting_resync;
                sess.cursor.rebaseline(&snapshot);
                sess.cursor.reset_interactions();
                let first_load = !sess.ready;
                let was_follow = sess.scroll.follow;
                conversation_transcript::apply_snapshot(sess, &snapshot);
                // 吸顶 pin 兑现：快照里已经有对应回合的 user 文本时立即绑定。
                if let Some(text) = &sess.pending_user_pin
                    && let Some(turn) = sess
                        .timeline
                        .turns
                        .iter()
                        .rev()
                        .find(|turn| turn.user_text == *text)
                {
                    sess.pinned_user_turn = Some(turn.turn_id.clone());
                    sess.pending_user_pin = None;
                }
                if sess.pinned_user_turn.as_ref().is_some_and(|id| {
                    !sess.timeline.turns.iter().any(|turn| turn.turn_id == *id)
                }) {
                    sess.pinned_user_turn = None;
                }
                if (first_load || was_follow)
                    && sess.pinned_user_turn.is_none()
                    && sess.pending_user_pin.is_none()
                {
                    sess.scroll.follow = true;
                    sess.scroll.offset = 0;
                }
                // Snapshot 的活动状态与实时事件同一口径（working 收敛）。
                sync_streaming_from_timeline(sess);
                sess.conversation = Some(session::conversation_cache_from_snapshot(&snapshot));
                self.apply_child_activity_hint(&session_id, activity);
                // 快照的 `pending_interactions` 是 daemon 维护的未决集合：快照水位
                // 会跳过「快照中已经挂起」的事实，面必须从这里补。
                for interaction in pending_interactions {
                    self.restore_pending_interaction(session_id.clone(), interaction);
                }
                for child in subagents {
                    self.ensure_subagent_tracked(&session_id, &child);
                }
                // 快照落地是首屏草稿**最常见**的就绪点，在这里补发。
                self.maybe_autosend_pending_prompt(&session_id);
                if !transcript_content_ids.is_empty() {
                    self.download_transcript_contents(session_id.clone(), transcript_content_ids);
                }
                if was_awaiting_resync && self.tracked_session_ids.contains(&session_id) {
                    self.runtime.restart_stream(&session_id, snapshot.seq);
                }
                self.redraw_requested = true;
            }
            ActionResult::Workspaces { result } => {
                self.workspaces_fetching = false;
                match result {
                    Ok(entries) => {
                        // 空注册表 = 旧 daemon / 全未分组：管理台按平面列表退化。
                        self.workspaces = entries;
                        self.redraw_requested = true;
                    }
                    Err(e) => {
                        // 保留上一次快照，静默降级（管理台可用性不受影响）；
                        // 失败原因只进日志，不刷 toast 打断浏览。
                        log::warn!("workspace.list 失败: {e}");
                    }
                }
            }
            ActionResult::WorkspaceAck { label, result } => {
                match result {
                    Ok(()) => {
                        // 注册表归属/路径变了：注册表与会话列表都要重拉
                        //（workspace_id 是 session.list 条目的权威字段）。
                        self.fetch_workspaces();
                        self.session_list_at = None;
                        self.fetch_session_list();
                        self.toast(NoticeLevel::Info, format!("{label}成功"));
                    }
                    Err(e) => self.toast(NoticeLevel::Error, format!("{label}失败：{e}")),
                }
            }
            ActionResult::SessionCreated(result) => match result {
                Ok(summary) => {
                    let created = summary.session_id.as_str().to_owned();
                    if !self.tabs.contains(&created) {
                        self.open_session_tab(&created);
                        self.pending_creates.clear();
                        self.transfer_pending_initial_prompt();
                        self.toast(NoticeLevel::Info, format!("新会话已创建 {created}"));
                    }
                }
                Err(error) => {
                    // 拒绝是终态：不撤销 pending create 的话，状态栏的
                    // `· creating…` 会一直挂到超时，用户以为还在创建。
                    self.abort_pending_create(format!("新建会话: {error}"));
                }
            },
            ActionResult::Ack {
                session_id,
                label,
                result,
            } => match result {
                Ok(()) => {
                    if label == "发送" {
                        if let Some(session_id) = session_id.as_deref()
                            && self
                                .last_rejected_send
                                .as_ref()
                                .is_some_and(|(stashed, _)| stashed == session_id)
                        {
                            self.last_rejected_send = None;
                        }
                    }
                }
                Err(error) => {
                    if session_id.is_none() {
                        self.abort_pending_create(format!("{label}: {error}"));
                        return;
                    }
                    // 发送失败：本地乐观 pin 必须解开，草稿由调用方回填。
                    if label == "发送"
                        && let Some(sess) =
                            session_id.as_ref().and_then(|id| self.sessions.get_mut(id))
                    {
                        sess.pending_user_pin = None;
                        sess.pinned_user_turn = None;
                    }
                    self.toast(NoticeLevel::Error, format!("{label}: {error}"));
                }
            },
            ActionResult::Page { session_id, result } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                sess.loading_older = false;
                // 先算出要下载的内容（借用期内不能碰 `self`），出借用后再发请求。
                let mut stale_error: Option<String> = None;
                let mut content_ids = HashSet::new();
                match result {
                    Ok(page) => {
                        let cache = sess.transcript_content.clone();
                        sess.timeline.prepend_page(&page, &cache);
                        content_ids = conversation_transcript::content_ids_from_page(&page);
                    }
                    Err(error) => {
                        // `StaleCursor`：时间线代际变了，必须重取快照（绝不拼接）。
                        stale_error = Some(error);
                    }
                }
                if let Some(error) = stale_error {
                    log::warn!("transcript page failed for {session_id}: {error}");
                    self.toast(
                        NoticeLevel::Warn,
                        format!("更早回合取回失败（{error}），已重取快照"),
                    );
                    self.spawn_bootstrap(session_id);
                } else if !content_ids.is_empty() {
                    self.download_transcript_contents(session_id, content_ids);
                }
                self.redraw_requested = true;
            }
            ActionResult::Content {
                session_id,
                content_id,
                result,
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.pending_transcript_content.remove(&content_id);
                    match result {
                        Ok(text) => {
                            conversation_transcript::apply_hydrated_content(
                                sess,
                                &content_id,
                                &text,
                            );
                            sess.timeline.hydrate_content(&content_id, &text);
                            self.redraw_requested = true;
                        }
                        Err(error) => {
                            log::warn!(
                                "content fetch failed for {session_id}/{content_id}: {error}"
                            );
                        }
                    }
                }
            }
            ActionResult::SessionList(Ok(list)) => {
                self.session_list_refresh
                    .list_completed(true, Instant::now());
                // 新建会话的**兜底发现**：有在途 create 时把最新建的那个开出来。
                if !self.pending_creates.is_empty()
                    && let Some(entry) = list.iter().max_by_key(|e| e.created_at_ms)
                {
                    let session_id = entry.session_id.as_str().to_owned();
                    if !self.tabs.contains(&session_id) {
                        self.open_session_tab(&session_id);
                        self.pending_creates.clear();
                        self.transfer_pending_initial_prompt();
                        self.toast(NoticeLevel::Info, format!("新会话已创建 {session_id}"));
                    }
                }
                // 侧栏的活动点与已打开会话的活动状态都来自这里（V3 没有独立的
                // activity 端点，活动状态随摘要下发）。
                for entry in &list {
                    let session_id = entry.session_id.as_str().to_owned();
                    self.activity_cache.insert(session_id.clone(), entry.activity);
                    if let Some(sess) = self.sessions.get_mut(&session_id) {
                        sess.activity = Some(entry.activity);
                        sess.title = entry.title.clone();
                        if sess.tool_mode.is_empty() {
                            sess.tool_mode = session::tool_mode_label(entry.tool_mode).to_string();
                        }
                    }
                }
                self.session_list_cache = self.stable_session_order(list);
                self.session_list_at = Some(Instant::now());
                let count = self.filtered_sessions(self.home_show_archived).len();
                if count > 0 && self.home_selected >= count {
                    self.home_selected = count - 1;
                }
            }
            ActionResult::SessionList(Err(error)) => {
                self.session_list_refresh
                    .list_completed(false, Instant::now());
                self.toast(NoticeLevel::Error, format!("session.list: {error}"));
            }
            ActionResult::ProviderCatalog(Ok(catalog)) => {
                if self.provider_catalog.revision != catalog.revision {
                    log::info!(
                        "provider catalog updated: revision {} -> {} ({} providers)",
                        self.provider_catalog.revision,
                        catalog.revision,
                        catalog.providers.len()
                    );
                }
                self.provider_catalog = catalog;
                self.provider_catalog_fetched = true;
                if let Some(Overlay::Settings(st)) = self.overlays.last_mut() {
                    st.catalog = self.provider_catalog.clone();
                }
            }
            ActionResult::ProviderCatalog(Err(error)) => {
                log::warn!("config.providers: {error}");
            }
            ev @ (ActionResult::PairInvite(..)
            | ActionResult::Devices(..)
            | ActionResult::DeviceRevoked { .. }
            | ActionResult::RemoteReconnect { .. }) => self.handle_remote_result(ev),
            ActionResult::Account(result) => self.handle_account_result(result),
            ActionResult::ConfigLoaded(Ok(dto)) => {
                self.config = Some(dto);
                // 设置页可能先于配置加载打开：凭据来源在这里才第一次知道，
                // 账号行摘要/模型候选要跟着补一次（否则账号档会显示成 BYOK）。
                self.after_config_loaded();
            }
            ActionResult::ConfigLoaded(Err(error)) => {
                self.toast(NoticeLevel::Error, format!("config.load: {error}"));
            }
            ActionResult::ConfigWrite { label, result } => match result {
                Ok(dto) => {
                    self.toast(NoticeLevel::Info, format!("{label} 已保存"));
                    self.settings_saving = false;
                    if label == "设置"
                        && let Some(dto) = dto
                    {
                        self.config = Some(dto);
                        for overlay in &mut self.overlays {
                            if let Overlay::Settings(st) = overlay {
                                st.draft = Default::default();
                            }
                        }
                        self.after_config_loaded();
                    }
                }
                Err(error) => {
                    if label == "设置" {
                        self.settings_saving = false;
                    }
                    self.toast(NoticeLevel::Error, format!("{label}: {error}"));
                }
            },
            ActionResult::Uploaded {
                session_id,
                path,
                result,
            } => match result {
                Ok(hash) => {
                    let Some(sess) = self.sessions.get_mut(&session_id) else {
                        // 上传途中目标会话被关闭（异步竞态）：上传成功也无处可挂，
                        // 必须说出来而不是静默丢弃。
                        self.toast(
                            NoticeLevel::Error,
                            format!("附件已上传但目标会话已关闭：{session_id}"),
                        );
                        return;
                    };
                    sess.composer.attachments.push(session::Attachment {
                        content: ContentRef::Blob {
                            hash,
                            len: 0,
                        },
                    });
                    self.toast(NoticeLevel::Info, "附件已上传".to_string());
                }
                Err(error) => {
                    self.toast(NoticeLevel::Error, format!("附件上传失败 {path}: {error}"));
                }
            },
            ActionResult::Todos { session_id, result } => {
                self.todos_fetching.remove(&session_id);
                match result {
                    Ok(todos) => {
                        if let Some(sess) = self.sessions.get_mut(&session_id) {
                            sess.todos = Some(todos);
                        }
                    }
                    Err(error) => log::warn!("todo.status for {session_id}: {error}"),
                }
            }
            ActionResult::Team { session_id, result } => match result {
                Ok(overview) => {
                    self.teams
                        .entry(session_id.clone())
                        .or_default()
                        .replace_from_snapshot(overview.team);
                    self.reconcile_team_tracking(&session_id);
                    self.flush_pending_team_status();
                    self.redraw_requested = true;
                }
                Err(error) => {
                    log::warn!("team snapshot for {session_id} failed: {error}");
                }
            },
        }
    }

    // ───────────────────────── 标签页 / 会话 ─────────────────────────

    fn sync_tracked(&mut self) {
        // 只有**可见** tab + 正在跟踪的子代理 session_id 挂 v2 stream
        // （各自独立）。后台 tab 停流：省掉无人观看的逐字 delta 处理，
        // 活动状态仍经 control 通道 `D::Activity` 推送（侧栏依赖它）；
        // 切回时 activate_stream 的初始快照自动重基线，模型无需手工修复。
        //
        // 内存上界交给既有机制（见模块头注释）：backend 对 seal 回合 offload
        // 壳化（实测 140KB→10KB/回合），前端缓存由 TranscriptCaches LRU 兜底；
        // 客户端不再做回合数切片（TURNS_CAP 的教训见模块头）。
        let mut session_ids: Vec<String> = Vec::new();
        if let Some(active_id) = self.tabs.get(self.active) {
            session_ids.push(active_id.clone());
        }
        for s in &self.subagent_session_ids {
            if !session_ids.contains(s) {
                session_ids.push(s.clone());
            }
        }
        for id in &self.tabs {
            let suspended = !session_ids.contains(id);
            if let Some(session) = self.sessions.get_mut(id) {
                session.suspended = suspended;
            }
        }
        self.tracked_session_ids = session_ids.iter().cloned().collect();
        self.runtime.set_tracked_session_ids(session_ids);
    }

    pub fn toast(&mut self, level: NoticeLevel, text: impl Into<String>) {
        self.redraw_requested = true;
        self.toasts.push_back(Toast {
            level,
            text: text.into(),
            at: Instant::now(),
        });
        while self.toasts.len() > 8 {
            self.toasts.pop_front();
        }
    }

    // ───────────────────────── 滚动 ─────────────────────────

    /// app → daemon 异步出口的唯一入口：集中克隆 client/msg_tx 并 spawn。
    /// 今后如需统一超时/退避/取消/指标，只需叠加在此处。
    ///
    /// 没有连接（测试替身）时**任务照起**：取用连接的那一步会返回 `Err`，结果照常
    /// 经 `AppMsg::Action` 回来——「上传目标是哪个 session_id」这类归属信息因此仍可断言。
    /// 后台重新 bootstrap 一个 session_id（v2 流建立/重连、或 reset 后）。
    fn spawn_bootstrap(&mut self, session_id: String) {
        self.spawn_bootstrap_after(session_id, Duration::ZERO);
    }

    fn spawn_bootstrap_after(&mut self, session_id: String, delay: Duration) {
        self.spawn_api(move |api, tx| async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let result = api.bootstrap(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Bootstrap {
                session_id,
                result,
            }));
        });
    }

    fn active_read_only(&self) -> bool {
        self.active_session().is_some_and(SessionState::is_read_only)
    }

    /// 只读（reset）时的写控制统一拦截；interaction 应答不经过这里。
    /// （上游已移除全会话 driver 席位，sends 不再被 driver gate。）
    fn reject_if_read_only(&mut self, action: &str) -> bool {
        if !self.active_read_only() {
            return false;
        }
        self.toast(NoticeLevel::Warn, format!("会话只读，{action}不可用"));
        true
    }

    pub(super) fn spawn_api<F, Fut>(&self, task: F)
    where
        F: FnOnce(ApiCtx, tokio::sync::mpsc::UnboundedSender<AppMsg>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        let api = ApiCtx {
            runtime: self.runtime.client_opt().map(|_| self.runtime.clone()),
        };
        let tx = self.msg_tx.clone();
        // 同步上下文（单测里的 `#[test]` 路径）没有当前 runtime：回落到
        // `qaqh-client` 的全局运行时，而不是让 `tokio::spawn` panic。
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move { task(api, tx).await });
            }
            Err(_) => {
                qaqh_client::runtime_handle().spawn(async move { task(api, tx).await });
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        use ratatui::crossterm::event::KeyModifiers;

        let key = keymap::normalize_key(key);

        // 粘贴护栏：记录按键节拍（洪流判定与抑制在 composer_key 的 Enter 路径）。
        self.paste_guard.observe(Instant::now());

        let global = keymap::map_global_key(&key);
        let blocking_modal = self.active_session().is_some_and(|session| {
            session.active_permission().is_some()
                || session.pending_ask.is_some()
        });
        // 阻塞式交互期间只放行退出键，避免 Ctrl+L/Ctrl+,/F1 等全局键把
        // overlay 压在 Modal 下方，随后 Esc 误落到 permission/ask/plan。
        if blocking_modal
            && !matches!(global, Some(GlobalKey::QuitArmed | GlobalKey::QuitNow))
            && self.modal_key(key)
        {
            return;
        }

        // 退出与全局键：先经 keymap 纯映射（可单测），再做状态副作用。
        match global {
            Some(GlobalKey::QuitArmed) => {
                if self.quit_armed.is_some() {
                    self.quit = true;
                } else {
                    self.quit_armed = Some(Instant::now());
                    self.toast(NoticeLevel::Info, "再按一次 Ctrl+C 退出");
                }
                return;
            }
            Some(GlobalKey::QuitNow) => {
                self.quit = true;
                return;
            }
            Some(GlobalKey::NewSession) => {
                if self.tabs.is_empty() && self.startup_intent == StartupIntent::New {
                    self.start_draft_conversation();
                } else {
                    self.new_session();
                }
                return;
            }
            Some(GlobalKey::ThinkingOverlay) => {
                self.open_thinking_overlay();
                return;
            }
            Some(GlobalKey::CloseTab) => {
                if let Some(session_id) = self.active_session_id() {
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::CloseTab(session_id),
                    });
                }
                return;
            }
            Some(GlobalKey::ToggleThinking) => {
                self.toggle_latest_thinking();
                return;
            }
            Some(GlobalKey::ToggleTool) => {
                self.toggle_latest_tool();
                return;
            }
            Some(GlobalKey::SessionList) => {
                if self.overlays.is_empty() && !self.sidebar.focused && self.is_sidebar_visible() {
                    self.focus_sidebar();
                } else {
                    self.sidebar.focused = false;
                    self.open_session_list();
                }
                return;
            }
            Some(GlobalKey::ToggleSidebar) => {
                self.toggle_sidebar();
                return;
            }
            Some(GlobalKey::FocusSidebar) => {
                self.toggle_sidebar_focus();
                return;
            }
            Some(GlobalKey::ToggleSettings) => {
                self.toggle_settings();
                return;
            }
            Some(GlobalKey::Help) => {
                self.toggle_overlay(Overlay::Help);
                return;
            }
            Some(GlobalKey::ToggleWorkspace) => {
                let opening = !self.show_workspace;
                self.show_workspace = !self.show_workspace;
                if opening && let Some(session_id) = self.active_session_id() {
                    self.fetch_todos(session_id);
                }
                return;
            }
            Some(GlobalKey::ToggleTodoDetail) => {
                self.show_todo_detail = !self.show_todo_detail;
                return;
            }
            Some(GlobalKey::Reconnect) => {
                self.request_reconnect();
                return;
            }
            None => {}
        }

        // Alt+数字 / Alt+方向：标签切换（目标计算为纯函数，见 keymap）。
        if key.modifiers.contains(KeyModifiers::ALT)
            && let Some(next) = keymap::alt_tab_target(self.active, self.tabs.len(), key.code)
        {
            self.select_tab(next);
            // 切标签即退出子代理观测（观测作用域属于原标签）。
            if self.inspecting() {
                self.exit_inspect();
            }
            // 上一条标签遗留的确认/附件 overlay 属于旧 session_id：不能跟着切过来。
            self.prune_overlays_for_active_session_id();
            if let Some(session_id) = self.active_session_id() {
                self.fetch_team(session_id);
            }
            // 流跟随焦点：旧 active 停流挂起，新 active 重新挂流并经初始
            // 快照重基线（停流期间错过的 delta 由快照补齐）。
            self.sync_tracked();
            return;
        }

        // 交互弹窗（permission > ask > plan）吃掉全部按键。
        if self.modal_key(key) {
            return;
        }

        // 覆盖层。
        if self.overlay_key(key) {
            return;
        }

        // 子代理视图栈导航（弹窗/覆盖层优先级之后）：Ctrl+↑ 深入/下一个，
        // Ctrl+↓ 返回父会话，Esc 退出观测。
        if self.subagent_nav_key(key) {
            return;
        }

        // 观测模式（只读）：滚动键作用于子代理视图，其余按键一律吞掉，
        // 避免误输入到隐藏的父会话 composer。
        if self.inspecting() {
            self.inspect_key(key);
            return;
        }
        if self.sidebar_key(key) {
            return;
        }

        // 首页（无 tab 且无覆盖层时）。
        //
        // 普通启动的品牌首屏把按键全部交给 draft composer：用户输入第一句后
        // 才创建会话，不再要求先按 Ctrl+N。`resume` 的列表关闭后也回到同一输入框。
        if self.tabs.is_empty() {
            if self.overlays.is_empty() {
                self.draft_key(key);
                return;
            }
            if self.home_key(key) {
                return;
            }
        }

        // Composer。
        self.composer_key(key);
    }

    fn toggle_overlay(&mut self, overlay: Overlay) {
        let same = self
            .overlays
            .last()
            .map(|o| std::mem::discriminant(o) == std::mem::discriminant(&overlay))
            .unwrap_or(false);
        if same {
            self.overlays.pop();
        } else {
            self.overlays.push(overlay);
        }
    }
}

pub fn truncate_str(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

/// 当前 Unix 毫秒（v3 事件帧不携带墙钟；输出速率的端点用到达时刻近似）。
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::v3_fixtures as fx;

    fn app() -> (App, tokio::sync::mpsc::UnboundedReceiver<AppMsg>) {
        App::new_for_test()
    }

    fn open(app: &mut App) {
        let session_id = fx::session_id().as_str().to_owned();
        app.sessions
            .insert(session_id.clone(), SessionState::new(session_id.clone()));
        app.tabs.push(session_id);
        app.active = 0;
    }

    fn session(app: &App) -> &SessionState {
        app.sessions
            .get(fx::session_id().as_str())
            .expect("会话应已打开")
    }

    fn session_mut(app: &mut App) -> &mut SessionState {
        let key = fx::session_id().as_str().to_owned();
        app.sessions.get_mut(&key).expect("会话应已打开")
    }

    /// **游标闸**：低于水位的重放帧必须被丢弃，`ResyncRequired` 之后一律关闸。
    ///
    /// 反证：把 `EventCursor::accept` 换成无条件 `true`，第一条断言立刻变红；
    /// 去掉 `awaiting_resync` 判定，第二条变红。
    #[test]
    fn event_cursor_drops_replayed_frames_and_gates_after_resync() {
        let mut cursor = session::EventCursor::default();
        let first = fx::frame(
            5,
            fx::answer_delta("b1", "第一条"),
        );
        assert!(cursor.accept(&first), "首帧必须放行");
        assert_eq!(cursor.last_seq, 5);

        let replay = fx::frame(5, fx::answer_delta("b1", "重放"));
        assert!(!cursor.accept(&replay), "同 seq 的重放必须丢弃");
        let older = fx::frame(4, fx::answer_delta("b1", "更旧"));
        assert!(!cursor.accept(&older), "更旧的帧必须丢弃");

        cursor.require_resync(9);
        assert!(cursor.awaiting_resync, "resync 必须关闸");
        let fresh = fx::frame(6, fx::answer_delta("b1", "新帧"));
        assert!(!cursor.accept(&fresh), "关闸期间任何增量都不得摄入");

        let mut snapshot = fx::snapshot();
        snapshot.seq = 6;
        snapshot.timeline_epoch = 9;
        cursor.rebaseline(&snapshot);
        assert!(!cursor.awaiting_resync, "快照落地必须放闸");
        assert!(cursor.accept(&fx::frame(7, fx::answer_delta("b1", "继续"))));
    }

    /// **断流防活锁回归**：收到 `ResyncRequired` 时绝不能硬传 `since_seq = 0` 抢跑重连；
    /// 必须先关闸停流并等 `Bootstrap` 落地，再用权威 `snapshot.seq` 重订流（且连续缺口退避递增）。
    #[test]
    fn resync_required_waits_for_snapshot_seq_before_restarting_stream() {
        let (mut app, _rx) = app();
        open(&mut app);
        let sid = fx::session_id().as_str().to_owned();
        app.tracked_session_ids.insert(sid.clone());
        let _ = app.runtime.take_recorded_starts();

        // 1. 收到 CursorGap：立即关闸，绝不调用 restart_stream(..., 0)。
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: sid.clone(),
            frame: Box::new(fx::frame(
                10,
                SessionEvent::ResyncRequired {
                    session_id: fx::session_id(),
                    reason: crate::protocol::ResyncReason::CursorGap,
                    timeline_epoch: 2,
                },
            )),
        }));
        assert!(session(&app).cursor.awaiting_resync);
        assert_eq!(
            session(&app).cursor.resync_backoff(),
            Duration::ZERO,
            "首次 resync 应 0ms 立即恢复"
        );
        assert!(
            app.runtime.take_recorded_starts().is_empty(),
            "收到 ResyncRequired 时严禁立即以 since_seq=0 重启流"
        );

        // 2. 快照落地后以权威 seq=42 重启流。
        let mut snapshot = fx::snapshot();
        snapshot.seq = 42;
        snapshot.timeline_epoch = 2;
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(snapshot.clone())),
        }));
        assert!(!session(&app).cursor.awaiting_resync);
        assert_eq!(app.runtime.take_recorded_starts(), vec![(sid.clone(), 42)]);

        // 3. 正常态下再次收到冗余 Bootstrap 不得重复重启流。
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(snapshot)),
        }));
        assert!(app.runtime.take_recorded_starts().is_empty());

        // 4. 若未经过正常帧而连续触发 ResyncRequired，退避必须生效，并在 accept 正常帧后清零。
        for _ in 0..2 {
            app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
                session_id: sid.clone(),
                frame: Box::new(fx::frame(
                    43,
                    SessionEvent::ResyncRequired {
                        session_id: fx::session_id(),
                        reason: crate::protocol::ResyncReason::CursorGap,
                        timeline_epoch: 2,
                    },
                )),
            }));
        }
        assert!(
            session(&app).cursor.resync_backoff() >= Duration::from_millis(500),
            "连续 resync 必须触发退避防风暴"
        );
        let mut recovered = fx::snapshot();
        recovered.seq = 50;
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(recovered)),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: sid,
            frame: Box::new(fx::frame(51, fx::answer_delta("b1", "恢复"))),
        }));
        assert_eq!(session(&app).cursor.resync_backoff(), Duration::ZERO);
    }

    /// **快照投影**：快照里的块/工具/回合终态必须一次投影到位。
    ///
    /// 反证：把 `apply_snapshot` 里的 `replace_from_snapshot` 去掉，下面三条断言
    /// （回合数 / 块文本 / 工具终态）同时变红。
    #[test]
    fn bootstrap_applies_snapshot_turns_blocks_and_tools() {
        let (mut app, _rx) = app();
        open(&mut app);
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![
            fx::turn_summary("t1", 1, Some(crate::protocol::TurnTerminal::Completed)),
            fx::turn_summary("t2", 2, None),
        ];
        snapshot.tail_blocks = vec![
            fx::user_block("b1", "t1", 1, "跑一下测试"),
            fx::answer_block("b2", "t1", 2, "跑完了"),
            fx::tool_block("b3", "t2", 3, "c1"),
        ];
        snapshot.tool_calls = vec![fx::tool_view(
            "c1",
            "t2",
            "bash",
            crate::protocol::ToolCallStatus::Succeeded,
        )];
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: fx::session_id().as_str().to_owned(),
            result: Ok(Box::new(snapshot)),
        }));

        let state = session(&app);
        assert_eq!(state.timeline.turns.len(), 2, "两个回合都必须投影");
        assert_eq!(state.timeline.turns[0].user_text, "跑一下测试");
        assert!(
            state.timeline.turns[0].sealed,
            "带终态的回合必须封口（否则 spinner 永不收口）"
        );
        let tool = state.timeline.turns[1].rounds[0].blocks[0]
            .tool
            .as_ref()
            .expect("工具块必须带上工具卡");
        assert_eq!(tool.name, "bash");
        assert_eq!(tool.state, crate::app::transcript_view::TimelineToolState::Succeeded);
    }

    /// **流式归位**：`AnswerDelta` 先于 `TimelineAppended` 到达时块落在最新回合，
    /// 权威 `TimelineAppended` 到达后仍在同一回合（不得复制成两块）。
    #[test]
    fn streamed_block_is_rehomed_without_duplication() {
        let (mut app, _rx) = app();
        open(&mut app);
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(1, fx::turn_started("t1", 1_757_800_000_000))),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(2, fx::answer_delta("b1", "你好"))),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(3, fx::block_final("b1", "你好，世界"))),
        }));

        let state = session(&app);
        let blocks = &state.timeline.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1, "同 id 的块不得复制");
        assert_eq!(blocks[0].text, "你好，世界", "定稿全文必须覆盖增量");
    }

    /// **整枝**：`TimelineTruncated` 按权威集合删回合，并解开指向它的 pin。
    #[test]
    fn timeline_truncated_removes_turns_and_clears_pins() {
        let (mut app, _rx) = app();
        open(&mut app);
        session_mut(&mut app).timeline.turns.push(crate::app::timeline_model::Turn {
            turn_id: "t1".into(),
            turn_index: Some(1),
            started_at_ms: None,
            user_text: "第一轮".into(),
            state: crate::app::transcript_view::TimelineTurnState::Completed,
            failure: None,
            sealed: true,
            offloaded: false,
            thinking: Default::default(),
            rounds: Vec::new(),
        });
        session_mut(&mut app).pinned_user_turn = Some("t1".into());

        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(
                1,
                SessionEvent::TimelineTruncated {
                    session_id: fx::session_id(),
                    from_turn_id: fx::turn_id("t1"),
                    removed_turn_ids: vec![fx::turn_id("t1")],
                    timeline_epoch: 2,
                },
            )),
        }));

        let state = session(&app);
        assert!(state.timeline.turns.is_empty(), "被删回合必须整枝");
        assert!(state.pinned_user_turn.is_none(), "指向已删回合的 pin 必须解开");
        assert_eq!(state.cursor.timeline_epoch(), 2, "代际必须跟随事件");
    }

    /// **Ask 面板**：V3 的结构化多题直供 → 面板题目数与模式。
    #[test]
    fn ask_panel_from_view_keeps_all_questions() {
        let interaction = InteractionView {
            interaction_id: crate::protocol::InteractionId::new("i1").expect("id"),
            turn_id: None,
            kind: InteractionKind::Ask,
            tool_call_id: None,
            title: "确认".into(),
            body: "请回答".into(),
            options: Vec::new(),
            choices: Vec::new(),
            questions: vec![
                crate::protocol::AskQuestionView {
                    id: "q1".into(),
                    prompt: "先做哪个？".into(),
                    options: vec!["A".into(), "B".into()],
                    allow_free_text: true,
                    multiple: false,
                },
                crate::protocol::AskQuestionView {
                    id: "q2".into(),
                    prompt: "还有什么？".into(),
                    options: Vec::new(),
                    allow_free_text: true,
                    multiple: false,
                },
            ],
            permission: None,
            auth: None,
            expires_at_ms: None,
        };
        let (mode, questions) = ask_panel_from_view(&interaction);
        assert_eq!(mode, session::AskMode::Batch);
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].id, "q1");
        assert_eq!(questions[0].options, vec!["A".to_string(), "B".to_string()]);
    }

    /// **空题目兜底**：零题目的 Ask 也必须给一道自由文本题（空面板会吞掉按键）。
    #[test]
    fn ask_panel_from_view_falls_back_to_free_text() {
        let interaction = InteractionView {
            interaction_id: crate::protocol::InteractionId::new("i2").expect("id"),
            turn_id: None,
            kind: InteractionKind::Ask,
            tool_call_id: None,
            title: "确认".into(),
            body: "继续吗".into(),
            options: vec!["是".into()],
            choices: Vec::new(),
            questions: Vec::new(),
            permission: None,
            auth: None,
            expires_at_ms: None,
        };
        let (mode, questions) = ask_panel_from_view(&interaction);
        assert_eq!(mode, session::AskMode::Single);
        assert_eq!(questions.len(), 1);
        assert!(questions[0].allow_custom);
    }

    /// **审批面板**：结构化字段逐项投影（类别/风险词表）。
    #[test]
    fn permission_panel_from_view_maps_category_and_risk() {
        let view = crate::protocol::PermissionRequestView {
            tool_name: "bash".into(),
            action_summary: Some("rm -rf build".into()),
            justification: None,
            reason: "需要写权限".into(),
            paths: vec!["build".into()],
            category: "exec".into(),
            level: 3,
            risk: "high".into(),
            consequence: "会删除构建产物".into(),
        };
        let panel = PermissionPanel::from_request_view("int_1", "c1", &view);
        assert_eq!(panel.category, session::PermissionCategory::Exec);
        assert_eq!(panel.risk, session::PermissionRisk::High);
        assert_eq!(panel.tool_call_id, "c1");
        assert_eq!(panel.paths, vec!["build".to_string()]);
    }

    /// **失败要出声**：命令失败必须落一条 Error toast（不许静默）。
    #[test]
    fn ack_failure_raises_visible_toast() {
        let (mut app, _rx) = app();
        open(&mut app);
        app.handle(AppMsg::Action(ActionResult::Ack {
            session_id: Some(fx::session_id().as_str().to_owned()),
            label: "发送",
            result: Err("daemon 拒绝".into()),
        }));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.level == NoticeLevel::Error && toast.text.contains("发送")),
            "失败必须可见：{:?}",
            app.toasts
        );
    }

    /// 相位派生：流告警只把「就绪」细化为「就绪但有流告警」，不降级成 `Lost`
    /// （连接本身还在，控制面照常可用）；`Lost` 才保留连接级错误文案。
    #[test]
    fn stream_issue_refines_ready_phase_without_losing_it() {
        let mut issues = StreamIssues::default();
        issues.raise(StreamKey::Session("s1".into()), "重连中".to_string());
        let (phase, error) = reconcile_conn(&ConnPhase::Ready, &issues, None);
        assert_eq!(
            phase,
            ConnPhase::ReadyWithIssue,
            "单流告警不是连接丢失"
        );
        assert_eq!(error.as_deref(), Some("重连中"), "告警文案必须上屏");

        let mut issues = StreamIssues::default();
        issues.raise(StreamKey::Session("s1".into()), "重连中".to_string());
        let (phase, error) = reconcile_conn(&ConnPhase::Lost, &issues, Some("连接断了".into()));
        assert_eq!(phase, ConnPhase::Lost);
        assert_eq!(
            error.as_deref(),
            Some("连接断了"),
            "Lost 必须保留连接级原因而不是被流告警顶掉"
        );
    }

    /// 截断工具输出时的字符串边界安全（UTF-8 不得被切断）。
    ///
    /// 阶梯约定：超长时给 `max - 1` 个字符 + 省略号（总宽 = `max` 列）。
    #[test]
    fn truncate_str_keeps_char_boundaries() {
        assert_eq!(truncate_str("中文字符", 2), "中…");
        assert_eq!(truncate_str("中文字符", 3), "中文…");
        assert_eq!(truncate_str("abc", 10), "abc");
    }
}
