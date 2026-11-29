//! 会话 owner 目录(daemon 全局一份,每会话一个 owner):身份生成、树删除与
//! 闲置卸载(v4.10 P5-1 自旧 `owner.rs` 领域拆分)。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::db::{self as db_store, Db, DbError};

/// 会话 owner 目录:daemon 全局一份,每会话一个 owner。
pub struct OwnerDirectory {
    db: Arc<Db>,
    owners: Mutex<HashMap<String, Arc<SessionOwner>>>,
}

use super::lifecycle::SessionOwner;

impl OwnerDirectory {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<OwnerDirectory, DbError> {
        let db = Arc::new(Db::open(path)?);
        let recovery = db.write_blocking(db_store::exec_sessions::recover_after_restart)?;
        if recovery.total() > 0 {
            log::info!(
                "[owner] recovered interrupted state after daemon restart: {} exec sessions, {} tool calls, {} turns, {} interactions",
                recovery.exec_sessions,
                recovery.tool_calls,
                recovery.turns,
                recovery.interactions,
            );
        }
        Ok(Self {
            db,
            owners: Mutex::new(HashMap::new()),
        })
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    /// 会话身份生成(v4.4 P1-3 自 `SessionManager` 并入——身份与存在权威在
    /// SQLite,目录句柄只提供路径策略,业务行由调用方创建)。
    pub fn allocate_session(&self) -> String {
        format!("ses_{}", ulid::Ulid::generate())
    }

    /// 业务会话行删除之后清理其资源文件(原 `SessionManager::delete`)。
    /// `data_dir` 恒取 `qaqh.db` 的父目录——与启动吸入同一空间口径。
    pub fn delete_session_resources(&self, session_id: &str) -> Result<(), String> {
        let mut components = std::path::Path::new(session_id).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
            || session_id.contains('\\')
        {
            return Err("session resource id must be one normal path component".into());
        }
        let data_dir = self.db.path().parent().unwrap_or(Path::new(".")).to_path_buf();
        for path in [
            data_dir.join("sessions").join(session_id),
            data_dir.join("workspace").join(session_id),
        ] {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "remove session resources {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn delete_session_tree(&self, session_id: &str) -> Result<Vec<String>, DbError> {
        let root = session_id.to_string();
        let ids = self.db.write_blocking(move |conn| {
            let ids = db_store::sessions::delete_session_tree(conn, &root)?;
            // v4.5.1 任务3:删除会话树后封顶 -wal 并按碎片阈值回收主库空间。
            // 删除事务已提交,维护失败在 maintenance 内响亮记日志,不以维护错误
            // 掩盖已成功的删除。
            db_store::maintenance::checkpoint_after_delete(conn, &root);
            Ok::<Vec<String>, DbError>(ids)
        })?;
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for id in &ids {
            owners.remove(id);
        }
        Ok(ids)
    }

    /// 正常停机收口(修复单 §二.3.3):执行一次 `checkpoint_truncate` 封顶截断
    /// `-wal`。失败响亮记日志,不阻断停机——截断只是体积卫生,不是停机前提。
    pub fn shutdown_checkpoint(&self) {
        if let Err(error) = self.db.write_blocking(db_store::maintenance::checkpoint_truncate) {
            log::error!("[owner] shutdown wal checkpoint: {error}");
        }
    }

    pub fn get_or_create(&self, session_id: &str) -> Arc<SessionOwner> {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            owners
                .entry(session_id.to_string())
                .or_insert_with(|| Arc::new(SessionOwner::new(session_id, Arc::clone(&self.db)))),
        )
    }

    /// 闲置卸载回收(MUST 铁闸 3):把 owner 的 Arc 从目录摘出交给调用方,
    /// **不碰业务行**——与 [`Self::delete_session_tree`] 的删除语义正交。
    /// map 是 owner 的唯一长持有者,调用方 drop 返回值即 `SessionOwner::drop`
    /// → `pump_task.abort()`,ReplayRing 随任务释放;Arc 的 Drop 一定发生在
    /// 目录锁之外。幂等:条目不存在返回 `None`,不是错误。
    pub fn take_session(&self, session_id: &str) -> Option<Arc<SessionOwner>> {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        owners.remove(session_id)
    }

    /// 建会话并返回其 owner:完整输入路径的第一站。
    pub async fn create_session(
        &self,
        session: db_store::sessions::NewSession,
    ) -> Result<Arc<SessionOwner>, DbError> {
        let session_id = session.session_id.clone();
        self.db
            .write(move |conn| db_store::sessions::create_session(conn, &session))
            .await?;
        Ok(self.get_or_create(&session_id))
    }

    /// Spawn 期登记(同步):行不存在则插入默认行,已存在则不动(幂等)。
    /// 根会话与子代理共用;子代理用 `parent_session_id` 落血缘,
    /// 已有血缘时不覆盖。
    pub fn ensure_session(
        &self,
        session_id: &str,
        parent_session_id: Option<&str>,
        ephemeral: bool,
    ) -> Result<(), DbError> {
        let session_id = session_id.to_string();
        let parent = parent_session_id.map(str::to_string);
        self.db.write_blocking(move |conn| {
            db_store::sessions::ensure_session(conn, &session_id, parent.as_deref(), ephemeral)
        })
    }

    /// 会话血缘(spawn 诊断/列表用)。
    pub fn session_parent(&self, session_id: &str) -> Result<Option<String>, DbError> {
        let session_id = session_id.to_string();
        self.db
            .read_blocking(move |conn| db_store::sessions::session_parent(conn, &session_id))
    }

    /// 子代理转为持久(reload/显式 persist 时把 ephemeral 落回 false)。
    pub fn set_ephemeral(&self, session_id: &str, ephemeral: bool) -> Result<(), DbError> {
        let owned = session_id.to_string();
        self.db.write_blocking(move |conn| {
            db_store::sessions::update_session_columns(
                conn,
                &owned,
                &db_store::sessions::SessionColumnPatch {
                    ephemeral: Some(ephemeral),
                    ..Default::default()
                },
            )
            .map(|_| ())
        })
    }

    /// 直接子会话(team 花名册用)。
    pub fn session_children(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        let parent = parent_session_id.to_string();
        self.db
            .read_blocking(move |conn| db_store::sessions::child_session_ids(conn, &parent))
    }

    /// 运行状态读取(列表/诊断用,不建 owner):未决交互 = Waiting(优先,
    /// 不被 active turn 遮蔽),活动回合 phase = 对应状态,有回合历史 = Idle,
    /// 从未开过回合 = NeverStarted(spec §4.4)。
    pub fn session_run_state(&self, session_id: &str) -> Result<SessionRunState, DbError> {
        let session_id = session_id.to_string();
        self.db.read_blocking(move |conn| {
            if !db_store::interactions::pending_interactions(conn, &session_id)?.is_empty() {
                return Ok::<_, rusqlite::Error>(SessionRunState::Waiting);
            }
            match db_store::turns::active_turn_phase(conn, &session_id)?.as_deref() {
                Some("waiting_user") => return Ok(SessionRunState::Waiting),
                Some("cancelling") => return Ok(SessionRunState::Cancelling),
                Some(_) => return Ok(SessionRunState::Running),
                None => {}
            }
            if db_store::sessions::turn_count(conn, &session_id)? > 0 {
                Ok(SessionRunState::Idle)
            } else {
                Ok(SessionRunState::NeverStarted)
            }
        })
    }
}

/// [`OwnerDirectory::session_run_state`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRunState {
    Running,
    Waiting,
    Cancelling,
    Idle,
    NeverStarted,
}
