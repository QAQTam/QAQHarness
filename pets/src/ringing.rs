//! 纯血 RingingV3 客户端（宪法 #6 / ADR-0042）：
//!
//! * 连接发现走 `qaqh_client::v3::V3Client::connect_local`（launch_if_missing = false，
//!   桌宠绝不擅自拉起后台 daemon）；
//! * 事件只消费 `qaqh_protocol::SessionEvent` 强类型帧，**零 V2 类型、零 SSE、零 JSON 值解析**；
//! * daemon 缺席时按键退避重连，绝不空转刷屏。
//!
//! 本文件只负责“协议 → 跨平台信号（PetEvent）”的翻译与订阅生命周期；
//! 状态跃迁全部落在 state.rs，因此协议层可被无头单测直接反证。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use qaqh_client::v3::{ClientError, V3Client, YamuxTransport};
use qaqh_protocol::{
    AccountRequest, AccountResponse, ActivityState, ContentRef, ControlRequest, ControlResponse,
    DsBalanceView, SessionEvent, SessionId, SessionRequest, SessionResponse, SessionSummary,
    TurnTerminal,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::config::{PetConfig, data_root};
use crate::state::{BackendCmd, BalanceSnapshot, PetEvent};

/// daemon 缺席时的首个重连退避。
const RECONNECT_MIN: Duration = Duration::from_secs(2);
/// 重连退避上限（daemon 可能整晚不开，绝不无限加速重试）。
const RECONNECT_MAX: Duration = Duration::from_secs(30);
/// 会话发现周期。
const SESSION_POLL: Duration = Duration::from_secs(4);
/// 余额刷新周期。
const BALANCE_POLL: Duration = Duration::from_secs(60);
/// 事件流中断后的首个重订阅退避。
const STREAM_RETRY_MIN: Duration = Duration::from_millis(500);
/// 事件流重订阅退避上限。
const STREAM_RETRY_MAX: Duration = Duration::from_secs(10);

/// 跨线程事件发射器（UI 侧实现为 calloop 通道写入）。
pub type Emitter = Arc<dyn Fn(PetEvent) + Send + Sync>;

/// 后台 RingingV3 主循环：永不返回（除非 tokio 运行时被销毁）。
pub async fn run_ringing_loop(
    config: PetConfig,
    emit: Emitter,
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCmd>,
) {
    let instance_id = format!("qaqh-pet-{}", uuid::Uuid::new_v4());
    let root = data_root();
    let mut backoff = RECONNECT_MIN;
    loop {
        match connect(&root, &instance_id).await {
            Ok(client) => {
                backoff = RECONNECT_MIN;
                emit(PetEvent::DaemonConnected(true));
                let reason = run_connected(&client, &config, &emit, &mut cmd_rx).await;
                emit(PetEvent::DaemonConnected(false));
                emit(PetEvent::WatchedSession(None));
                eprintln!("[qaqh-pet] RingingV3 订阅结束: {reason}");
            }
            Err(error) => {
                emit(PetEvent::DaemonConnected(false));
                // daemon 未启动是常态：退避后静默重试，不刷屏。
                eprintln!(
                    "[qaqh-pet] RingingV3 连接失败（{error}），{}s 后重试",
                    backoff.as_secs()
                );
            }
        }
        sleep_or_drain(backoff, &mut cmd_rx).await;
        backoff = (backoff * 2).min(RECONNECT_MAX);
    }
}

/// 建立本地 V3 连接（不拉起 daemon）。
async fn connect(root: &Path, instance_id: &str) -> Result<V3Client<YamuxTransport>, ClientError> {
    V3Client::connect_local(root, None, &channel(), instance_id, false).await
}

/// 已连接状态下的订阅循环；返回跳出原因（用于日志与重连）。
async fn run_connected(
    client: &V3Client<YamuxTransport>,
    config: &PetConfig,
    emit: &Emitter,
    cmd_rx: &mut mpsc::UnboundedReceiver<BackendCmd>,
) -> String {
    let mut since_seq: u64 = 0;
    let mut watched: Option<SessionId> = None;
    let mut last_balance = Instant::now() - BALANCE_POLL;
    let mut stream_backoff = STREAM_RETRY_MIN;

    loop {
        if last_balance.elapsed() >= BALANCE_POLL {
            last_balance = Instant::now();
            match refresh_balance(client, config.low_balance).await {
                Ok(snapshot) => emit(PetEvent::Balance(snapshot)),
                Err(error) => return format!("余额查询失败: {error}"),
            }
        }

        // 1) 会话发现：待审批 > 运行中 > 取消中 > 最近更新。
        let target = match pick_target_session(client).await {
            Ok(target) => target,
            Err(error) => return format!("会话列表失败: {error}"),
        };
        if target != watched {
            since_seq = 0;
            watched = target;
            emit(PetEvent::WatchedSession(
                watched.as_ref().map(|id| id.as_str().to_string()),
            ));
        }
        let Some(session_id) = watched.clone() else {
            // 无活跃会话：等一个轮询周期，期间仍响应余额刷新命令。
            let mut ticker = tokio::time::interval(SESSION_POLL);
            ticker.tick().await;
            tokio::select! {
                _ = ticker.tick() => {}
                Some(_cmd) = cmd_rx.recv() => {}
            }
            continue;
        };

        // 2) 订阅事件流。帧读取跑在独立任务里：next_frame 不是 cancel-safe，
        //    绝不能让 select! 半路丢弃读到一半的帧（否则整条流错位）。
        let stream = match client.attach_session(&session_id, since_seq).await {
            Ok(stream) => stream,
            Err(error) => return format!("订阅会话 {} 失败: {error}", session_id.as_str()),
        };
        let (frame_tx, mut frame_rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_frames(stream, frame_tx));

        let mut ticker = tokio::time::interval(SESSION_POLL);
        ticker.tick().await;
        // 事件流中断只重订阅，控制面失败才回到上层重连（since_seq 因此是真续订锚点）。
        let outcome = loop {
            tokio::select! {
                frame = frame_rx.recv() => {
                    match frame {
                        Some(Ok(frame)) => {
                            since_seq = frame.meta.seq;
                            stream_backoff = STREAM_RETRY_MIN;
                            if let Some(event) = translate_event(&frame.event) {
                                emit(event);
                            }
                        }
                        Some(Err(error)) => break Outcome::Stream(format!("事件流中断: {error}")),
                        None => break Outcome::Stream("事件流任务意外结束".to_string()),
                    }
                }
                _ = ticker.tick() => {
                    if last_balance.elapsed() >= BALANCE_POLL {
                        last_balance = Instant::now();
                        match refresh_balance(client, config.low_balance).await {
                            Ok(snapshot) => emit(PetEvent::Balance(snapshot)),
                            Err(error) => break Outcome::Control(format!("余额查询失败: {error}")),
                        }
                    }
                    match pick_target_session(client).await {
                        Ok(next) if next != watched => {
                            since_seq = 0;
                            break Outcome::Stream("切换会话".to_string());
                        }
                        Ok(_) => {}
                        Err(error) => break Outcome::Control(format!("会话列表失败: {error}")),
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(BackendCmd::RefreshBalance) => {
                            if let Ok(snapshot) =
                                refresh_balance(client, config.low_balance).await
                            {
                                emit(PetEvent::Balance(snapshot));
                            }
                        }
                        None => break Outcome::Control("命令通道关闭".to_string()),
                    }
                }
            }
        };
        reader.abort();
        match outcome {
            Outcome::Control(reason) => return reason,
            Outcome::Stream(reason) => {
                eprintln!(
                    "[qaqh-pet] {reason}；{}ms 后按 seq={since_seq} 重订阅",
                    stream_backoff.as_millis()
                );
                tokio::time::sleep(stream_backoff).await;
                stream_backoff = (stream_backoff * 2).min(STREAM_RETRY_MAX);
            }
        }
    }
}

/// 跳出事件流循环的两类原因：控制面失败要重连，事件流中断只需重订阅。
enum Outcome {
    /// 控制面（List / 余额）不可用。
    Control(String),
    /// 事件流中断或需要切换会话。
    Stream(String),
}

/// 逐帧读取事件流并转发（流的唯一持有者，保证 next_frame 永不被半路取消）。
async fn read_frames<S>(
    mut stream: qaqh_client::v3::SessionEventsStream<S>,
    tx: mpsc::UnboundedSender<Result<qaqh_protocol::SessionEventFrame, ClientError>>,
) where
    S: tokio::io::AsyncRead + Unpin,
{
    loop {
        let frame = stream.next_frame().await;
        let failed = frame.is_err();
        if tx.send(frame).is_err() || failed {
            return;
        }
    }
}

/// 会话发现：一次 Session(List) 往返，挑出最该被观察的会话。
async fn pick_target_session(
    client: &V3Client<YamuxTransport>,
) -> Result<Option<SessionId>, ClientError> {
    let response = client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: false,
        }))
        .await?;
    let ControlResponse::Session(SessionResponse::Sessions(list)) = response else {
        return Err(ClientError::Protocol(format!(
            "Session(List) 回执形状不符: {response:?}"
        )));
    };
    Ok(pick_session(&list).map(|summary| summary.session_id.clone()))
}

/// 选择最值得观察的会话（纯函数，便于无头反证）。
///
/// 优先级：待审批 > 运行中 > 取消中 > 最近更新；归档会话一律跳过。
pub fn pick_session(list: &[SessionSummary]) -> Option<&SessionSummary> {
    list.iter()
        .filter(|summary| !summary.archived)
        .max_by_key(|summary| (activity_priority(summary.activity), summary.updated_at_ms))
}

/// 活动优先级（越大越该被看见）。
fn activity_priority(activity: ActivityState) -> u8 {
    match activity {
        ActivityState::WaitingUser => 3,
        ActivityState::Running => 2,
        ActivityState::Cancelling => 1,
        ActivityState::Idle => 0,
    }
}

/// 余额查询：未登录按“隐藏徽章”处理，不打断订阅。
async fn refresh_balance(
    client: &V3Client<YamuxTransport>,
    low_threshold: f64,
) -> Result<BalanceSnapshot, ClientError> {
    match client
        .call(ControlRequest::Account(AccountRequest::DsBalance))
        .await
    {
        Ok(ControlResponse::Account(AccountResponse::DsBalance(view))) => {
            Ok(balance_from_ds(&view, low_threshold))
        }
        Ok(other) => Err(ClientError::Protocol(format!(
            "Account(DsBalance) 回执形状不符: {other:?}"
        ))),
        // 未登录 / 无凭据属于正常业务态：隐藏徽章即可，不当作传输故障。
        Err(ClientError::Rpc { .. }) => Ok(BalanceSnapshot::default()),
        Err(error) => Err(error),
    }
}

/// dsaccount 余额 → 桌宠投影（纯函数：金额解析规则可单测）。
pub fn balance_from_ds(view: &DsBalanceView, low_threshold: f64) -> BalanceSnapshot {
    let currency = view
        .recharge
        .first()
        .or_else(|| view.bonus.first())
        .map(|wallet| wallet.currency.clone())
        .unwrap_or_default();
    let recharge = sum_amounts(view.recharge.iter().map(|wallet| wallet.balance.as_str()));
    let bonus = sum_amounts(view.bonus.iter().map(|wallet| wallet.balance.as_str()));
    let numeric_total = match (recharge, bonus) {
        (Some(recharge), Some(bonus)) => Some(recharge + bonus),
        _ => None,
    };
    let total_display = match numeric_total {
        Some(total) => format!("{}{:.2}", currency_symbol(&currency), total),
        None => "—".to_string(),
    };
    BalanceSnapshot {
        signed_in: true,
        currency: currency.clone(),
        recharge_total: format_amount(recharge, &currency),
        bonus_total: format_amount(bonus, &currency),
        total_display,
        numeric_total,
        has_usable_balance: view.has_usable_balance,
        low_balance: numeric_total.is_some_and(|total| total < low_threshold),
    }
}

/// 金额串求和；任一串解析失败即整体失败（绝不编造一个“差不多”的数字）。
fn sum_amounts<'a>(amounts: impl Iterator<Item = &'a str>) -> Option<f64> {
    let mut total = 0.0;
    for amount in amounts {
        total += amount.trim().parse::<f64>().ok()?;
    }
    Some(total)
}

/// 金额展示。
fn format_amount(value: Option<f64>, currency: &str) -> String {
    match value {
        Some(value) => format!("{}{:.2}", currency_symbol(currency), value),
        None => "—".to_string(),
    }
}

/// 币种符号（未知币种原样展示，绝不硬编码人民币）。
fn currency_symbol(currency: &str) -> String {
    match currency.trim().to_ascii_uppercase().as_str() {
        "" => String::new(),
        "CNY" | "RMB" | "¥" => "¥".to_string(),
        "USD" | "$" => "$".to_string(),
        other => format!("{other} "),
    }
}

/// RingingV3 强类型事件 → 跨平台信号（纯函数，无 IO 无时钟）。
pub fn translate_event(event: &SessionEvent) -> Option<PetEvent> {
    match event {
        SessionEvent::TurnStarted { input_id, .. } => Some(PetEvent::TurnStarted {
            by_user: input_id.is_some(),
        }),
        SessionEvent::TurnFinished { terminal, .. } => Some(PetEvent::TurnFinished {
            is_error: matches!(
                terminal,
                TurnTerminal::Failed { .. } | TurnTerminal::Interrupted { .. }
            ),
            summary: match terminal {
                TurnTerminal::Failed { message, .. } => Some(message.clone()),
                TurnTerminal::Cancelled { code } | TurnTerminal::Interrupted { code } => {
                    Some(code.clone())
                }
                TurnTerminal::Completed => None,
            },
        }),
        SessionEvent::InteractionRequested { interaction, .. } => {
            let detail = interaction.title.trim();
            Some(PetEvent::InteractionRequested {
                detail: if detail.is_empty() {
                    None
                } else {
                    Some(detail.to_string())
                },
            })
        }
        SessionEvent::HandoffSealed { summary, .. } => Some(PetEvent::HandoffSealed {
            summary: content_ref_text(summary),
        }),
        SessionEvent::ActivityChanged { activity, .. } => Some(PetEvent::Activity {
            waiting_user: matches!(activity, ActivityState::WaitingUser),
            running: matches!(activity, ActivityState::Running | ActivityState::Cancelling),
            label: activity_label(*activity).to_string(),
        }),
        SessionEvent::ProviderRetrying {
            attempt,
            max_attempts,
            ..
        } => Some(PetEvent::ProviderRetrying {
            attempt: *attempt,
            max_attempts: *max_attempts,
        }),
        _ => None,
    }
}

/// 活动状态 → 徽章标签。
fn activity_label(activity: ActivityState) -> &'static str {
    match activity {
        ActivityState::Idle => "待机",
        ActivityState::Running => "思考中…",
        ActivityState::WaitingUser => "待审批!",
        ActivityState::Cancelling => "取消中…",
    }
}

/// 交接摘要取文本（纯 blob 引用不展开：桌面端不该在事件流里拉大对象）。
fn content_ref_text(content: &ContentRef) -> Option<String> {
    let text = match content {
        ContentRef::Inline { text } => text.clone(),
        ContentRef::Windowed { preview, .. } => preview.clone(),
        ContentRef::Blob { .. } => return None,
    };
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(60).collect())
    }
}

/// 频道：QAQH_CHANNEL 覆盖；调试构建默认 dev，发布构建默认 stable。
pub fn channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".to_string()
        } else {
            "stable".to_string()
        }
    })
}

/// 退避休眠期间仍然消化命令（避免命令通道在断连期无限堆积）。
async fn sleep_or_drain(duration: Duration, cmd_rx: &mut mpsc::UnboundedReceiver<BackendCmd>) {
    let deadline = Instant::now() + duration;
    loop {
        if Instant::now() >= deadline {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return,
            Some(_cmd) = cmd_rx.recv() => {
                // 断连时刷新余额无意义；连接建立后由周期任务补齐。
            }
        }
    }
}

#[cfg(test)]
mod tests;
