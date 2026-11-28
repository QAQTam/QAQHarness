//! `SessionOwner` 回合生命周期 API(v4.10 P5-1):开回合、phase 迁移、终态与
//! 硬截断;`TurnFinished` 携带强类型 `TurnTerminal`(spec 冻结形状)。

use qaqh_core_vocab::{ActivityState, SessionId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_ringing_v3::SessionEvent;

use crate::db::{self as db_store, DbError};

use super::lifecycle::SessionOwner;

impl SessionOwner {
    /// 开回合:turn 行 + `TurnStarted`/`TurnPhaseChanged`/`ActivityChanged`。
    pub async fn start_turn(&self, turn_id: &str, input_id: Option<String>) -> Result<(), DbError> {
        let turn_id = turn_id.to_string();
        let session_id = self.session_id.clone();
        let input_id_for_row = input_id.clone();
        self.submit_request(move |pump| {
            Box::pin(async move {
                let row_turn_id = turn_id.clone();
                pump.db
                    .write(move |conn| {
                        db_store::turns::start_turn(
                            conn,
                            &row_turn_id,
                            &session_id,
                            input_id_for_row.as_deref(),
                        )
                    })
                    .await?;
                let turn = TurnId::new(turn_id.clone())
                    .map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?;
                let started_at_ms = db_store::util::now_ms() as u64;
                let input = input_id
                    .map(qaqh_core_vocab::InputId::new)
                    .transpose()
                    .map_err(|error| DbError::Corrupt(format!("input id: {error}")))?;
                pump.emit(SessionEvent::TurnStarted {
                    session_id: pump_session_id(&pump)?,
                    turn_id: turn.clone(),
                    input_id: input,
                    started_at_ms,
                });
                pump.emit(SessionEvent::TurnPhaseChanged {
                    session_id: pump_session_id(&pump)?,
                    turn_id: turn.clone(),
                    phase: TurnPhase::Running,
                });
                pump.emit(SessionEvent::ActivityChanged {
                    session_id: pump_session_id(&pump)?,
                    activity: ActivityState::Running,
                    current_turn_id: Some(turn),
                });
                Ok(())
            })
        })
        .await
    }

    /// 回合非终态 phase 迁移:turns.phase 落库 + `TurnPhaseChanged`/`ActivityChanged`。
    pub async fn set_turn_phase(&self, turn_id: &str, phase: TurnPhase) -> Result<(), DbError> {
        let turn_id = turn_id.to_string();
        self.submit_request(move |pump| {
            Box::pin(async move { set_turn_phase_in_pump(&pump, turn_id, phase).await })
        })
        .await
    }

    /// 同步入队回合 phase 迁移;用于 cancel 先于唤醒工具/交互等待排入 owner 泵。
    pub fn queue_turn_phase(&self, turn_id: &str, phase: TurnPhase) {
        let turn_id = turn_id.to_string();
        self.send_request(move |pump| {
            Box::pin(async move { set_turn_phase_in_pump(&pump, turn_id, phase).await })
        });
    }

    /// 回合终态:`TurnFinished` + `ActivityChanged(Idle)`。终态由 `terminal`
    /// 变体权威表达(Completed/Failed/Cancelled → finished;Interrupted →
    /// interrupted 状态行),phase 列由落库清空。回合收尾必须等其仍持有的
    /// 工具/交互结算完成(session_loop 责任),这里只发布真实终态。
    pub async fn finish_turn(
        &self,
        turn_id: &str,
        terminal: TurnTerminal,
        usage: Option<UsageInfo>,
    ) -> Result<(), DbError> {
        let turn_id = turn_id.to_string();
        let terminal_for_row = terminal.clone();
        self.submit_request(move |pump| {
            Box::pin(async move {
                let row_turn_id = turn_id.clone();
                pump.db
                    .write(move |conn| {
                        db_store::turns::finish_turn(
                            conn,
                            &row_turn_id,
                            &terminal_for_row,
                            usage.as_ref(),
                        )
                    })
                    .await?;
                emit_turn_finished(&pump, turn_id, terminal, usage);
                Ok(())
            })
        })
        .await
    }

    /// 持久化终态写库失败时的显式内存广播口:按泵内单流序发布
    /// `TurnFinished(Failed)` 与 `ActivityChanged(Idle)`,确保前端立即解锁并
    /// 展示错误。
    pub async fn emit_turn_persist_failed(
        &self,
        turn_id: &str,
        usage: Option<UsageInfo>,
        code: &str,
        message: String,
    ) {
        let turn_id_owned = turn_id.to_string();
        let terminal = TurnTerminal::Failed {
            code: code.to_string(),
            message,
        };
        if let Err(error) = self
            .submit_request(move |pump| {
                Box::pin(async move {
                    emit_turn_finished(&pump, turn_id_owned, terminal, usage);
                    Ok(())
                })
            })
            .await
        {
            log::error!("[owner] emit_turn_persist_failed dropped for {turn_id}: {error}");
        }
    }

    /// 撤回(硬截断):进泵串行执行,删除 `turn_id` **含自身**及其后的全部历史
    /// 事实,同事务递增 `timeline_epoch`,落库成功后发布
    /// `TimelineTruncated { timeline_epoch }`(spec §4 验收 4 的权威来源)。
    ///
    /// 泵串行化是这条链的定序纪律:`truncate` 与 `start_turn`/`append_block` 同队,
    /// 「活动回合冲突」的判据在写点判定。冲突/找不到时**既不写也不发**,回执
    /// 原样带出错误给命令面(不静默降级成「什么都没删」)。
    pub async fn truncate_from_turn(&self, turn_id: &str) -> Result<Vec<TurnId>, DbError> {
        let session_id = self.session_id.clone();
        let row_turn_id = turn_id.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_request(move |pump| {
            Box::pin(async move {
                let owned = session_id.clone();
                let row = row_turn_id.clone();
                let result = pump
                    .db
                    .write(move |conn| {
                        db_store::timeline::truncate_from_turn(conn, &owned, &row)
                    })
                    .await;
                match result {
                    Ok((removed, epoch)) => {
                        let removed_turn_ids = removed
                            .iter()
                            .map(|id| {
                                TurnId::new(id.clone()).map_err(|error| {
                                    DbError::Corrupt(format!("turn id {id}: {error}"))
                                })
                            })
                            .collect::<Result<Vec<_>, DbError>>()?;
                        pump.emit(SessionEvent::TimelineTruncated {
                            session_id: pump_session_id(&pump)?,
                            from_turn_id: TurnId::new(row_turn_id.clone())
                                .map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?,
                            removed_turn_ids: removed_turn_ids.clone(),
                            timeline_epoch: epoch,
                        });
                        let _ = tx.send(Ok(removed_turn_ids));
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                    }
                }
                Ok(())
            })
        });
        rx.await.map_err(|_| DbError::ExecutorStopped)?
    }
}

/// pump 内的会话 id 构造(所有 V3 事件的必填字段)。
pub(super) fn pump_session_id(pump: &super::pump::OwnerPump) -> Result<SessionId, DbError> {
    SessionId::new(pump.session_id.clone())
        .map_err(|error| DbError::Corrupt(format!("session id: {error}")))
}

/// emit `TurnFinished` + `ActivityChanged(Idle)` 的泵内单点。
pub(super) fn emit_turn_finished(
    pump: &super::pump::OwnerPump,
    turn_id: String,
    terminal: TurnTerminal,
    usage: Option<UsageInfo>,
) {
    let turn = TurnId::new(turn_id).expect("turn id validated at row write time");
    let usage = usage.unwrap_or_default();
    pump.emit_with(|session_id| SessionEvent::TurnFinished {
        session_id,
        turn_id: turn.clone(),
        terminal: terminal.clone(),
        usage,
    });
    pump.emit_with(|session_id| SessionEvent::ActivityChanged {
        session_id,
        activity: ActivityState::Idle,
        current_turn_id: None,
    });
}

async fn set_turn_phase_in_pump(
    pump: &super::pump::OwnerPump,
    turn_id: String,
    phase: TurnPhase,
) -> Result<(), DbError> {
    let phase_text = match phase {
        TurnPhase::Running => "running",
        TurnPhase::WaitingUser => "waiting_user",
        TurnPhase::Cancelling => "cancelling",
    };
    let row_turn_id = turn_id.clone();
    let changed = pump
        .db
        .write(move |conn| db_store::turns::set_turn_phase(conn, &row_turn_id, phase_text))
        .await?;
    if !changed {
        return Ok(());
    }
    let turn =
        TurnId::new(turn_id).map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?;
    pump.emit_with(|session_id| SessionEvent::TurnPhaseChanged {
        session_id,
        turn_id: turn.clone(),
        phase,
    });
    let activity = match phase {
        TurnPhase::Running => ActivityState::Running,
        TurnPhase::WaitingUser => ActivityState::WaitingUser,
        TurnPhase::Cancelling => ActivityState::Cancelling,
    };
    pump.emit_with(|session_id| SessionEvent::ActivityChanged {
        session_id,
        activity,
        current_turn_id: Some(turn),
    });
    Ok(())
}
