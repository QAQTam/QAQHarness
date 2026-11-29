//! 执行路径侧同步句柄(v4.10 P5-1):`ToolLifecycle` 非阻塞上报工具生命周期与
//! exec 会话事实;owner 泵消费。状态机载荷是 vocab `ExecSessionState`。

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;

use qaqh_tool_core::{EXEC_PROGRESS_CHANNEL_CAPACITY, ExecProgressSender, ExecProgressTotals};

use crate::db::{self as db_store, Db};

use super::types::{ExecSessionSettlement, ExecSessionUpsert, OwnerMsg, ToolSettlement};

/// 一次工具执行的生命周期凭据:执行路径持有,终态时交还。
pub struct ToolRun {
    pub(crate) call_id: String,
    pub(crate) tool_name: String,
    pub(crate) exec_sender: ExecProgressSender,
    pub(crate) totals: ExecProgressTotals,
    pub(crate) started_at_ms: i64,
}

impl ToolRun {
    /// exec 处理器的直通进度 sender(E09/E10 断点的生产注入点)。
    pub fn exec_sender(&self) -> ExecProgressSender {
        self.exec_sender.clone()
    }

    /// 进度字节总量句柄:终态 metrics 里读 `progress_bytes_total`。
    pub fn progress_totals(&self) -> ExecProgressTotals {
        self.totals.clone()
    }

    pub fn started_at_ms(&self) -> i64 {
        self.started_at_ms
    }
}

/// 执行路径侧同步句柄:非阻塞上报,owner 泵消费。
#[derive(Clone)]
pub struct ToolLifecycle {
    pub(crate) session_id: String,
    /// 业务库所在数据目录:exec 权威日志路径的派生根(ADR-0035 泄洪通告要用)。
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) tx: mpsc::UnboundedSender<OwnerMsg>,
}

impl ToolLifecycle {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 该 exec 会话**权威日志**路径(ADR-0035 泄洪通告把模型指到这里;与泵写
    /// 入口共用 [`crate::exec_log`] 单源规则)。
    pub fn exec_output_log_path(&self, exec_session_id: &str) -> Option<PathBuf> {
        Some(crate::exec_log::exec_output_log_path_in(
            self.data_dir.as_deref()?,
            &self.session_id,
            exec_session_id,
        ))
    }

    /// 工具进入实际执行:登记 running 行(即 `ToolCallUpdated(Running)`),
    /// 返回终态凭据(含输出通道)。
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
                                        pump.emit(qaqh_ringing_v3::SessionEvent::ToolCallUpdated {
                                            session_id,
                                            call: view,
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
        // 每次输出立即入 owner 队列,与 Started/Settle 共用顺序。
        let queued = Arc::new(AtomicUsize::new(0));
        let sender = ExecProgressSender::with_sink(move |event| {
            // 保留每个工具的有界有损进度预算,生命周期消息不受此预算影响。
            if queued
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < EXEC_PROGRESS_CHANNEL_CAPACITY).then_some(count + 1)
                })
                .is_err()
            {
                return false;
            }
            // V3 `ToolOutputDelta` 无流别字段:采集端已按到达序定序。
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

    /// 终态上报(工具已 Started)。
    ///
    /// 已上报输出先于终态进入同一队列;后台进程持有的 sender 仍可在终态后
    /// 上报输出,不必等待后台进程退出。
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

    /// 调度前终态(没有 Started 行):终态直落,upsert 建行。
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

    /// 执行会话建立或非终态迁移(vocab 状态一比一上报)。
    pub fn exec_session_upsert(&self, upsert: ExecSessionUpsert) {
        self.send(OwnerMsg::ExecSessionUpsert(Box::new(upsert)));
    }

    /// 执行会话输出增量(采集端同锁定序后投递)。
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

    /// 执行会话终态:一次性落库 + `ExecSessionUpdated`。
    pub fn exec_session_finished(&self, settlement: ExecSessionSettlement) {
        self.send(OwnerMsg::ExecSessionSettle(Box::new(settlement)));
    }

    fn send(&self, msg: OwnerMsg) {
        // 信箱无界且泵任务随会话存活;发送失败意味着进程正在退出。
        if let Err(error) = self.tx.send(msg) {
            log::error!("[owner] lifecycle msg dropped: {error}");
        }
    }
}

/// running 视图从已提交行读取(与快照同一条投影路径),不重新推断。
async fn build_running_view(
    pump: &super::pump::OwnerPump,
    call_id: &str,
) -> Result<qaqh_ringing_v3::ToolCallView, db_store::DbError> {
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

/// exec 输出 append-only 日志路径(ADR-0017 决策 1):
/// `<data_dir>/sessions/<session_id>/exec/<exec_session_id>.log`。data_dir 由业务库
/// 路径派生(`qaqh.db` 的父目录);两类 id 都是内核生成的单段路径组件。
pub fn exec_output_log_path(db: &Db, session_id: &str, exec_session_id: &str) -> Option<PathBuf> {
    let data_dir = db.path().parent()?;
    Some(crate::exec_log::exec_output_log_path_in(data_dir, session_id, exec_session_id))
}


/// 区间读 exec 输出日志(ADR-0017 决策 2)。读取上界钳制到 `watermark`(DB 行
/// `next_offset`:pump 先写文件后写库 ⇒ 库水位 ≤ 文件长度,永不读到半块);
/// 文件若短于水位(append 曾失败),按文件实有字节如实返回,游标停在实有末尾。
/// `from_offset` 必须落在 UTF-8 字符边界(错值当场报 `InvalidData`,不静默
/// 对齐——宪规 5)。切片终点落进多字节字符内部时向前取整到字符边界。
/// 返回 `(next_offset, text)`;`text` 为空且游标未前进 ⇒ 已追平水位。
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
    // 终点最多前探 3 字节补全被 max_bytes 切进的多字节字符;探查不越过水位。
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
