
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;

use qaqh_tool_core::{EXEC_PROGRESS_CHANNEL_CAPACITY, ExecProgressSender, ExecProgressTotals};

use crate::db::{self as db_store, Db};

use super::types::{ExecSessionSettlement, ExecSessionUpsert, OwnerMsg, ToolSettlement};

pub struct ToolRun {
    pub(crate) call_id: String,
    pub(crate) tool_name: String,
    pub(crate) exec_sender: ExecProgressSender,
    pub(crate) totals: ExecProgressTotals,
    pub(crate) started_at_ms: i64,
}

impl ToolRun {

    pub fn exec_sender(&self) -> ExecProgressSender {
        self.exec_sender.clone()
    }

    pub fn progress_totals(&self) -> ExecProgressTotals {
        self.totals.clone()
    }

    pub fn started_at_ms(&self) -> i64 {
        self.started_at_ms
    }
}

#[derive(Clone)]
pub struct ToolLifecycle {
    pub(crate) session_id: String,

    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) tx: mpsc::UnboundedSender<OwnerMsg>,
}

impl ToolLifecycle {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn exec_output_log_path(&self, exec_session_id: &str) -> Option<PathBuf> {
        Some(crate::exec_log::exec_output_log_path_in(
            self.data_dir.as_deref()?,
            &self.session_id,
            exec_session_id,
        ))
    }

    pub fn started(&self, call_id: &str, tool_name: &str, args_json: Option<String>) -> ToolRun {
        let msg_call_id = call_id.to_string();
        let run_call_id = call_id.to_string();
        let output_call_id = call_id.to_string();
        let msg_tool_name = tool_name.to_string();
        let tx = self.tx.clone();
        if tx
            .send(OwnerMsg::Request(Box::new(move |pump| {
                Box::pin(async move {
                    let turn_id = pump.active_turn_id().await;
                    let Some(turn_id) = turn_id else {
                        log::error!(
                            "[owner] tool {msg_call_id} start rejected: no active turn (schema 20)"
                        );
                        return Ok(());
                    };
                    let upsert = db_store::tool_calls::ToolCallUpsert {
                        call_id: msg_call_id.clone(),
                        session_id: pump.session_id.clone(),
                        turn_id,
                        tool_name: msg_tool_name,
                        args_json,
                        status: "running",
                    };
                    pump.db
                        .write(move |conn| db_store::tool_calls::upsert_tool_call(conn, &upsert))
                        .await?;
                    let turn_id = pump.active_turn_id().await;
                    if let Some(_turn_id) = turn_id {
                        match build_running_view(&pump, &msg_call_id).await {
                            Ok(view) => {
                                match super::turns::pump_session_id(&pump) {
                                    Ok(session_id) => {
                                        pump.emit(qaqh_protocol::SessionEvent::ToolCallUpdated {
                                            session_id,
                                            call: Box::new(view),
                                        });
                                    }
                                    Err(error) => log::error!("[owner] session id: {error}"),
                                }
                            }
                            Err(error) => {
                                log::error!("[owner] tool running view: {error}");
                            }
                        }
                    }
                    Ok(())
                })
            })))
            .is_err()
        {
            log::error!("[owner] tool start dropped: pump stopped");
        }

        let queued = Arc::new(AtomicUsize::new(0));
        let sender = ExecProgressSender::with_sink(move |event| {

            if queued
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < EXEC_PROGRESS_CHANNEL_CAPACITY).then_some(count + 1)
                })
                .is_err()
            {
                return false;
            }

            let _ = event.stream;
            let accepted = tx
                .send(OwnerMsg::Output {
                    call_id: output_call_id.clone(),
                    text: event.chunk,
                    queued: Arc::clone(&queued),
                })
                .is_ok();
            if !accepted {
                queued.fetch_sub(1, Ordering::Relaxed);
            }
            accepted
        });
        let totals = sender.totals();
        ToolRun {
            call_id: run_call_id,
            tool_name: tool_name.to_string(),
            exec_sender: sender,
            totals,
            started_at_ms: db_store::util::now_ms(),
        }
    }

    pub fn finished(&self, run: ToolRun, settlement: ToolSettlement) {
        drop(run.exec_sender);
        self.send(OwnerMsg::Settle(Box::new(ToolSettlement {
            call_id: run.call_id,
            tool_name: run.tool_name,
            args_json: settlement.args_json,
            status: settlement.status,
            output_text: settlement.output_text,
            output_truncated: settlement.output_truncated,
            diff_text: settlement.diff_text,
            metrics: settlement.metrics,
            code_delta: settlement.code_delta,
            effects: settlement.effects,
            view: settlement.view,
            failure: settlement.failure,
            exec_session_id: settlement.exec_session_id,
            interaction_id: settlement.interaction_id,
        })));
    }

    pub fn settled(
        &self,
        call_id: &str,
        tool_name: &str,
        args_json: Option<String>,
        settlement: ToolSettlement,
    ) {
        self.send(OwnerMsg::Settle(Box::new(ToolSettlement {
            call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            args_json,
            status: settlement.status,
            output_text: settlement.output_text,
            output_truncated: settlement.output_truncated,
            diff_text: settlement.diff_text,
            metrics: settlement.metrics,
            code_delta: settlement.code_delta,
            effects: settlement.effects,
            view: settlement.view,
            failure: settlement.failure,
            exec_session_id: settlement.exec_session_id,
            interaction_id: settlement.interaction_id,
        })));
    }

    pub fn exec_session_upsert(&self, upsert: ExecSessionUpsert) {
        self.send(OwnerMsg::ExecSessionUpsert(Box::new(upsert)));
    }

    pub fn exec_session_output(
        &self,
        exec_session_id: &str,
        start_offset: u64,
        end_offset: u64,
        text: String,
        next_offset: u64,
        output_preview: Arc<str>,
        preview_start_offset: u64,
        capture_omitted_bytes: u64,
        stream_dropped_bytes: u64,
    ) {
        self.send(OwnerMsg::ExecSessionOutput {
            exec_session_id: exec_session_id.to_string(),
            start_offset,
            end_offset,
            text,
            next_offset,
            output_preview,
            preview_start_offset,
            capture_omitted_bytes,
            stream_dropped_bytes,
        });
    }

    pub fn exec_session_finished(&self, settlement: ExecSessionSettlement) {
        self.send(OwnerMsg::ExecSessionSettle(Box::new(settlement)));
    }

    /// 权威提交 `A2uiSurfaceOp`：先落 SQLite `surfaces` 表，成功后才广播 `SessionEvent::SurfaceUpdated` 并返回真实 `revision`。
    /// 若数据库拒绝（如重复 `surfaceId` 或更新未知 surface），返回 `Err` 驱动工具层 Fail-Closed 打回模型重试。
    pub async fn commit_a2ui_surface_op(
        &self,
        op: qaqh_protocol::a2ui::A2uiSurfaceOp,
    ) -> Result<u64, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.send(OwnerMsg::Request(Box::new(move |pump| {
            Box::pin(async move {
                let session_id = pump.session_id.clone();
                let db = std::sync::Arc::clone(&pump.db);
                let op_for_write = op.clone();
                let result = db
                    .write(move |conn| {
                        let now = db_store::util::now_ms();
                        db_store::surfaces::apply_op(conn, &session_id, &op_for_write, now)
                            .map(|doc| doc.map(|d| d.revision).unwrap_or(0))
                    })
                    .await;
                match result {
                    Ok(revision) => {
                        pump.emit_with(|session_id| {
                            qaqh_protocol::SessionEvent::SurfaceUpdated {
                                session_id,
                                op: Box::new(op),
                            }
                        });
                        let _ = reply_tx.send(Ok(revision));
                    }
                    Err(error) => {
                        log::error!("[owner] surface op rejected: {error}");
                        let _ = reply_tx.send(Err(error.to_string()));
                    }
                }
                Ok(())
            })
        })));
        reply_rx
            .await
            .map_err(|_| "owner pump dropped a2ui commit request".to_string())?
    }

    /// 仅在 `surface_id` 未落库（纯流式临时态）时向订阅端发送 `DeleteSurface` 回收骨架。
    pub fn rollback_ephemeral_surface(&self, surface_id: String) {
        self.send(OwnerMsg::Request(Box::new(move |pump| {
            Box::pin(async move {
                let sid = pump.session_id.clone();
                let target = surface_id.clone();
                let exists = pump
                    .db
                    .read(move |conn| {
                        db_store::surfaces::load_all(conn, &sid)
                            .map(|docs| docs.iter().any(|d| d.surface_id == target))
                    })
                    .await
                    .unwrap_or(true);
                if !exists {
                    pump.emit_with(|session_id| {
                        qaqh_protocol::SessionEvent::SurfaceUpdated {
                            session_id,
                            op: Box::new(qaqh_protocol::a2ui::A2uiSurfaceOp::DeleteSurface {
                                surface_id,
                            }),
                        }
                    });
                }
                Ok(())
            })
        })));
    }

    fn send(&self, msg: OwnerMsg) {

        if let Err(error) = self.tx.send(msg) {
            log::error!("[owner] lifecycle msg dropped: {error}");
        }
    }
}

async fn build_running_view(
    pump: &super::pump::OwnerPump,
    call_id: &str,
) -> Result<qaqh_protocol::ToolCallView, db_store::DbError> {
    let db = Arc::clone(&pump.db);
    let call_id = call_id.to_string();
    let call_id_for_err = call_id.clone();
    db.read(move |conn| {
        db_store::tool_calls::tool_call_by_id(conn, &call_id)?
            .map(|row| crate::db::projection::tool_call_view(conn, &row))
            .transpose()
    })
    .await?
    .ok_or_else(|| {
        db_store::DbError::Corrupt(format!("tool call {call_id_for_err} missing after start"))
    })
}

pub fn exec_output_log_path(db: &Db, session_id: &str, exec_session_id: &str) -> Option<PathBuf> {
    let data_dir = db.path().parent()?;
    Some(crate::exec_log::exec_output_log_path_in(data_dir, session_id, exec_session_id))
}

pub fn read_exec_output_log_range(
    db: &Db,
    session_id: &str,
    exec_session_id: &str,
    watermark: u64,
    from_offset: u64,
    max_bytes: u64,
) -> std::io::Result<(u64, String)> {
    let end_cap = from_offset.saturating_add(max_bytes).min(watermark);
    if end_cap <= from_offset {
        return Ok((from_offset, String::new()));
    }
    let Some(path) = exec_output_log_path(db, session_id, exec_session_id) else {
        return Ok((from_offset, String::new()));
    };
    let file_len = match std::fs::metadata(&path) {
        Ok(meta) => meta.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((from_offset, String::new()));
        }
        Err(error) => return Err(error),
    };

    let read_end = end_cap.saturating_add(3).min(watermark).min(file_len);
    if from_offset >= read_end {
        return Ok((from_offset, String::new()));
    }
    let mut file = std::fs::File::open(&path)?;
    file.seek(SeekFrom::Start(from_offset))?;
    let mut bytes = vec![0u8; (read_end - from_offset) as usize];
    file.read_exact(&mut bytes)?;
    let text = String::from_utf8(bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("exec output log {exec_session_id} is not valid UTF-8 at byte {from_offset}"),
        )
    })?;
    let want = (end_cap - from_offset) as usize;
    let take = if text.len() <= want {
        text.len()
    } else {
        let mut end = want;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        end
    };
    Ok((from_offset + take as u64, text[..take].to_owned()))
}
