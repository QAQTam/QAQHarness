
use sha2::Digest;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

pub mod v2;

const MAX_AUDIT_BYTES: u64 = 4 * 1024 * 1024;

const AUDIT_GENERATIONS: u32 = 3;

static AUDIT_APPEND_LOCK: Mutex<()> = Mutex::new(());

pub const QUARANTINE_FILE: &str = "quarantine.json";

pub const EMERGENCY_FILE: &str = "emergency.jsonl";

static QUARANTINED_ROOTS: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

static FAIL_NEXT_RESULT: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct AuditEntry {

    pub ts: String,
    pub user: String,
    pub tool: String,

    pub action: String,

    pub args_hash: String,

    pub args_bytes: u64,

    pub status: String,
    pub elapsed_ms: u64,

    pub kind: v2::AuditKind,
    pub session: String,
    pub call_id: String,

    pub category: String,

    pub permission_level: Option<u8>,

    pub error_code: Option<String>,
    pub output_bytes: u64,
    pub retry_count: u32,

    pub effective_name: Option<String>,

    pub decision: Option<String>,
    pub decision_reason: Option<String>,

    pub sandbox: bool,

    pub objects: Vec<v2::AuditObject>,

    pub causal: v2::CausalMeta,
}

impl AuditEntry {

    fn csv_result(&self) -> &'static str {
        match self.status.as_str() {
            "ok" | "backgrounded" => "ok",
            _ => "fail",
        }
    }

    fn csv_files(&self) -> String {
        self.objects
            .iter()
            .map(|object| object.path.as_str())
            .collect::<Vec<_>>()
            .join(";")
    }

    fn to_v2_event(&self) -> v2::Event {
        let sandbox = self.sandbox;
        v2::Event {
            kind: self.kind,
            actor: v2::Actor {
                kind: if sandbox {
                    v2::ActorKind::Subagent
                } else {
                    v2::ActorKind::Agent
                },
                user: v2::current_user(),
                session: self.session.clone(),
                call_id: self.call_id.clone(),
                sandbox,
            },
            tool: Some(v2::ToolInfo {
                name: self.tool.clone(),
                action: self.action.clone(),
                category: self.category.clone(),
                effective_name: self.effective_name.clone(),
                permission_level: self.permission_level,
            }),
            decision: self.decision.as_ref().map(|outcome| v2::Decision {
                outcome: outcome.clone(),
                reason: self.decision_reason.clone(),
            }),
            args: v2::ArgsMeta {
                hash: self.args_hash.clone(),
                bytes: self.args_bytes,
            },
            result: match self.kind {
                v2::AuditKind::ToolIntent => None,
                v2::AuditKind::ToolCall | v2::AuditKind::ToolRejected => Some(v2::ResultMeta {
                    status: self.status.clone(),
                    error_code: self.error_code.clone(),
                    elapsed_ms: self.elapsed_ms,
                    output_bytes: self.output_bytes,
                    retry_count: self.retry_count,
                }),
            },
            objects: self.objects.clone(),
            causal: self.causal.clone(),
        }
    }
}

#[derive(Debug)]
pub enum AuditError {

    Csv(std::io::Error),

    V2(v2::AuditError),

    Emergency(std::io::Error),

    InjectedResultFailure,
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Csv(e) => write!(f, "audit csv write failed: {e}"),
            Self::V2(e) => write!(f, "audit v2 write failed: {e}"),
            Self::Emergency(e) => write!(f, "audit emergency sink failed: {e}"),
            Self::InjectedResultFailure => write!(f, "injected audit result failure"),
        }
    }
}

impl std::error::Error for AuditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Csv(e) => Some(e),
            Self::V2(e) => Some(e),
            Self::Emergency(e) => Some(e),
            Self::InjectedResultFailure => None,
        }
    }
}

fn audit_path() -> std::path::PathBuf {
    #[cfg(test)]
    {
        unit_test_dir().join("audit.csv")
    }
    #[cfg(not(test))]
    {
        qaqh_config::platform::data_dir().join("audit.csv")
    }
}

pub fn audit_dir() -> PathBuf {
    #[cfg(test)]
    {
        unit_test_dir()
    }
    #[cfg(not(test))]
    {
        qaqh_config::platform::data_dir().join("audit")
    }
}

#[cfg(test)]
fn unit_test_dir() -> PathBuf {
    std::env::temp_dir().join(format!("qaqh-audit-unit-test-{}", std::process::id()))
}

pub fn is_quarantined() -> bool {
    let root = audit_dir();
    let known = QUARANTINED_ROOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(&root);
    known || root.join(QUARANTINE_FILE).is_file()
}

pub fn quarantine(entry: &AuditEntry, reason: &str) -> Result<(), AuditError> {
    let root = audit_dir();
    QUARANTINED_ROOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(root.clone());

    std::fs::create_dir_all(&root).map_err(AuditError::Emergency)?;
    let record = serde_json::json!({
        "schema": "qaqh.audit/quarantine/v1",
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        "reason": reason,
        "session": entry.session,
        "call_id": entry.call_id,
        "tool": entry.tool,
        "action": entry.action,
        "category": entry.category,
        "args_hash": entry.args_hash,
        "args_bytes": entry.args_bytes,
    });
    let mut payload = serde_json::to_vec(&record)
        .map_err(|error| AuditError::Emergency(std::io::Error::other(error.to_string())))?;
    payload.push(b'\n');
    append_emergency(&root.join(QUARANTINE_FILE), &payload)?;
    append_emergency(&root.join(EMERGENCY_FILE), &payload)?;
    Ok(())
}

#[doc(hidden)]
pub fn fail_next_result_for_test() {
    FAIL_NEXT_RESULT.store(true, Ordering::SeqCst);
}

fn append_emergency(path: &Path, payload: &[u8]) -> Result<(), AuditError> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(AuditError::Emergency)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(payload).map_err(AuditError::Emergency)?;
    file.sync_data().map_err(AuditError::Emergency)
}

fn rotated_path(path: &Path, generation: u32) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{generation}"));
    PathBuf::from(name)
}

fn rotate_if_needed(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_AUDIT_BYTES {
        return;
    }

    for generation in (1..AUDIT_GENERATIONS).rev() {
        let from = rotated_path(path, generation);
        if from.exists() {
            let to = rotated_path(path, generation + 1);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(&from, &to);
        }
    }
    let first = rotated_path(path, 1);
    let _ = std::fs::remove_file(&first);
    if let Err(e) = std::fs::rename(path, &first) {

        log::error!("audit: rotate {} failed: {e}", path.display());
    }
}

pub fn append_audit(entry: &AuditEntry) -> Result<(), AuditError> {
    if FAIL_NEXT_RESULT.swap(false, Ordering::SeqCst) {
        return Err(AuditError::InjectedResultFailure);
    }
    AUDIT_WRITER.append(entry)
}

pub fn append_audit_intent(entry: &AuditEntry) -> Result<(), AuditError> {
    AUDIT_WRITER.append_intent(entry)
}

#[derive(Debug, Default)]
pub struct AuditWriter;

static AUDIT_WRITER_LOCK: Mutex<()> = Mutex::new(());
static AUDIT_WRITER: AuditWriter = AuditWriter;

impl AuditWriter {
    fn append(&self, entry: &AuditEntry) -> Result<(), AuditError> {
        let _guard = AUDIT_WRITER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        append_audit_impl(&audit_path(), &audit_dir(), entry)
    }

    fn append_intent(&self, entry: &AuditEntry) -> Result<(), AuditError> {
        debug_assert_eq!(entry.kind, v2::AuditKind::ToolIntent);
        let _guard = AUDIT_WRITER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        append_audit_intent_impl(&audit_dir(), entry)
    }
}

fn append_audit_impl(
    csv_path: &Path,
    v2_root: &Path,
    entry: &AuditEntry,
) -> Result<(), AuditError> {
    let csv_result = append_csv_to(csv_path, entry).map_err(AuditError::Csv);
    let v2_result = v2::append_event(v2_root, entry.to_v2_event())
        .map(|_| ())
        .map_err(AuditError::V2);
    csv_result.and(v2_result)
}

fn append_audit_intent_impl(v2_root: &Path, entry: &AuditEntry) -> Result<(), AuditError> {
    debug_assert_eq!(entry.kind, v2::AuditKind::ToolIntent);
    v2::append_event(v2_root, entry.to_v2_event())
        .map(|_| ())
        .map_err(AuditError::V2)
}

fn append_csv_to(path: &Path, entry: &AuditEntry) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let _guard = AUDIT_APPEND_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    rotate_if_needed(path);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }

    let row = format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
        csv_escape(&entry.ts),
        csv_escape(&entry.user),
        csv_escape(&entry.tool),
        csv_escape(&entry.action),
        csv_escape(&entry.args_hash),
        csv_escape(entry.csv_result()),
        entry.elapsed_ms,
        csv_escape(&entry.csv_files()),
        csv_escape(&entry.session),
        csv_escape(&entry.call_id),
        csv_escape(&entry.category),
        csv_escape(entry.error_code.as_deref().unwrap_or("")),
        entry.output_bytes,
        entry.retry_count,
        csv_escape(entry.decision.as_deref().unwrap_or("")),
    );
    file.write_all(row.as_bytes())?;

    file.sync_data()?;
    Ok(())
}

pub fn hash_args(args: &serde_json::Value) -> String {
    let json_str = serde_json::to_string(args).unwrap_or_default();
    let hash = sha2::Sha256::digest(json_str.as_bytes());
    hex::encode(hash)
}

pub fn args_size(args: &serde_json::Value) -> u64 {
    serde_json::to_string(args)
        .map(|json| json.len() as u64)
        .unwrap_or(0)
}

pub fn status_str(status: qaqh_tool_core::tool_payload::ToolStatus) -> &'static str {
    match status {
        qaqh_tool_core::tool_payload::ToolStatus::Ok => "ok",
        qaqh_tool_core::tool_payload::ToolStatus::Error => "error",
        qaqh_tool_core::tool_payload::ToolStatus::Partial => "partial",
        qaqh_tool_core::tool_payload::ToolStatus::Cancelled => "cancelled",
        qaqh_tool_core::tool_payload::ToolStatus::Backgrounded => "backgrounded",
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        let escaped = s.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(marker: &str) -> AuditEntry {
        AuditEntry {
            ts: "2026-09-17T12:00:00.000000000+00:00".to_string(),
            user: "agent".to_string(),
            tool: marker.to_string(),
            action: "run".to_string(),
            args_hash: "deadbeef".to_string(),
            args_bytes: 42,
            status: "ok".to_string(),
            elapsed_ms: 1,
            kind: v2::AuditKind::ToolCall,
            session: "sess-1".to_string(),
            call_id: format!("call-{marker}"),
            category: "write".to_string(),
            permission_level: Some(3),
            error_code: None,
            output_bytes: 7,
            retry_count: 0,
            effective_name: None,
            decision: Some("auto".to_string()),
            decision_reason: None,
            sandbox: false,
            objects: vec![v2::AuditObject {
                kind: "file".to_string(),
                path: "/tmp/example.txt".to_string(),
                before_sha: None,
                after_sha: Some("a1".to_string()),
            }],
            causal: v2::CausalMeta::default(),
        }
    }

    #[test]
    fn audit_csv_growth_bounded() {

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("audit.csv");
        let oversized = MAX_AUDIT_BYTES as usize + 64;
        std::fs::write(&path, "x".repeat(oversized)).expect("seed oversized audit");

        append_csv_to(&path, &entry("row-after-rotate")).expect("append after rotate");

        let active = std::fs::read_to_string(&path).expect("read active");
        assert!(
            (active.len() as u64) < MAX_AUDIT_BYTES,
            "active audit.csv must shrink below the cap after rotate, got {} bytes",
            active.len()
        );
        assert!(
            active.contains("row-after-rotate"),
            "the triggering row must survive in the active file: {active:?}"
        );

        let rotated = std::fs::read_to_string(rotated_path(&path, 1)).expect("rotated .1 exists");
        assert_eq!(
            rotated.len(),
            oversized,
            "rotate must move (not truncate) the old file"
        );
        assert!(rotated.starts_with("xxx"));
    }

    #[test]
    fn audit_rotate_preserves_concurrent_rows() {

        let dir = tempfile::tempdir().expect("tempdir");
        let path = std::sync::Arc::new(dir.path().join("audit.csv"));
        std::fs::write(&*path, "x".repeat(MAX_AUDIT_BYTES as usize + 1)).expect("seed oversized");

        let mut handles = Vec::new();
        for t in 0..8u32 {
            let p = std::sync::Arc::clone(&path);
            handles.push(std::thread::spawn(move || {
                for i in 0..25u32 {
                    append_csv_to(&p, &entry(&format!("row-{t}-{i}"))).expect("append row");
                }
            }));
        }
        for handle in handles {
            handle.join().expect("audit writer thread must not panic");
        }

        let mut all = std::fs::read_to_string(&*path).expect("read active");
        for generation in 1..=AUDIT_GENERATIONS {
            if let Ok(rotated) = std::fs::read_to_string(rotated_path(&path, generation)) {
                all.push_str(&rotated);
            }
        }
        for t in 0..8u32 {
            for i in 0..25u32 {
                let marker = format!("row-{t}-{i}");
                assert!(all.contains(&marker), "{marker} lost across rotate");
            }
        }
    }

    #[test]
    fn dual_write_produces_csv_row_and_chained_v2_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let csv_path = dir.path().join("audit.csv");
        let v2_root = dir.path().join("audit");
        append_audit_impl(&csv_path, &v2_root, &entry("write")).expect("dual write");

        let csv = std::fs::read_to_string(&csv_path).expect("read csv");
        let row = csv.lines().next().expect("one csv row");
        assert_eq!(row.split(',').count(), 15, "row: {row}");
        assert!(row.contains("sess-1"), "session column missing: {row}");
        assert!(row.contains("call-write"), "call_id column missing: {row}");

        let ledger = std::fs::read_to_string(v2::active_path(&v2_root)).expect("read v2");
        let line = ledger.lines().next().expect("one v2 line");
        let parsed: v2::Record = serde_json::from_str(line).expect("parse v2 record");
        assert_eq!(parsed.seq, 1);
        assert!(!parsed.hash.is_empty(), "hash must be stamped");
        assert_eq!(parsed.schema, v2::SCHEMA);
        assert_eq!(parsed.actor.session, "sess-1");
        assert_eq!(parsed.actor.call_id, "call-write");
        assert_eq!(
            parsed.tool.as_ref().map(|t| t.category.as_str()),
            Some("write")
        );
        assert_eq!(
            parsed.decision.as_ref().map(|d| d.outcome.as_str()),
            Some("auto")
        );
        assert_eq!(
            parsed.result.as_ref().map(|r| r.status.as_str()),
            Some("ok")
        );
        assert_eq!(parsed.objects.len(), 1);
        assert!(
            v2::verify_ledger(&v2_root).ok,
            "chain must verify after dual write"
        );
    }

    #[test]
    fn csv_failure_is_reported_not_swallowed() {

        let dir = tempfile::tempdir().expect("tempdir");
        let csv_path = dir.path().join("audit.csv");
        std::fs::create_dir_all(&csv_path).expect("create dir at csv path");
        let v2_root = dir.path().join("audit");
        let result = append_audit_impl(&csv_path, &v2_root, &entry("boom"));
        assert!(matches!(result, Err(AuditError::Csv(_))), "{result:?}");

        assert!(v2::active_path(&v2_root).exists());
    }

    #[cfg(unix)]
    #[test]
    fn csv_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let csv_path = dir.path().join("audit.csv");
        append_csv_to(&csv_path, &entry("perm")).expect("append");
        let mode = std::fs::metadata(&csv_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "audit.csv must be owner-only, got {mode:o}");
    }
}
