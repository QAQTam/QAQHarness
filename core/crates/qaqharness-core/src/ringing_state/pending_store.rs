
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use qaqh_session::db::{Db, receipts};

use crate::ringing_state::receipt::{
    CommandReceiptDetail, CommandReceiptResult, CommandReceiptState, SyncCommandResult,
};
#[cfg(test)]
use crate::ringing_state::receipt::CommandReceiptStatus;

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

pub struct PendingCommandStore {
    db: Arc<Db>,
    max_entries: usize,
}

impl std::fmt::Debug for PendingCommandStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCommandStore")
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingCommandReceipt {
    pub state: CommandReceiptState,
    pub payload_fingerprint: String,
    pub terminal_event_id: Option<String>,
    pub error_code: Option<String>,
    pub result: Option<CommandReceiptResult>,
    pub sync_result: Option<SyncCommandResult>,
}

impl PendingCommandStore {

    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            max_entries: RECEIPT_POLICY.max_entries,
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

    fn row_to_existing(row: &receipts::ReceiptRow) -> Option<ExistingCommandReceipt> {
        let state = Self::state_from_db(&row.state)?;
        let result = match row.result_json.as_deref() {
            None => None,
            Some(raw) => match serde_json::from_str::<CommandReceiptResult>(raw) {
                Ok(result) => Some(result),
                Err(error) => {
                    log::error!("[receipt] corrupt result_json for {}: {error}", row.command_id);
                    return None;
                }
            },
        };
        let sync_result = match row.sync_result_json.as_deref() {
            None => None,
            Some(raw) => match serde_json::from_str::<SyncCommandResult>(raw) {
                Ok(result) => Some(result),
                Err(error) => {
                    log::error!(
                        "[receipt] corrupt sync_result_json for {}: {error}",
                        row.command_id
                    );
                    return None;
                }
            },
        };
        Some(ExistingCommandReceipt {
            state,
            payload_fingerprint: row.fingerprint.clone(),
            terminal_event_id: row.terminal_event_id.clone(),
            error_code: row.error_code.clone(),
            result,
            sync_result,
        })
    }

    #[cfg(test)]
    pub fn record(&mut self, command_id: &str) -> bool {
        self.record_fingerprint(command_id, command_id)
            .unwrap_or(false)
    }

    #[allow(clippy::result_unit_err)]
    #[cfg(test)]
    pub fn record_fingerprint(&mut self, command_id: &str, fingerprint: &str) -> Result<bool, ()> {
        self.record_fingerprint_owned(command_id, fingerprint, None)
    }

    #[allow(clippy::result_unit_err)]
    pub fn record_fingerprint_for_session(
        &mut self,
        command_id: &str,
        fingerprint: &str,
        client_session_id: &str,
    ) -> Result<bool, ()> {
        self.record_fingerprint_owned(command_id, fingerprint, Some(client_session_id))
    }

    fn record_fingerprint_owned(
        &mut self,
        command_id: &str,
        fingerprint: &str,
        client_session_id: Option<&str>,
    ) -> Result<bool, ()> {
        let command_id = command_id.to_string();
        let fingerprint = fingerprint.to_string();
        let owner = client_session_id.map(str::to_string);
        let max_entries = self.max_entries;
        #[derive(Debug)]
        enum Admit {
            New,
            Duplicate,
            Mismatch,
        }
        let outcome = self.db.write_blocking(move |conn| -> Result<Admit, qaqh_session::db::DbError> {
            let tx = conn.transaction()?;
            let now_ms = unix_millis();
            let existing = receipts::get(&tx, &command_id)?;
            if let Some(row) = existing.as_ref() {
                let fresh = row.accepted_at_ms >= Self::ttl_cutoff_ms(now_ms)

                    && row.accepted_at_ms <= now_ms as i64;
                if fresh {

                    if Self::state_from_db(&row.state).is_none() {
                        log::error!(
                            "[receipt] stored row {} has unparseable state vocabulary",
                            row.command_id
                        );
                        return Ok(Admit::Mismatch);
                    }
                    if row.fingerprint != fingerprint
                        || row.client_session_id != owner
                    {
                        return Ok(Admit::Mismatch);
                    }
                    return Ok(Admit::Duplicate);
                }
            }
            tx.execute("DELETE FROM command_receipts WHERE command_id = ?1", [&command_id])?;
            let row = receipts::ReceiptRow {
                command_id: command_id.clone(),
                fingerprint,
                client_session_id: owner,
                state: Self::state_to_db(CommandReceiptState::Accepted).to_string(),
                terminal_event_id: None,
                error_code: None,
                result_json: None,
                sync_result_json: None,
                accepted_at_ms: now_ms as i64,
            };
            receipts::upsert(&tx, &row)?;
            receipts::delete_expired(&tx, Self::ttl_cutoff_ms(now_ms))?;
            receipts::prune_oldest_over(&tx, max_entries)?;
            tx.commit()?;
            Ok(Admit::New)
        });
        match outcome {
            Ok(Admit::New) => Ok(true),
            Ok(Admit::Duplicate) => Ok(false),

            Ok(Admit::Mismatch) => Err(()),
            Err(error) => {
                log::error!("[receipt] reservation gate storage failure, failing closed: {error}");
                Err(())
            }
        }
    }

    #[cfg(test)]
    pub fn is_known(&self, command_id: &str) -> bool {
        let command_id = command_id.to_string();
        self.db
            .read_blocking(move |conn| receipts::get(conn, &command_id))
            .map_err(|error| {
                log::error!("[receipt] is_known storage failure, treating as unknown: {error}");
                error
            })
            .ok()
            .flatten()
            .is_some_and(|row| Self::row_is_fresh(&row))
    }

    fn row_is_fresh(row: &receipts::ReceiptRow) -> bool {
        let now_ms = unix_millis();
        row.accepted_at_ms >= Self::ttl_cutoff_ms(now_ms) && row.accepted_at_ms <= now_ms as i64
    }

    #[cfg(test)]
    pub fn rollback(&mut self, command_id: &str) {
        let command_id = command_id.to_string();
        if let Err(error) = self
            .db
            .write_blocking(move |conn| receipts::delete(conn, &command_id))
        {
            log::error!("[receipt] rollback storage failure: {error}");
        }
    }

    #[cfg(test)]
    pub fn mark_running(&mut self, command_id: &str) {
        let command_id = command_id.to_string();
        if let Err(error) = self.db.write_blocking(move |conn| {
            conn.execute(
                "UPDATE command_receipts SET state = 'running' \
                 WHERE command_id = ?1 AND state = 'accepted'",
                [&command_id],
            )
        }) {
            log::error!("[receipt] mark_running storage failure: {error}");
        }
    }

    #[cfg(test)]
    pub fn mark_terminal(
        &mut self,
        command_id: &str,
        state: CommandReceiptState,
        event_id: Option<String>,
        error_code: Option<String>,
    ) {
        self.mark_terminal_with_result(command_id, state, event_id, error_code, None);
    }

    #[cfg(test)]
    pub fn mark_terminal_with_result(
        &mut self,
        command_id: &str,
        state: CommandReceiptState,
        event_id: Option<String>,
        error_code: Option<String>,
        result: Option<CommandReceiptResult>,
    ) {
        let command_id = command_id.to_string();
        let state = Self::state_to_db(state).to_string();
        let result_json = result.as_ref().and_then(|result| serde_json::to_string(result).ok());
        let write = self.db.write_blocking(move |conn| {
            receipts::update_state(
                conn,
                &command_id,
                &state,
                event_id.as_deref(),
                error_code.as_deref(),
                result_json.as_deref(),
                None,
            )
        });
        if let Err(error) = write {
            log::error!("[receipt] mark_terminal storage failure: {error}");
        }
    }

    pub fn mark_terminal_sync(&mut self, command_id: &str, sync_result: SyncCommandResult) {
        let command_id = command_id.to_string();
        let sync_json = match serde_json::to_string(&sync_result) {
            Ok(json) => json,
            Err(error) => {
                log::error!("[receipt] sync_result serialization failed, skip persisting: {error}");
                return;
            }
        };
        let state = Self::state_to_db(CommandReceiptState::Succeeded).to_string();
        let write = self.db.write_blocking(move |conn| {
            receipts::update_state(
                conn,
                &command_id,
                &state,
                None,
                None,
                None,
                Some(&sync_json),
            )
        });
        if let Err(error) = write {
            log::error!("[receipt] mark_terminal_sync storage failure: {error}");
        }
    }

    #[cfg(test)]
    pub fn status_for_session(
        &self,
        command_id: &str,
        client_session_id: &str,
    ) -> Option<CommandReceiptStatus> {
        let existing = self.existing_row(command_id, client_session_id)?;
        Some(CommandReceiptStatus {
            command_id: command_id.to_string(),
            state: existing.state,
            payload_fingerprint: existing.payload_fingerprint,
            terminal_event_id: existing.terminal_event_id,
            error_code: existing.error_code,
        })
    }

    pub fn v2_status_for_session(
        &self,
        command_id: &str,
        client_session_id: &str,
    ) -> Option<CommandReceiptDetail> {
        let existing = self.existing_row(command_id, client_session_id)?;
        Some(CommandReceiptDetail {
            command_id: command_id.to_string(),
            state: existing.state,
            payload_fingerprint: existing.payload_fingerprint,
            terminal_event_id: existing.terminal_event_id,
            error_code: existing.error_code,
            result: existing.result,
            sync_result: existing.sync_result,
        })
    }

    #[cfg(test)]
    pub fn existing_receipt_for_session(
        &self,
        command_id: &str,
        client_session_id: &str,
    ) -> Option<ExistingCommandReceipt> {
        self.existing_row(command_id, client_session_id)
    }

    fn existing_row(&self, command_id: &str, client_session_id: &str) -> Option<ExistingCommandReceipt> {
        let command_id = command_id.to_string();
        let owner = client_session_id.to_string();
        let row = self
            .db
            .read_blocking(move |conn| receipts::get(conn, &command_id))
            .map_err(|error| {
                log::error!("[receipt] status storage failure, treating as unknown: {error}");
                error
            })
            .ok()
            .flatten()?;
        if !Self::row_is_fresh(&row) || row.client_session_id.as_deref() != Some(owner.as_str()) {
            return None;
        }
        Self::row_to_existing(&row)
    }
}

const RECEIPT_TTL: Duration = Duration::from_secs(RECEIPT_POLICY.ttl_secs);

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
        assert!(
            store
                .record_fingerprint_for_session(uuid_command, "fp", "session-a")
                .expect("first accept")
        );

        let aged_row = receipts::ReceiptRow {
            command_id: uuid_command.to_string(),
            fingerprint: "fp".to_string(),
            client_session_id: Some("session-a".to_string()),
            state: "accepted".to_string(),
            terminal_event_id: None,
            error_code: None,
            result_json: None,
            sync_result_json: None,
            accepted_at_ms: unix_millis() as i64 - RECEIPT_TTL.as_millis() as i64 - 1000,
        };
        store
            .db
            .write_blocking(move |conn| receipts::upsert(conn, &aged_row))
            .expect("age the row");

        assert!(
            store
                .record_fingerprint_for_session("cmd-fresh", "fp", "session-a")
                .expect("fresh accept"),
            "a fresh reservation must succeed"
        );
        assert!(
            !store.is_known(uuid_command),
            "expired receipts are dropped from the table on the reservation path"
        );
        let alive: i64 = store
            .db
            .read_blocking(|conn| {
                conn.query_row("SELECT COUNT(*) FROM command_receipts", [], |row| row.get(0))
            })
            .expect("count");
        assert_eq!(alive, 1, "过期行必须被预留写口物理摘除");
    }

    #[test]
    fn pending_command_idempotency() {
        let (_dir, mut store) = test_store();
        assert!(store.record("cmd-1"), "first accept");
        assert!(!store.record("cmd-1"), "duplicate within TTL rejected");
        assert!(store.is_known("cmd-1"));
        assert!(store.record("cmd-2"), "distinct id accepted");
        store.rollback("cmd-2");
        assert!(store.record("cmd-2"), "retry after rollback accepted");
    }

    #[test]
    fn command_receipts_are_scoped_to_the_owning_client_session() {
        let (_dir, mut store) = test_store();
        assert!(
            store
                .record_fingerprint_for_session("cmd-owner", "fp", "session-a")
                .expect("first accept")
        );
        assert!(store.status_for_session("cmd-owner", "session-a").is_some());
        assert!(store.status_for_session("cmd-owner", "session-b").is_none());
        assert!(
            store
                .record_fingerprint_for_session("cmd-owner", "fp", "session-b")
                .is_err()
        );
    }

}

#[cfg(test)]
#[path = "pending_store/boundary_tests.rs"]
mod boundary_tests;
