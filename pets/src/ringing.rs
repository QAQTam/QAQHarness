use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_client::contract_events::SessionEvent;
use qaqh_client::contract_state::TurnOutcome;
use qaqh_client::fact::{ActivityState, AssistantBlockKind};
use qaqh_client::{
    Client, ClientHandlers, ClientOptions, DsAccountBalance, DsAccountStatus, QueryRequest,
    RingingV2ClientKind, SessionListEntry, SessionRunStatus,
};
use serde_json::json;
use tokio::sync::mpsc;

use crate::state::{BackendCmd, BalanceSnapshot, PetEvent};

/// 后台 RingingV2 客户端：直连本机 `qaqh-daemon`（零 Node 中转、零密钥暴露）。
pub async fn run_ringing_loop(
    low_balance: f64,
    emit: Arc<dyn Fn(PetEvent) + Send + Sync>,
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCmd>,
) {
    qaqh_client::install_default_crypto_provider();
    let instance_id = format!("qaqh-pet-{}", uuid::Uuid::new_v4());

    loop {
        let emit_ev = Arc::clone(&emit);
        let last_phase = Arc::new(Mutex::new(String::new()));
        let last_phase_cb = Arc::clone(&last_phase);
        let handlers = ClientHandlers {
            on_v2_event: Arc::new(move |_seed, frame| {
                handle_session_event(&frame.event, &last_phase_cb, &*emit_ev);
            }),
            ..ClientHandlers::default()
        };

        let opts = ClientOptions {
            client_instance_id: instance_id.clone(),
            client_kind: Some(RingingV2ClientKind::Desktop),
            handlers,
            launch_daemon_if_missing: false,
            start_timeout: Duration::from_secs(3),
            ..ClientOptions::default()
        };

        let client = match Client::connect_async(opts).await {
            Ok(c) => c,
            Err(_) => {
                emit(PetEvent::DaemonConnected(false));
                // 离线时等待 daemon 启动，同时消费刷新命令避免积压
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    Some(_) = cmd_rx.recv() => {}
                }
                continue;
            }
        };

        emit(PetEvent::DaemonConnected(true));
        let mut watched_seed: Option<String> = None;
        let mut last_balance_fetch = tokio::time::Instant::now() - Duration::from_secs(120);
        let mut session_tick = tokio::time::interval(Duration::from_secs(4));
        let mut session_ctx_rx = client.session_ctx_rx();

        loop {
            tokio::select! {
                _ = session_tick.tick() => {
                    // 1. 定时刷新余额（每 60s）
                    if last_balance_fetch.elapsed() >= Duration::from_secs(60) {
                        last_balance_fetch = tokio::time::Instant::now();
                        let snap = fetch_balance(&client, low_balance).await;
                        emit(PetEvent::BalanceUpdated(snap));
                    }

                    // 2. 发现活跃会话并自动订阅其 RingingV2 SSE 单流
                    match client.query(QueryRequest::SessionList).await {
                        Ok(val) => {
                            if let Ok(list) = serde_json::from_value::<Vec<SessionListEntry>>(val) {
                                sync_watched_session(&client, &list, &mut watched_seed, &*emit).await;
                            }
                        }
                        Err(err) => {
                            if matches!(err, qaqh_client::ClientError::Transport(_) | qaqh_client::ClientError::Reqwest(_)) {
                                // daemon 重启或退出，跳出内层重连
                                emit(PetEvent::DaemonConnected(false));
                                emit(PetEvent::WatchedSession(None));
                                break;
                            }
                        }
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        BackendCmd::RefreshBalance => {
                            last_balance_fetch = tokio::time::Instant::now();
                            let snap = fetch_balance(&client, low_balance).await;
                            emit(PetEvent::BalanceUpdated(snap));
                        }
                    }
                }
                changed = session_ctx_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    // daemon 重启换 epoch：清空旧流，下轮重新订阅
                    if let Some(seed) = watched_seed.take() {
                        client.deactivate_stream(&seed).await;
                        emit(PetEvent::WatchedSession(None));
                    }
                }
            }
        }
        client.close();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn sync_watched_session(
    client: &Client,
    list: &[SessionListEntry],
    watched_seed: &mut Option<String>,
    emit: &(dyn Fn(PetEvent) + Send + Sync),
) {
    // 优先选 waiting_user > running > 最近更新的未归档会话
    let pick = list
        .iter()
        .filter(|s| !s.meta.archived && !s.meta.ephemeral)
        .max_by_key(|s| {
            let prio = match s.status {
                SessionRunStatus::WaitingUser => 3u8,
                SessionRunStatus::Running => 2,
                SessionRunStatus::Cancelling => 1,
                SessionRunStatus::Idle | SessionRunStatus::NotRunning => 0,
            };
            (prio, s.meta.updated_at)
        });

    let Some(entry) = pick else {
        return;
    };
    let want_seed = entry.meta.session_id.clone();
    if watched_seed.as_deref() != Some(want_seed.as_str()) {
        if let Some(old) = watched_seed.take() {
            client.deactivate_stream(&old).await;
        }
        client.activate_stream(&want_seed).await;
        *watched_seed = Some(want_seed.clone());
        emit(PetEvent::WatchedSession(Some(want_seed)));
    }

    // 用 session.list 的权威状态补一次活动投影（覆盖切入时已在跑的会话）
    match entry.status {
        SessionRunStatus::WaitingUser => emit(PetEvent::ActivityChanged {
            waiting_user: true,
            running: false,
            label: "待审批!".into(),
        }),
        SessionRunStatus::Running => emit(PetEvent::ActivityChanged {
            waiting_user: false,
            running: true,
            label: "干活中".into(),
        }),
        SessionRunStatus::Cancelling => emit(PetEvent::ActivityChanged {
            waiting_user: false,
            running: true,
            label: "取消中".into(),
        }),
        SessionRunStatus::Idle | SessionRunStatus::NotRunning => emit(PetEvent::ActivityChanged {
            waiting_user: false,
            running: false,
            label: "待机".into(),
        }),
    }
}

fn emit_phase_if_changed(
    last_phase: &Mutex<String>,
    label: &str,
    emit: &(dyn Fn(PetEvent) + Send + Sync),
) {
    let mut guard = last_phase.lock().unwrap();
    if guard.as_str() != label {
        *guard = label.to_string();
        drop(guard);
        emit(PetEvent::StreamPhase {
            label: label.to_string(),
        });
    }
}

fn handle_session_event(
    event: &SessionEvent,
    last_phase: &Mutex<String>,
    emit: &(dyn Fn(PetEvent) + Send + Sync),
) {
    match event {
        SessionEvent::TurnStarted { input_id, .. } => {
            *last_phase.lock().unwrap() = "思考中…".to_string();
            emit(PetEvent::WorkStarted {
                by_user: input_id.is_some(),
            });
            emit(PetEvent::StreamPhase {
                label: "思考中…".to_string(),
            });
        }
        SessionEvent::MessageDelta { block_kind, .. } => {
            // 按流阶段去重节流：500 token 流只发 1~2 次阶段切换，不刷屏唤醒 UI
            let label = match block_kind {
                AssistantBlockKind::Reasoning => "思考中…",
                AssistantBlockKind::Answer => "回答中…",
                AssistantBlockKind::ToolCall => "准备工具…",
            };
            emit_phase_if_changed(last_phase, label, emit);
        }
        SessionEvent::InteractionRequested { .. } => {
            *last_phase.lock().unwrap() = "待审批!".to_string();
            emit(PetEvent::ActivityChanged {
                waiting_user: true,
                running: false,
                label: "待审批!".into(),
            });
        }
        SessionEvent::ActivityChanged { activity, .. } => match activity {
            ActivityState::WaitingUser => {
                *last_phase.lock().unwrap() = "待审批!".to_string();
                emit(PetEvent::ActivityChanged {
                    waiting_user: true,
                    running: false,
                    label: "待审批!".into(),
                });
            }
            ActivityState::Running => {
                let current = last_phase.lock().unwrap().clone();
                let label = if current.is_empty() || current == "待机" || current == "待审批!" {
                    "思考中…".to_string()
                } else {
                    current
                };
                emit(PetEvent::ActivityChanged {
                    waiting_user: false,
                    running: true,
                    label,
                });
            }
            ActivityState::Cancelling => emit(PetEvent::ActivityChanged {
                waiting_user: false,
                running: true,
                label: "取消中…".into(),
            }),
            ActivityState::Idle => {
                last_phase.lock().unwrap().clear();
                emit(PetEvent::ActivityChanged {
                    waiting_user: false,
                    running: false,
                    label: "待机".into(),
                });
            }
        },
        SessionEvent::TurnEnded { outcome, .. } => {
            last_phase.lock().unwrap().clear();
            match outcome {
                TurnOutcome::Finished { error, .. } => emit(PetEvent::WorkEnded {
                    is_error: error.is_some(),
                    summary: error.as_ref().map(|e| e.message.clone()),
                }),
                TurnOutcome::Interrupted { .. } => emit(PetEvent::WorkEnded {
                    is_error: false,
                    summary: None,
                }),
            }
        }
        SessionEvent::ToolDeclared { tool_name, .. }
        | SessionEvent::ToolArgumentsDelta { tool_name, .. } => {
            *last_phase.lock().unwrap() = tool_name.clone();
            emit(PetEvent::ToolActivity {
                tool_name: tool_name.clone(),
            });
        }
        SessionEvent::ToolFinished { .. } => {
            emit_phase_if_changed(last_phase, "思考中…", emit);
        }
        SessionEvent::HandoffSealed { work_summary, .. } => {
            last_phase.lock().unwrap().clear();
            emit(PetEvent::HandoffSealed {
                work_summary: work_summary.clone(),
            });
        }
        SessionEvent::ProviderRetrying {
            attempt,
            max_attempts,
            ..
        } => {
            emit(PetEvent::ProviderRetrying {
                attempt: *attempt,
                max_attempts: *max_attempts,
            });
        }
        _ => {}
    }
}

async fn fetch_balance(client: &Client, low_balance: f64) -> BalanceSnapshot {
    let status = client
        .service_call("dsaccount.status", json!({}))
        .await
        .ok()
        .and_then(|v| serde_json::from_value::<DsAccountStatus>(v).ok());

    if let Some(st) = status
        && !st.signed_in
    {
        return BalanceSnapshot {
            connected: true,
            signed_in: false,
            ..BalanceSnapshot::default()
        };
    }

    match client.service_call("dsaccount.balance", json!({})).await {
        Ok(val) => match serde_json::from_value::<DsAccountBalance>(val) {
            Ok(bal) => build_balance_snapshot(&bal, low_balance),
            Err(err) => BalanceSnapshot {
                connected: true,
                signed_in: true,
                error: Some(format!("余额响应解析失败: {err}")),
                ..BalanceSnapshot::default()
            },
        },
        Err(err) => BalanceSnapshot {
            connected: true,
            signed_in: false,
            error: Some(err.to_string()),
            ..BalanceSnapshot::default()
        },
    }
}

fn build_balance_snapshot(bal: &DsAccountBalance, low_balance: f64) -> BalanceSnapshot {
    let currency = bal
        .recharge
        .first()
        .or_else(|| bal.bonus.first())
        .map(|w| w.currency.clone())
        .unwrap_or_else(|| "CNY".to_string());
    let sym = if currency == "USD" { "$" } else { "¥" };

    let sum_wallets = |wallets: &[qaqh_client::DsWallet]| -> f64 {
        wallets
            .iter()
            .filter_map(|w| w.balance.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .sum()
    };

    let recharge_sum = sum_wallets(&bal.recharge);
    let bonus_sum = sum_wallets(&bal.bonus);
    let total = recharge_sum + bonus_sum;

    BalanceSnapshot {
        connected: true,
        signed_in: true,
        currency,
        recharge_total: format!("{sym}{recharge_sum:.2}"),
        bonus_total: format!("{sym}{bonus_sum:.2}"),
        total_display: format!("{sym}{total:.2}"),
        numeric_total: Some(total),
        has_usable_balance: bal.has_usable_balance,
        low_balance: !bal.has_usable_balance || total < low_balance,
        error: None,
    }
}
