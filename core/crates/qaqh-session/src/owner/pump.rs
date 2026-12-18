
use std::sync::atomic::Ordering;
use std::sync::Arc;

use qaqh_protocol::SessionId;
use qaqh_protocol::{ExecSessionId, ToolCallId};
use qaqh_protocol::{SessionEvent, SessionEventFrame};
use tokio::sync::mpsc;

use crate::db as db_store;
use crate::db::Db;
use crate::exec_progress::{ExecProgressGate, ExecProgressSnapshot, ProgressOutcome};
use crate::replay_ring::ReplayRing;

use super::events::emit;
use super::types::{
    EXEC_OUTPUT_COALESCE_MAX_BYTES, EXEC_OUTPUT_COALESCE_WINDOW, TOOL_OUTPUT_INLINE_MAX_BYTES,
    ExecSessionSettlement, ExecSessionUpsert, OwnerMsg, ToolSettlement,
};

pub(crate) struct OwnerPump {
    pub(crate) session_id: String,
    pub(crate) db: Arc<Db>,
    pub(crate) events: tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
    pub(crate) replay: Arc<ReplayRing>,

    pub(crate) event_sink: super::SessionEventSinkSlot,

    pub(crate) exec_progress: ExecProgressGate,
}

impl OwnerPump {
    pub(crate) fn emit(&self, event: SessionEvent) {
        super::notify_event_sink(&self.event_sink, &event);
        emit(&self.events, &self.replay, event);
    }

    pub(crate) fn emit_with(&self, make: impl FnOnce(SessionId) -> SessionEvent) {
        let session_id = match SessionId::new(self.session_id.clone()) {
            Ok(id) => id,
            Err(error) => {
                log::error!("[owner] session id {}: {error}", self.session_id);
                return;
            }
        };
        self.emit(make(session_id));
    }

    async fn flush_exec_output(&self, batch: ExecOutputBatch) {
        let ExecOutputBatch {
            exec_session_id,
            entries,
            ..
        } = batch;
        if let Some(path) = super::tool_lifecycle::exec_output_log_path(
            &self.db,
            &self.session_id,
            &exec_session_id,
        ) {
            let combined = entries
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<String>();
            let log_id = exec_session_id.clone();
            let appended = tokio::task::spawn_blocking(move || {
                crate::exec_log::append_exec_log(&path, &combined)
            })
            .await
            .map_err(|error| std::io::Error::other(format!("exec log task join: {error}")))
            .and_then(|result| result);
            if let Err(error) = appended {
                log::error!("[owner] exec log append {log_id}: {error}");
            }
        }
        let last = entries
            .last()
            .expect("批由首条 entry 建立，批内不可能为空");

        let outcome = self
            .exec_progress
            .observe(
                &self.db,
                &exec_session_id,
                ExecProgressSnapshot::new(
                    last.next_offset,
                    Arc::clone(&last.output_preview),
                    last.preview_start_offset,
                    last.capture_omitted_bytes,
                    last.stream_dropped_bytes,
                ),
            )
            .await;
        if matches!(outcome, ProgressOutcome::Skipped | ProgressOutcome::Failed) {
            return;
        }

        let mut runs: Vec<(u64, u64, String)> = Vec::new();
        for entry in entries {
            match runs.last_mut() {
                Some(run) if run.1 == entry.start_offset => {
                    run.1 = entry.end_offset;
                    run.2.push_str(&entry.text);
                }
                _ => runs.push((entry.start_offset, entry.end_offset, entry.text)),
            }
        }
        for (start_offset, end_offset, text) in runs {
            self.emit_with(|session_id| SessionEvent::ExecOutputDelta {
                session_id,
                exec_session_id: ExecSessionId::new(exec_session_id.clone())
                    .expect("exec session id is kernel-generated"),
                start_offset,
                end_offset,
                text,
                spilled: false,
            });
        }
    }

    pub(crate) async fn active_turn_id(&self) -> Option<String> {
        let session_id = self.session_id.clone();
        match self
            .db
            .read(move |conn| db_store::turns::active_turn_id(conn, &session_id))
            .await
        {
            Ok(turn_id) => turn_id,
            Err(error) => {
                log::error!("[owner] active turn lookup failed: {error}");
                None
            }
        }
    }

    pub(crate) async fn process(self: &Arc<Self>, msg: OwnerMsg) {
        match msg {
            OwnerMsg::Request(request) => {
                if let Err(error) = request(Arc::clone(self)).await {
                    log::error!("[owner] request failed: {error}");
                }
            }
            OwnerMsg::Output {
                call_id,
                text,
                queued,
            } => {
                queued.fetch_sub(1, Ordering::Relaxed);

                let call_id = match ToolCallId::new(call_id) {
                    Ok(id) => id,
                    Err(error) => {
                        log::error!("[owner] tool output call id: {error}");
                        return;
                    }
                };
                self.emit_with(|session_id| SessionEvent::ToolOutputDelta {
                    session_id,
                    tool_call_id: call_id,
                    text,
                });
            }
            OwnerMsg::Settle(settlement) => self.process_settle(*settlement).await,
            OwnerMsg::ExecSessionUpsert(upsert) => self.process_exec_upsert(*upsert).await,
            OwnerMsg::ExecSessionOutput { .. } => {
                unreachable!("ExecSessionOutput 已由 run_pump_loop 合帧消费（ADR-0030 决策 1）")
            }
            OwnerMsg::ExecSessionSettle(settlement) => {
                self.process_exec_settle(*settlement).await
            }
        }
    }

    async fn process_settle(&self, settlement: ToolSettlement) {
        let turn_id = self.active_turn_id().await;
        let who = format!("tool {}", settlement.call_id);
        let Some(turn_id) = turn_id else {

            log::error!(
                "[owner] {who} settle rejected: no active turn (schema 20 requires turn ownership)"
            );
            return;
        };

        let externalized: Option<(String, String)> = settlement
            .output_text
            .as_ref()
            .filter(|text| text.len() > TOOL_OUTPUT_INLINE_MAX_BYTES)
            .map(|text| {
                use sha2::Digest as _;
                (
                    hex::encode(sha2::Sha256::digest(text.as_bytes())),
                    text.clone(),
                )
            });
        let (output_text, output_content_id) = match &externalized {
            Some((content_id, _)) => (None, Some(content_id.clone())),
            None => (settlement.output_text.clone(), None),
        };

        let finish = db_store::tool_calls::ToolCallFinish {
            call_id: settlement.call_id.clone(),
            session_id: self.session_id.clone(),
            turn_id,
            tool_name: settlement.tool_name.clone(),
            args_json: settlement.args_json.clone(),
            status: settlement.status,
            exec_session_id: settlement.exec_session_id.clone(),
            interaction_id: settlement.interaction_id.clone(),
            output_text,
            output_content_id: output_content_id.clone(),
            output_truncated: settlement.output_truncated,
            diff_text: settlement.diff_text.clone(),
            code_delta: settlement.code_delta.clone(),
            metrics: settlement.metrics.clone(),
            effects: settlement.effects.clone(),
            view: settlement.view.clone(),
            failure: settlement.failure.clone(),
        };
        let content_write = externalized.clone();
        let content_session_id = self.session_id.clone();
        if let Err(error) = self.db.write(move |conn| {
            if let Some((content_id, text)) = &content_write {
                db_store::put_session_content(
                    conn,
                    &content_session_id,
                    content_id,
                    "text/plain; charset=utf-8",
                    text.as_bytes(),
                    false,
                )?;
            }
            db_store::tool_calls::finish_tool_call(conn, &finish)
        })
        .await
        {
            log::error!(
                "[owner] tool {} finish not recorded: {error}",
                settlement.call_id
            );
            return;
        }

        let view_call_id = settlement.call_id.clone();
        match self
            .db
            .read(move |conn| {
                crate::db::tool_calls::tool_call_by_id(conn, &view_call_id)?
                    .map(|row| crate::db::projection::tool_call_view(conn, &row))
                    .transpose()
            })
            .await
        {
            Ok(Some(view)) => {
                self.emit_with(|session_id| SessionEvent::ToolCallUpdated {
                    session_id,
                    call: Box::new(view),
                });
            }
            Ok(None) => {
                log::error!("[owner] tool {} missing after settle", settlement.call_id);
            }
            Err(error) => {
                log::error!("[owner] tool {} settle view: {error}", settlement.call_id);
            }
        }
    }

    async fn process_exec_upsert(&self, upsert: ExecSessionUpsert) {
        let row = exec_session_row(&self.session_id, &upsert);
        if let Err(error) = self
            .db
            .write(move |conn| db_store::exec_sessions::upsert_exec_session(conn, &row))
            .await
        {
            log::error!(
                "[owner] exec session {} upsert not recorded: {error}",
                upsert.exec_session_id
            );
            return;
        }
        self.emit_exec_updated(&upsert.exec_session_id).await;
    }

    async fn process_exec_settle(&self, settlement: ExecSessionSettlement) {
        let exec_session_id = settlement.exec_session_id.clone();

        self.exec_progress.drain_one(&self.db, &exec_session_id).await;
        let logged_bytes = super::tool_lifecycle::exec_output_log_path(
            &self.db,
            &self.session_id,
            &exec_session_id,
        )
        .and_then(|path| std::fs::metadata(&path).ok())
        .map(|meta| meta.len())
        .filter(|len| *len > 0);

        let (output_text, output_truncated, output_complete) = match logged_bytes {
            Some(logged) => {
                let water_id = exec_session_id.clone();
                let water_line = self
                    .db
                    .read(move |conn| {
                        db_store::exec_sessions::exec_session_watermark(conn, &water_id)
                    })
                    .await
                    .unwrap_or(0);
                let gap = logged < water_line;
                (
                    None,
                    settlement.output_truncated || gap,
                    settlement.output_complete && !gap,
                )
            }
            None => (
                settlement.output_text.clone(),
                settlement.output_truncated,
                settlement.output_complete,
            ),
        };
        let (state_json, state_kind, _) =
            crate::db::exec_sessions::ExecSessionRow::state_columns(&settlement.state);
        let changed = self
            .db
            .write(move |conn| {
                db_store::exec_sessions::finish_exec_session(
                    conn,
                    &exec_session_id,
                    &state_json,
                    state_kind,
                    settlement.finished_at_ms,
                    output_complete,
                    settlement.output_content_id.as_deref(),
                    output_text.as_deref(),
                    output_truncated,
                    &settlement.output_preview,
                    settlement.preview_start_offset,
                )
            })
            .await
            .map_err(|error| error.to_string())
            .unwrap_or_else(|error| {
                log::error!(
                    "[owner] exec session {} finish failed: {error}",
                    settlement.exec_session_id
                );
                false
            });
        if !changed {

            return;
        }
        self.emit_exec_updated(&settlement.exec_session_id).await;
    }

    async fn emit_exec_updated(&self, exec_session_id: &str) {
        let view_id = exec_session_id.to_string();
        match self
            .db
            .read(move |conn| {
                match db_store::exec_sessions::exec_session_by_id(conn, &view_id)? {
                    Some(row) => {
                        let view = crate::db::projection::exec_session_view(conn, &row)?;
                        Ok::<_, crate::db::DbError>(Some(view))
                    }
                    None => Ok(None),
                }
            })
            .await
        {
            Ok(Some(exec)) => {
                self.emit_with(|session_id| SessionEvent::ExecSessionUpdated {
                    session_id,
                    exec: Box::new(exec),
                });
            }
            Ok(None) => {
                log::error!("[owner] exec session {exec_session_id} missing after upsert");
            }
            Err(error) => {
                log::error!("[owner] exec session final view: {error}");
            }
        }
    }
}

fn exec_session_row(fallback_session_id: &str, upsert: &ExecSessionUpsert) -> crate::db::exec_sessions::ExecSessionRow {
    let (state_json, state_kind, _) =
        crate::db::exec_sessions::ExecSessionRow::state_columns(&upsert.state);
    crate::db::exec_sessions::ExecSessionRow {
        exec_session_id: upsert.exec_session_id.clone(),
        session_id: if upsert.owner_session_id.is_empty() {
            fallback_session_id.to_string()
        } else {
            upsert.owner_session_id.clone()
        },
        origin_turn_id: upsert.origin_turn_id.clone(),
        origin_call_id: upsert.origin_call_id.clone(),
        tty: upsert.tty,
        command: upsert.command.clone(),
        cwd: upsert.cwd.clone(),
        state_json,
        state_kind: state_kind.to_string(),
        started_at_ms: upsert.started_at_ms,
        finished_at_ms: upsert.finished_at_ms,
        next_offset: upsert.next_offset,
        output_complete: upsert.output_complete,
        capture_omitted_bytes: upsert.capture_omitted_bytes,
        stream_dropped_bytes: upsert.stream_dropped_bytes,
        output_content_id: None,
        output_preview: upsert.output_preview.clone(),
        preview_start_offset: upsert.preview_start_offset,
    }
}

struct ExecOutputEntry {
    start_offset: u64,
    end_offset: u64,
    text: String,
    next_offset: u64,
    output_preview: Arc<str>,
    preview_start_offset: u64,
    capture_omitted_bytes: u64,
    stream_dropped_bytes: u64,
}

struct ExecOutputBatch {
    exec_session_id: String,
    entries: Vec<ExecOutputEntry>,
    bytes: usize,
    deadline: tokio::time::Instant,
}

pub(crate) async fn run_pump_loop(pump: Arc<OwnerPump>, mut rx: mpsc::UnboundedReceiver<OwnerMsg>) {
    let mut batch: Option<ExecOutputBatch> = None;
    loop {
        let msg = match batch.as_ref() {
            None => match rx.recv().await {
                Some(msg) => msg,
                None => return,
            },
            Some(opened) => {
                let now = tokio::time::Instant::now();
                if now >= opened.deadline {
                    let finished = batch.take().expect("match 刚确认批存在");
                    pump.flush_exec_output(finished).await;
                    continue;
                }

                let deadline = opened.deadline;
                tokio::select! {
                    biased;
                    msg = rx.recv() => match msg {
                        Some(msg) => msg,
                        None => {
                            let finished = batch.take().expect("match 刚确认批存在");
                            pump.flush_exec_output(finished).await;
                            return;
                        }
                    },
                    _ = tokio::time::sleep_until(deadline) => {
                        let finished = batch.take().expect("match 刚确认批存在");
                        pump.flush_exec_output(finished).await;
                        continue;
                    }
                }
            }
        };
        let (exec_session_id, entry) = match msg {
            OwnerMsg::ExecSessionOutput {
                exec_session_id,
                start_offset,
                end_offset,
                text,
                next_offset,
                output_preview,
                preview_start_offset,
                capture_omitted_bytes,
                stream_dropped_bytes,
            } => (
                exec_session_id,
                ExecOutputEntry {
                    start_offset,
                    end_offset,
                    text,
                    next_offset,
                    output_preview,
                    preview_start_offset,
                    capture_omitted_bytes,
                    stream_dropped_bytes,
                },
            ),
            other => {
                if let Some(finished) = batch.take() {
                    pump.flush_exec_output(finished).await;
                }
                pump.process(other).await;
                continue;
            }
        };
        let bytes = entry.text.len();
        let same = batch
            .as_ref()
            .is_some_and(|opened| opened.exec_session_id == exec_session_id);
        if same {
            let opened = batch.as_mut().expect("same 刚匹配到本批");
            opened.bytes += bytes;
            opened.entries.push(entry);
            if opened.bytes >= EXEC_OUTPUT_COALESCE_MAX_BYTES {
                let finished = batch.take().expect("same 刚匹配到本批");
                pump.flush_exec_output(finished).await;
            }
        } else {
            if let Some(finished) = batch.take() {
                pump.flush_exec_output(finished).await;
            }
            batch = Some(ExecOutputBatch {
                exec_session_id,
                entries: vec![entry],
                bytes,
                deadline: tokio::time::Instant::now() + EXEC_OUTPUT_COALESCE_WINDOW,
            });
        }
    }
}
