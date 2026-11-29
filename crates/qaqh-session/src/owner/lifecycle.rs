//! `SessionOwner` 结构与读面 API(v4.10 P5-1):订阅、快照、翻页、元数据与
//! 泵信箱;事件面全部是 `qaqh_ringing_v3::SessionEvent`。
//!
//! 回合/timeline/交互的写入口按领域拆分:`super::turns` 与 `super::blocks`
//! 以 `impl SessionOwner` 扩展本结构体(同 crate 内多 impl 块)。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use qaqh_ringing_v3::{SessionEvent, SessionEventFrame, TranscriptPage};
use tokio::sync::mpsc;

use crate::db::{self as db_store, Db, DbError};
use crate::replay_ring::{AttachResult, ReplayRing, ReplaySlice};

use super::events::{attach_after, replay_after};
use super::pump::OwnerPump;
use super::tool_lifecycle::ToolLifecycle;
use super::types::{MetadataPatchError, OwnerMsg, OwnerRequestFuture};

/// 会话 owner:回合、timeline、工具生命周期、执行会话与交互的业务顺序决定者。
pub struct SessionOwner {
    pub(crate) session_id: String,
    pub(crate) db: Arc<Db>,
    pub(crate) events: tokio::sync::broadcast::Sender<SessionEventFrame>,
    pub(crate) next_seq: Arc<AtomicU64>,
    pub(crate) lifecycle_tx: mpsc::UnboundedSender<OwnerMsg>,
    pub(crate) replay: Arc<ReplayRing>,
    /// 泵任务的句柄:`Drop` 时 abort,会话回收即时生效。
    pub(crate) pump_task: tokio::task::JoinHandle<()>,
}

/// owner 掉光引用即回收泵任务。`abort` 之后 future 被丢弃,已在飞行的 DB 写
/// 由 `qaqh-db-writer` 线程跑完(事务边界不变),只是不再 emit。
impl Drop for SessionOwner {
    fn drop(&mut self) {
        self.pump_task.abort();
    }
}

impl SessionOwner {
    /// 创建 owner 并在**宿主 runtime** 上启动业务顺序泵任务(不派生 OS 线程)。
    pub fn new(session_id: impl Into<String>, db: Arc<Db>) -> SessionOwner {
        let session_id = session_id.into();
        let (events, _) = tokio::sync::broadcast::channel(super::EVENT_CHANNEL_CAPACITY);
        // unbounded:投递侧(`publish`/`queue_block`/各 delta/`ToolLifecycle::*`)
        // 必须是同步非阻塞的;定序与积压上限由泵自己承担。
        let (lifecycle_tx, lifecycle_rx) = mpsc::unbounded_channel();
        let next_seq = Arc::new(AtomicU64::new(0));
        let replay = Arc::new(ReplayRing::default());
        let pump = Arc::new(OwnerPump {
            session_id: session_id.clone(),
            db: Arc::clone(&db),
            events: events.clone(),
            next_seq: Arc::clone(&next_seq),
            replay: Arc::clone(&replay),
            exec_progress: crate::exec_progress::ExecProgressGate::default(),
        });
        // D6-3：泵任务直接落宿主 runtime（`SessionOwner::new` 只在异步装配面
        // 被调用；CLI 入口须在 `main` 里显式建 `Runtime`，库内不再自建兜底
        // runtime —— 全进程一套被驱动的 runtime 是唯一不变量）。
        let pump_task = tokio::runtime::Handle::current()
            .spawn(super::run_pump_loop(Arc::clone(&pump), lifecycle_rx));
        SessionOwner {
            session_id,
            db,
            events,
            next_seq,
            lifecycle_tx,
            replay,
            pump_task,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 读 `sessions` 的标题现态 `(title, title_source)`:空串/缺行归一为 `None`。
    /// 读取失败同样返回 `(None, None)`:调用方只用它决定控制面工具是否声明,
    /// 最坏后果是多声明一个工具,不是业务错误。
    pub fn title_state(&self) -> (Option<String>, Option<String>) {
        let session_id = self.session_id.clone();
        self.db
            .read_blocking(move |conn| {
                conn.query_row(
                    "SELECT title, title_source FROM sessions WHERE session_id = ?1",
                    [session_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
            })
            .ok()
            .map(|(title, source)| (title.filter(|title| !title.is_empty()), source))
            .unwrap_or((None, None))
    }

    /// 执行路径侧句柄:工具生命周期上报从这里进入 owner。
    pub fn lifecycle(&self) -> ToolLifecycle {
        ToolLifecycle {
            session_id: self.session_id.clone(),
            data_dir: self.db.path().parent().map(std::path::Path::to_path_buf),
            tx: self.lifecycle_tx.clone(),
        }
    }

    /// 订阅单流 V3 事件(spec §1.3 冻结名 `subscribe_v3`;落后经快照重同步)。
    pub fn subscribe_v3(&self) -> tokio::sync::broadcast::Receiver<SessionEventFrame> {
        self.events.subscribe()
    }

    /// 读面原子 attach(spec §1.3 冻结签名):**先 grab receiver,再切回放尾**。
    /// `gap=true` 时游标已跌出尾覆盖范围,调用方走快照 resync;否则
    /// `replay.frames` 补发后由 receiver 无缝续 live。
    pub fn attach_after(&self, after_seq: Option<u64>) -> AttachResult {
        attach_after(&self.events, &self.replay, after_seq)
    }

    /// Lagged 后的追赶补发:同 `attach_after` 的环切片,但不新建 receiver。
    pub fn replay_after(&self, after_seq: Option<u64>) -> ReplaySlice {
        replay_after(&self.replay, after_seq)
    }

    /// 当前事件水位:即下一个将分配的 seq(exclusive)。
    pub fn current_seq(&self) -> u64 {
        self.next_seq.load(Ordering::Relaxed)
    }

    /// V3 快照:业务表直查 + 内存水位。
    ///
    /// 定序纪律:**先取水位,再读库**。业务写路径一律"先落库、后 emit"且二者
    /// 在泵任务内原子完成,不丢不重;残余重叠由客户端按 block_id/id 合并吸收。
    pub async fn snapshot(&self) -> Result<qaqh_ringing_v3::SessionSnapshot, DbError> {
        self.snapshot_inner(u32::MAX).await
    }

    /// V3 快照(尾窗变体):仅 bootstrap HTTP 读口使用。尾窗只裁剪 timeline
    /// 载荷(回合边界回退),不改 `seq` 覆盖的事件序号空间。
    pub async fn snapshot_tailed(
        &self,
        tail_blocks: u32,
    ) -> Result<qaqh_ringing_v3::SessionSnapshot, DbError> {
        self.snapshot_inner(tail_blocks).await
    }

    async fn snapshot_inner(
        &self,
        tail_blocks: u32,
    ) -> Result<qaqh_ringing_v3::SessionSnapshot, DbError> {
        let watermark = self.current_seq();
        let session_id = self.session_id.clone();
        let mut snapshot = self
            .db
            .read(move |conn| db_store::view::load_session_snapshot(conn, &session_id, tail_blocks))
            .await?;
        snapshot.seq = watermark;
        Ok(snapshot)
    }

    /// 向上翻页(`TranscriptPage`;`timeline_epoch` 失配 → `StaleCursor`)。
    pub async fn transcript_page(
        &self,
        before_ord: u64,
        limit: u32,
        timeline_epoch: u64,
    ) -> Result<TranscriptPage, DbError> {
        let session_id = self.session_id.clone();
        self.db
            .read(move |conn| {
                db_store::view::transcript_page(conn, &session_id, before_ord, limit, timeline_epoch)
            })
            .await
    }

    /// 外部生产者的公共事件出口:非 owner 内部状态的变化经此进入唯一单流定序,
    /// seq 与业务事件同源单调。V3 事件的 `session_id` 字段由事件自带(调用方
    /// 以 owner 会话 id 构造);入队错误仅记日志(信箱无界,发送失败 = owner
    /// 正在回收)。
    pub fn publish(&self, event: qaqh_ringing_v3::SessionEvent) {
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(event);
                Ok(())
            })
        });
    }

    /// ADR-0015 切片F:handoff 封箱标记(成功时刻的权威写口)。
    pub async fn mark_handoff_sealed(&self) -> Result<(), DbError> {
        let session_id = self.session_id.clone();
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write(move |conn| db_store::handoff::mark_handoff_sealed(conn, &session_id))
                    .await?;
                Ok(())
            })
        })
        .await
    }

    /// Wait until preceding lifecycle reports have been committed and published.
    ///
    /// 屏障语义逐字不变(L-03 只改投递方式,不改 ADR-0030/0017 的定序):信箱
    /// FIFO,这条空请求被处理完时,它之前的所有消息都已「落库 + emit」完毕。
    pub async fn flush(&self) -> Result<(), DbError> {
        self.submit_request(move |pump| {
            Box::pin(async move {
                // v4.5.1 任务4 不变量2:屏障先同步冲刷**所有**待落库的 exec 进度,
                // 再响应 Flush 完成。
                pump.exec_progress.drain(&pump.db).await;
                Ok(())
            })
        })
        .await
    }

    /// Commit a metadata patch on the same pump as turn and tool facts.
    /// CAS 判据(`expected_settings_revision` → `RevisionConflict`)在泵内写点执行。
    pub async fn update_metadata(
        &self,
        patch: db_store::sessions::SessionColumnPatch,
    ) -> Result<u64, MetadataPatchError> {
        let session_id = self.session_id.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_request(move |pump| {
            Box::pin(async move {
                let expected = patch.expected_settings_revision;
                let title = patch.title.clone();
                let owned = session_id.clone();
                let result = pump
                    .db
                    .write(move |conn| {
                        let changed =
                            db_store::sessions::update_session_columns(conn, &owned, &patch)?;
                        let revision = db_store::sessions::session_settings_revision(conn, &owned)?;
                        Ok::<_, DbError>((changed, revision))
                    })
                    .await
                    .map_err(|error| MetadataPatchError::Storage(error.to_string()))
                    .and_then(|(changed, revision)| {
                        let actual = revision.ok_or(MetadataPatchError::NotFound {
                            session_id: pump.session_id.clone(),
                        })?;
                        if changed == 0
                            && let Some(expected) = expected
                        {
                            return Err(MetadataPatchError::RevisionConflict { expected, actual });
                        }
                        Ok(actual)
                    });
                if result.is_ok() && title.is_some() {
                    pump.emit_with(|session_id| SessionEvent::SessionMetaChanged {
                        session_id,
                        title,
                    });
                }
                let _ = tx.send(result);
                Ok(())
            })
        });
        rx.await
            .map_err(|_| MetadataPatchError::Storage("owner pump stopped".into()))?
    }

    pub(crate) fn send_request(
        &self,
        request: impl FnOnce(Arc<OwnerPump>) -> OwnerRequestFuture + Send + 'static,
    ) {
        // 信箱无界且泵任务随会话存活;发送失败意味着 owner 正在回收。
        if let Err(error) = self.lifecycle_tx.send(OwnerMsg::Request(Box::new(request))) {
            log::error!("[owner] request dropped: {error}");
        }
    }

    /// 提交请求并等待回执(异步入口的唯一完成通道)。
    pub(crate) async fn submit_request(
        &self,
        request: impl FnOnce(Arc<OwnerPump>) -> OwnerRequestFuture + Send + 'static,
    ) -> Result<(), DbError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .lifecycle_tx
            .send(OwnerMsg::Request(Box::new(move |pump| {
                Box::pin(async move {
                    let result = request(pump).await;
                    let _ = tx.send(result);
                    Ok(())
                })
            })))
            .is_err()
        {
            return Err(DbError::Corrupt("owner pump stopped".into()));
        }
        rx.await
            .map_err(|_| DbError::Corrupt("owner pump dropped request".into()))?
    }
}
