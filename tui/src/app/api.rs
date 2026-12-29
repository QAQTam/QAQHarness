//! 后台任务取用的 API 句柄（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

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

pub(super) fn transcript_content_preview(bytes: Vec<u8>) -> String {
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
