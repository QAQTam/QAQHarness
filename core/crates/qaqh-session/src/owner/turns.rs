
use qaqh_protocol::{ActivityState, SessionId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_protocol::SessionEvent;

use crate::db::{self as db_store, DbError};

use super::lifecycle::SessionOwner;

impl SessionOwner {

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
                    .map(qaqh_protocol::InputId::new)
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

    pub async fn set_turn_phase(&self, turn_id: &str, phase: TurnPhase) -> Result<(), DbError> {
        let turn_id = turn_id.to_string();
        self.submit_request(move |pump| {
            Box::pin(async move { set_turn_phase_in_pump(&pump, turn_id, phase).await })
        })
        .await
    }

    pub fn queue_turn_phase(&self, turn_id: &str, phase: TurnPhase) {
        let turn_id = turn_id.to_string();
        self.send_request(move |pump| {
            Box::pin(async move { set_turn_phase_in_pump(&pump, turn_id, phase).await })
        });
    }

    pub fn emit_context_usage(&self, turn_id: &str, model: &str, usage: UsageInfo) {
        let turn_id = match TurnId::new(turn_id.to_string()) {
            Ok(id) => id,
            Err(error) => {
                log::error!("[owner] context usage turn id: {error}");
                return;
            }
        };
        let model = model.to_string();
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(SessionEvent::ContextUsageObserved {
                    session_id: pump_session_id(&pump)?,
                    turn_id,
                    model,
                    usage,
                });
                Ok(())
            })
        });
    }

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

pub(super) fn pump_session_id(pump: &super::pump::OwnerPump) -> Result<SessionId, DbError> {
    SessionId::new(pump.session_id.clone())
        .map_err(|error| DbError::Corrupt(format!("session id: {error}")))
}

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
