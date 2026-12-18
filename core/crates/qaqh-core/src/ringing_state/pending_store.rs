//! 写命令幂等回执存储（SQLite 权威）。
//!
//! 只服务携带副作用、必须断联重放保护的控制面写命令；只读查询不进入本表。

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use qaqh_session::db::{Db, receipts};

use crate::ringing_state::receipt::CommandReceiptState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReceiptPolicy {
    pub ttl_secs: u64,
    pub max_entries: usize,
    pub owner_scope: ReceiptOwnerScope,
    pub id_scope: ReceiptIdScope,
    pub persistence: ReceiptPersistence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptOwnerScope {
    IdentityInstanceKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptIdScope {
    Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptPersistence {
    BestEffort,
}

pub const RECEIPT_POLICY: ReceiptPolicy = ReceiptPolicy {
    ttl_secs: 300,
    max_entries: 4096,
    owner_scope: ReceiptOwnerScope::IdentityInstanceKey,
    id_scope: ReceiptIdScope::Store,
    persistence: ReceiptPersistence::BestEffort,
};

const RECEIPT_TTL: Duration = Duration::from_secs(RECEIPT_POLICY.ttl_secs);

/// 过期与超容清理的摊销周期：每 64 次受理写执行一次，避免每条写命令全表扫描。
const PRUNE_EVERY_WRITES: u32 = 64;

/// 一次写命令的原子准入结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitOutcome {
    /// 首次受理（已写入 `accepted` 占位行）。
    Admitted,
    /// 命中既有终态回执：原样重放，不得重新执行副作用。
    Replay(ExistingCommandReceipt),
}

/// 准入失败原因（调用方映射为 RPC 错误）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitError {
    /// 同 `command_id` 已存在且指纹/归属不符，或存库状态词汇损坏。
    Mismatch,
    /// 同 `command_id` 已被受理但无终态回执，拒绝重复执行。
    Unknown,
    /// 存储层失败（Fail-Closed）。
    Storage(String),
}

/// 既有终态回执（DB 权威行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingCommandReceipt {
    pub state: CommandReceiptState,
    pub payload_fingerprint: String,
    /// 首次执行的完整回执（`ControlReply` 的 postcard 字节）。
    pub reply: Vec<u8>,
}

pub struct PendingCommandStore {
    db: Arc<Db>,
    max_entries: usize,
    writes_since_prune: u32,
}

impl std::fmt::Debug for PendingCommandStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCommandStore")
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

impl PendingCommandStore {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            max_entries: RECEIPT_POLICY.max_entries,
            writes_since_prune: 0,
        }
    }

    fn ttl_cutoff_ms(now_ms: u64) -> i64 {
        now_ms.saturating_sub(RECEIPT_TTL.as_millis() as u64) as i64
    }

    fn state_to_db(state: CommandReceiptState) -> &'static str {
        match state {
            CommandReceiptState::Accepted => "accepted",
            CommandReceiptState::Running => "running",
            CommandReceiptState::Succeeded => "succeeded",
            CommandReceiptState::Failed => "failed",
            CommandReceiptState::Rejected => "rejected",
        }
    }

    fn state_from_db(raw: &str) -> Option<CommandReceiptState> {
        match raw {
            "accepted" => Some(CommandReceiptState::Accepted),
            "running" => Some(CommandReceiptState::Running),
            "succeeded" => Some(CommandReceiptState::Succeeded),
            "failed" => Some(CommandReceiptState::Failed),
            "rejected" => Some(CommandReceiptState::Rejected),
            _ => None,
        }
    }

    /// 单次原子准入：查旧回执（指纹/归属校验）→ 命中终态则重放，否则受理新写命令。
    ///
    /// 全程一个 SQLite 事务（一次 `fsync`）：查旧 + 占位 + 摊销的过期/超容清理。
    pub fn admit(
        &mut self,
        command_id: &str,
        fingerprint: &str,
        client_session_id: &str,
    ) -> Result<AdmitOutcome, AdmitError> {
        let command_id = command_id.to_string();
        let fingerprint = fingerprint.to_string();
        let owner = Some(client_session_id.to_string());
        let max_entries = self.max_entries;
        let prune = self.writes_since_prune == 0;
        let now_ms = unix_millis();
        let cutoff_ms = Self::ttl_cutoff_ms(now_ms);

        #[derive(Debug)]
        enum Admit {
            Admitted,
            Replay(ExistingCommandReceipt),
            Mismatch,
            Unknown,
        }

        let outcome = self
            .db
            .write_blocking(move |conn| -> Result<Admit, qaqh_session::db::DbError> {
                let tx = conn.transaction()?;
                if let Some(row) = receipts::get(&tx, &command_id)? {
                    let fresh = row.accepted_at_ms >= cutoff_ms && row.accepted_at_ms <= now_ms as i64;
                    if fresh {
                        let Some(state) = Self::state_from_db(&row.state) else {
                            log::error!(
                                "[receipt] stored row {} has unparseable state vocabulary",
                                row.command_id
                            );
                            return Ok(Admit::Mismatch);
                        };
                        if row.fingerprint != fingerprint || row.client_session_id != owner {
                            return Ok(Admit::Mismatch);
                        }
                        let terminal = matches!(
                            state,
                            CommandReceiptState::Succeeded
                                | CommandReceiptState::Failed
                                | CommandReceiptState::Rejected
                        );
                        let Some(reply) = row.sync_reply else {
                            return Ok(Admit::Unknown);
                        };
                        if !terminal {
                            log::error!(
                                "[receipt] stored row {} has reply bytes in nonterminal state",
                                row.command_id
                            );
                            return Ok(Admit::Unknown);
                        }
                        return Ok(Admit::Replay(ExistingCommandReceipt {
                            state,
                            payload_fingerprint: row.fingerprint,
                            reply,
                        }));
                    }
                }
                tx.execute(
                    "DELETE FROM command_receipts WHERE command_id = ?1",
                    [&command_id],
                )?;
                let row = receipts::ReceiptRow {
                    command_id: command_id.clone(),
                    fingerprint,
                    client_session_id: owner,
                    state: Self::state_to_db(CommandReceiptState::Accepted).to_string(),
                    sync_reply: None,
                    accepted_at_ms: now_ms as i64,
                };
                receipts::upsert(&tx, &row)?;
                if prune {
                    receipts::delete_expired(&tx, cutoff_ms)?;
                    receipts::prune_oldest_over(&tx, max_entries)?;
                }
                tx.commit()?;
                Ok(Admit::Admitted)
            });

        match outcome {
            Ok(Admit::Admitted) => {
                self.writes_since_prune = (self.writes_since_prune + 1) % PRUNE_EVERY_WRITES;
                Ok(AdmitOutcome::Admitted)
            }
            Ok(Admit::Replay(receipt)) => Ok(AdmitOutcome::Replay(receipt)),
            Ok(Admit::Mismatch) => Err(AdmitError::Mismatch),
            Ok(Admit::Unknown) => Err(AdmitError::Unknown),
            Err(error) => {
                log::error!("[receipt] admission storage failure, failing closed: {error}");
                Err(AdmitError::Storage(error.to_string()))
            }
        }
    }

    /// 写命令终态落盘：`reply` 为 postcard 编码的 `ControlReply` 字节（单次事务）。
    pub fn mark_terminal_reply(&mut self, command_id: &str, reply: &[u8]) -> Result<(), String> {
        let command_id = command_id.to_string();
        let reply = reply.to_vec();
        let state = Self::state_to_db(CommandReceiptState::Succeeded).to_string();
        let changed = self
            .db
            .write_blocking(move |conn| {
                receipts::update_state(conn, &command_id, &state, Some(&reply))
            })
            .map_err(|error| error.to_string())?;
        if changed != 1 {
            return Err(format!("回执行缺失，无法写入终态回执（changed={changed}）"));
        }
        Ok(())
    }
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> (tempfile::TempDir, PendingCommandStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(Db::open(dir.path().join("qaqh.db")).expect("open db"));
        (dir, PendingCommandStore::new(db))
    }

    #[test]
    fn expired_receipts_are_pruned_on_the_reservation_path() {
        let (_dir, mut store) = test_store();
        let uuid_command = "92455601-b53a-4f25-8df5-94124676055b";
        assert!(matches!(
            store
                .admit(uuid_command, "fp", "session-a")
                .expect("first accept"),
            AdmitOutcome::Admitted
        ));

        let aged_row = receipts::ReceiptRow {
            command_id: uuid_command.to_string(),
            fingerprint: "fp".to_string(),
            client_session_id: Some("session-a".to_string()),
            state: "accepted".to_string(),
            sync_reply: None,
            accepted_at_ms: unix_millis() as i64 - RECEIPT_TTL.as_millis() as i64 - 1000,
        };
        store
            .db
            .write_blocking(move |conn| receipts::upsert(conn, &aged_row))
            .expect("age the row");

        for index in 0..PRUNE_EVERY_WRITES - 1 {
            assert!(matches!(
                store
                    .admit(&format!("cmd-fresh-{index}"), "fp", "session-a")
                    .expect("fresh accept"),
                AdmitOutcome::Admitted
            ));
        }
        let expired_present: i64 = store
            .db
            .read_blocking(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM command_receipts WHERE command_id = ?1",
                    [uuid_command],
                    |row| row.get(0),
                )
            })
            .expect("count expired");
        assert_eq!(expired_present, 1, "摊销周期内不得每条写都全表清理");

        assert!(matches!(
            store
                .admit("cmd-prune-tick", "fp", "session-a")
                .expect("prune tick accept"),
            AdmitOutcome::Admitted
        ));
        let expired_present: i64 = store
            .db
            .read_blocking(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM command_receipts WHERE command_id = ?1",
                    [uuid_command],
                    |row| row.get(0),
                )
            })
            .expect("count expired");
        assert_eq!(expired_present, 0, "第 64 次写必须物理摘除过期行");
    }

    #[test]
    fn pending_command_idempotency() {
        let (_dir, mut store) = test_store();
        assert!(matches!(
            store.admit("cmd-1", "cmd-1", "owner").expect("first accept"),
            AdmitOutcome::Admitted
        ));
        assert_eq!(
            store.admit("cmd-1", "cmd-1", "owner"),
            Err(AdmitError::Unknown),
            "无终结回执的重复命令拒绝再执行"
        );
        assert!(matches!(
            store.admit("cmd-2", "cmd-2", "owner").expect("distinct id accepted"),
            AdmitOutcome::Admitted
        ));
    }

    #[test]
    fn command_receipts_are_scoped_to_the_owning_client_session() {
        let (_dir, mut store) = test_store();
        assert!(matches!(
            store.admit("cmd-owner", "fp", "session-a").expect("first accept"),
            AdmitOutcome::Admitted
        ));
        assert_eq!(
            store.admit("cmd-owner", "fp", "session-b"),
            Err(AdmitError::Mismatch)
        );
    }
}

#[cfg(test)]
#[path = "pending_store/boundary_tests.rs"]
mod boundary_tests;
