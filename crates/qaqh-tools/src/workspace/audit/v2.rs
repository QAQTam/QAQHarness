
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub const SCHEMA: &str = "qaqh.audit/v2";

pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub const GENERATIONS: u32 = 3;

pub const ACTIVE_FILE: &str = "v2.jsonl";

static APPEND_LOCK: Mutex<()> = Mutex::new(());

static CHAIN: LazyLock<Mutex<HashMap<PathBuf, ChainState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static BOOT_ID: LazyLock<String> = LazyLock::new(|| {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}-{:x}", std::process::id(), nanos)
});

static MONO_START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {

    ToolIntent,

    ToolCall,

    ToolRejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Agent,
    Subagent,
    User,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,

    pub user: String,

    pub session: String,

    pub call_id: String,

    pub sandbox: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub action: String,

    pub category: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgsMeta {

    pub hash: String,

    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultMeta {

    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub elapsed_ms: u64,
    pub output_bytes: u64,
    pub retry_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditObject {

    pub kind: String,

    pub path: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_sha: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub kind: AuditKind,
    pub actor: Actor,
    pub tool: Option<ToolInfo>,
    pub decision: Option<Decision>,
    pub args: ArgsMeta,
    pub result: Option<ResultMeta>,
    pub objects: Vec<AuditObject>,

    pub causal: CausalMeta,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalMeta {

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_origin: Option<ToolOrigin>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_surface_hash: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_blobs: Vec<BlobRef>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<ResourceAudit>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TerminalState>,
}

impl CausalMeta {

    pub fn is_empty(&self) -> bool {
        self.parent_session_id.is_none()
            && self.turn_id.is_none()
            && self.parent_call_id.is_none()
            && self.tool_origin.is_none()
            && self.frozen_surface_hash.is_none()
            && self.policy_hash.is_none()
            && self.artifact_blobs.is_empty()
            && self.resources.is_empty()
            && self.terminal.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOrigin {

    Native,

    Mcp { server: String, tool: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub hash: String,
    pub len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceAudit {

    pub op: String,

    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {

    Rejected,

    Skipped { cause_call_id: String },

    Succeeded,

    Failed { stage: String, code: String },

    Cancelled,

    Indeterminate { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: String,
    pub kind: AuditKind,

    pub seq: u64,
    pub boot_id: String,

    pub ts: String,

    pub ts_mono_ns: u64,
    pub actor: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    pub args: ArgsMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ResultMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<AuditObject>,

    #[serde(default, skip_serializing_if = "CausalMeta::is_empty")]
    pub causal: CausalMeta,

    pub prev_hash: String,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hash: String,
}

#[derive(Debug)]
pub enum AuditError {
    Io(std::io::Error),
    Encode(serde_json::Error),
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "audit io error: {e}"),
            Self::Encode(e) => write!(f, "audit encode error: {e}"),
        }
    }
}

impl std::error::Error for AuditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Encode(e) => Some(e),
        }
    }
}

impl From<std::io::Error> for AuditError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for AuditError {
    fn from(e: serde_json::Error) -> Self {
        Self::Encode(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChainState {
    seq: u64,
    hash: String,
}

impl ChainState {
    fn genesis() -> Self {
        Self {
            seq: 0,
            hash: String::new(),
        }
    }
}

pub fn active_path(root: &Path) -> PathBuf {
    root.join(ACTIVE_FILE)
}

pub fn rotated_path(root: &Path, generation: u32) -> PathBuf {
    root.join(format!("{ACTIVE_FILE}.{generation}"))
}

pub fn current_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

fn mono_ns() -> u64 {
    MONO_START.elapsed().as_nanos() as u64
}

pub fn append_event(root: &Path, event: Event) -> Result<Record, AuditError> {
    append_event_with_limit(root, event, MAX_BYTES)
}

fn append_event_with_limit(root: &Path, event: Event, limit: u64) -> Result<Record, AuditError> {
    std::fs::create_dir_all(root)?;
    let path = active_path(root);

    let _guard = APPEND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    rotate_if_needed(root, limit);
    let cached = CHAIN
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&path)
        .cloned();
    let state = match cached {
        Some(state) => state,
        None => {
            let recovered = recover_state(root, &path);
            CHAIN
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(path.clone(), recovered.clone());
            recovered
        }
    };

    let record = Record {
        schema: SCHEMA.to_string(),
        kind: event.kind,
        seq: state.seq + 1,
        boot_id: BOOT_ID.clone(),
        ts: now_rfc3339(),
        ts_mono_ns: mono_ns(),
        actor: event.actor,
        tool: event.tool,
        decision: event.decision,
        args: event.args,
        result: event.result,
        objects: event.objects,
        causal: event.causal,
        prev_hash: state.hash,
        hash: String::new(),
    };
    let hash = record_hash(&record)?;
    let record = Record { hash, ..record };

    let mut payload = serde_json::to_string(&record)?;
    payload.push('\n');

    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(payload.as_bytes())?;

    file.sync_data()?;

    {
        let mut chain = CHAIN.lock().unwrap_or_else(|p| p.into_inner());
        chain.insert(
            path,
            ChainState {
                seq: record.seq,
                hash: record.hash.clone(),
            },
        );
    }
    Ok(record)
}

fn record_hash(record: &Record) -> Result<String, AuditError> {
    let mut canonical = record.clone();
    canonical.hash.clear();
    let json = serde_json::to_string(&canonical)?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(record.prev_hash.as_bytes());
    hasher.update(b"\n");
    hasher.update(json.as_bytes());
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

fn rotate_if_needed(root: &Path, limit: u64) {
    let path = active_path(root);
    let Ok(meta) = std::fs::metadata(&path) else {
        return;
    };
    if meta.len() < limit {
        return;
    }
    for generation in (1..GENERATIONS).rev() {
        let from = rotated_path(root, generation);
        if from.exists() {
            let to = rotated_path(root, generation + 1);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(&from, &to);
        }
    }
    let first = rotated_path(root, 1);
    let _ = std::fs::remove_file(&first);
    if let Err(e) = std::fs::rename(&path, &first) {

        log::error!("audit v2: rotate {} failed: {e}", path.display());
    }
}

fn recover_state(root: &Path, active: &Path) -> ChainState {
    let mut candidates = vec![active.to_path_buf()];
    for generation in 1..=GENERATIONS {
        candidates.push(rotated_path(root, generation));
    }
    for candidate in candidates {
        if let Some(state) = recover_from_file(&candidate) {
            return state;
        }
    }
    ChainState::genesis()
}

fn recover_from_file(path: &Path) -> Option<ChainState> {
    let mut bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    if !bytes.ends_with(b"\n") {
        let cut = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let torn = bytes.get(cut..).unwrap_or_default();
        if !torn.is_empty() {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(".torn");
            let sidecar = PathBuf::from(sidecar);
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&sidecar) {
                let _ = file.write_all(torn);
                let _ = file.write_all(b"\n");
            }
            log::warn!(
                "audit v2: repaired torn tail of {} ({} bytes preserved in {})",
                path.display(),
                torn.len(),
                sidecar.display()
            );
        }
        bytes.truncate(cut);
        std::fs::write(path, &bytes).ok()?;
    }
    bytes
        .split(|b| *b == b'\n')
        .rev()
        .filter(|line| !line.is_empty())
        .find_map(|line| serde_json::from_slice::<Record>(line).ok())
        .map(|record| ChainState {
            seq: record.seq,
            hash: record.hash,
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyProblem {

    TornTail { segment: String, line: u64 },

    Unparsable {
        segment: String,
        line: u64,
        detail: String,
    },

    SchemaMismatch {
        segment: String,
        line: u64,
        found: String,
    },

    HashMismatch {
        segment: String,
        line: u64,
        seq: u64,
    },

    ChainBroken {
        segment: String,
        line: u64,
        seq: u64,
        expected: String,
        found: String,
    },

    SeqGap {
        segment: String,
        line: u64,
        expected: u64,
        found: u64,
    },
}

impl std::fmt::Display for VerifyProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TornTail { segment, line } => {
                write!(f, "{segment}:{line}: torn tail (unterminated last line)")
            }
            Self::Unparsable {
                segment,
                line,
                detail,
            } => write!(f, "{segment}:{line}: unparsable record ({detail})"),
            Self::SchemaMismatch {
                segment,
                line,
                found,
            } => write!(f, "{segment}:{line}: schema mismatch (found {found:?})"),
            Self::HashMismatch { segment, line, seq } => {
                write!(f, "{segment}:{line}: seq={seq} hash mismatch (tampered?)")
            }
            Self::ChainBroken {
                segment,
                line,
                seq,
                expected,
                found,
            } => write!(
                f,
                "{segment}:{line}: seq={seq} chain broken (expected prev {expected:?}, found {found:?})"
            ),
            Self::SeqGap {
                segment,
                line,
                expected,
                found,
            } => write!(
                f,
                "{segment}:{line}: seq gap (expected {expected}, found {found})"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub ok: bool,
    pub records: u64,
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,

    pub segments: Vec<String>,

    pub truncated_history: bool,
    pub problem: Option<VerifyProblem>,
}

pub fn verify_ledger(root: &Path) -> VerifyReport {
    let mut report = VerifyReport {
        ok: true,
        records: 0,
        first_seq: None,
        last_seq: None,
        segments: Vec::new(),
        truncated_history: false,
        problem: None,
    };
    let mut segments: Vec<(String, PathBuf)> = Vec::new();
    for generation in (1..=GENERATIONS).rev() {
        let path = rotated_path(root, generation);
        if path.exists() {
            segments.push((format!("{ACTIVE_FILE}.{generation}"), path));
        }
    }
    let active = active_path(root);
    if active.exists() {
        segments.push((ACTIVE_FILE.to_string(), active));
    }

    let mut prev: Option<(u64, String)> = None;
    for (name, path) in segments {
        report.segments.push(name.clone());
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                report.ok = false;
                report.problem = Some(VerifyProblem::Unparsable {
                    segment: name,
                    line: 0,
                    detail: e.to_string(),
                });
                return report;
            }
        };
        if bytes.is_empty() {
            continue;
        }
        let torn_tail = !bytes.ends_with(b"\n");
        let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
        if torn_tail {

            lines.pop();
        }
        for (index, line) in lines.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let line_no = index as u64 + 1;
            let record: Record = match serde_json::from_slice(line) {
                Ok(record) => record,
                Err(e) => {
                    report.ok = false;
                    report.problem = Some(VerifyProblem::Unparsable {
                        segment: name,
                        line: line_no,
                        detail: e.to_string(),
                    });
                    return report;
                }
            };
            if record.schema != SCHEMA {
                report.ok = false;
                report.problem = Some(VerifyProblem::SchemaMismatch {
                    segment: name,
                    line: line_no,
                    found: record.schema,
                });
                return report;
            }
            match record_hash(&record) {
                Ok(expected) if expected != record.hash => {
                    report.ok = false;
                    report.problem = Some(VerifyProblem::HashMismatch {
                        segment: name,
                        line: line_no,
                        seq: record.seq,
                    });
                    return report;
                }
                Ok(_) => {}
                Err(e) => {
                    report.ok = false;
                    report.problem = Some(VerifyProblem::Unparsable {
                        segment: name,
                        line: line_no,
                        detail: e.to_string(),
                    });
                    return report;
                }
            }
            if let Some((prev_seq, prev_hash)) = &prev {
                if record.prev_hash != *prev_hash {
                    report.ok = false;
                    report.problem = Some(VerifyProblem::ChainBroken {
                        segment: name,
                        line: line_no,
                        seq: record.seq,
                        expected: prev_hash.clone(),
                        found: record.prev_hash.clone(),
                    });
                    return report;
                }
                if record.seq != prev_seq + 1 {
                    report.ok = false;
                    report.problem = Some(VerifyProblem::SeqGap {
                        segment: name,
                        line: line_no,
                        expected: prev_seq + 1,
                        found: record.seq,
                    });
                    return report;
                }
            } else {
                report.truncated_history = record.seq != 1 || !record.prev_hash.is_empty();
            }
            if report.first_seq.is_none() {
                report.first_seq = Some(record.seq);
            }
            report.last_seq = Some(record.seq);
            report.records += 1;
            prev = Some((record.seq, record.hash.clone()));
        }
        if torn_tail {
            report.ok = false;
            report.problem = Some(VerifyProblem::TornTail {
                segment: name,
                line: lines.len() as u64 + 1,
            });
            return report;
        }
    }
    report
}

pub fn mark_indeterminate(
    root: &Path,
    actor: Actor,
    tool: ToolInfo,
    args: ArgsMeta,
    reason: &str,
) -> Result<Record, AuditError> {
    append_event(
        root,
        Event {
            kind: AuditKind::ToolCall,
            actor,
            tool: Some(tool),
            decision: None,
            args,
            result: Some(ResultMeta {
                status: "indeterminate".to_string(),
                error_code: Some("indeterminate".to_string()),
                elapsed_ms: 0,
                output_bytes: 0,
                retry_count: 0,
            }),
            objects: Vec::new(),
            causal: CausalMeta {
                terminal: Some(TerminalState::Indeterminate {
                    reason: reason.to_string(),
                }),
                ..CausalMeta::default()
            },
        },
    )
}

fn iter_records(root: &Path) -> Vec<Record> {
    let mut segments: Vec<PathBuf> = Vec::new();
    for generation in (1..=GENERATIONS).rev() {
        let path = rotated_path(root, generation);
        if path.exists() {
            segments.push(path);
        }
    }
    let active = active_path(root);
    if active.exists() {
        segments.push(active);
    }
    let mut records = Vec::new();
    for path in segments {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        for line in bytes.split(|b| *b == b'\n') {
            if line.is_empty() {
                continue;
            }
            if let Ok(record) = serde_json::from_slice::<Record>(line) {
                records.push(record);
            }
        }
    }
    records
}

pub fn find_unresolved_intents(root: &Path) -> Vec<Record> {
    let records = iter_records(root);
    let resolved: std::collections::HashSet<String> = records
        .iter()
        .filter(|record| {
            record.kind == AuditKind::ToolCall || record.kind == AuditKind::ToolRejected
        })
        .map(|record| record.actor.call_id.clone())
        .collect();
    records
        .into_iter()
        .filter(|record| {
            record.kind == AuditKind::ToolIntent && !resolved.contains(&record.actor.call_id)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(call_id: &str) -> Actor {
        Actor {
            kind: ActorKind::Agent,
            user: "tester".to_string(),
            session: "s1".to_string(),
            call_id: call_id.to_string(),
            sandbox: false,
        }
    }

    fn event(call_id: &str) -> Event {
        Event {
            kind: AuditKind::ToolCall,
            actor: actor(call_id),
            tool: Some(ToolInfo {
                name: "read".to_string(),
                action: "run".to_string(),
                category: "read".to_string(),
                effective_name: None,
                permission_level: Some(4),
            }),
            decision: Some(Decision {
                outcome: "auto".to_string(),
                reason: None,
            }),
            args: ArgsMeta {
                hash: "deadbeef".to_string(),
                bytes: 12,
            },
            result: Some(ResultMeta {
                status: "ok".to_string(),
                error_code: None,
                elapsed_ms: 3,
                output_bytes: 5,
                retry_count: 0,
            }),
            objects: vec![AuditObject {
                kind: "file".to_string(),
                path: "src/lib.rs".to_string(),
                before_sha: Some("b1".to_string()),
                after_sha: Some("a1".to_string()),
            }],
            causal: CausalMeta::default(),
        }
    }

    fn read_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .expect("read ledger")
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn clear_chain_cache() {
        CHAIN.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    #[test]
    fn chain_links_and_verifies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let first = append_event(root, event("c1")).expect("append first");
        let second = append_event(root, event("c2")).expect("append second");

        assert_eq!(first.seq, 1);
        assert_eq!(first.prev_hash, "");
        assert!(!first.hash.is_empty(), "hash must be stamped");
        assert_eq!(second.seq, 2);
        assert_eq!(second.prev_hash, first.hash);
        assert_ne!(second.hash, first.hash);

        let report = verify_ledger(root);
        assert!(report.ok, "verify must pass: {report:?}");
        assert_eq!(report.records, 2);
        assert_eq!(report.first_seq, Some(1));
        assert_eq!(report.last_seq, Some(2));
        assert!(!report.truncated_history);
    }

    #[test]
    fn tampered_record_breaks_verification() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        for call in ["c1", "c2", "c3"] {
            append_event(root, event(call)).expect("append");
        }
        let path = active_path(root);
        let mut lines = read_lines(&path);
        let mut record: serde_json::Value =
            serde_json::from_str(&lines[1]).expect("parse second record");
        record["result"]["status"] = serde_json::json!("error");
        lines[1] = serde_json::to_string(&record).expect("encode tampered record");
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write tampered ledger");

        let report = verify_ledger(root);
        assert!(!report.ok, "tamper must be detected");
        match report.problem {
            Some(VerifyProblem::HashMismatch { seq, .. }) => assert_eq!(seq, 2),
            other => panic!("expected hash mismatch, got {other:?}"),
        }
    }

    #[test]
    fn deleted_record_breaks_the_chain() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        for call in ["c1", "c2", "c3"] {
            append_event(root, event(call)).expect("append");
        }
        let path = active_path(root);
        let lines = read_lines(&path);
        let kept = format!("{}\n{}\n", lines[0], lines[2]);
        std::fs::write(&path, kept).expect("write ledger without middle record");

        let report = verify_ledger(root);
        assert!(!report.ok, "deleted record must be detected");
        match report.problem {
            Some(VerifyProblem::ChainBroken { seq, .. }) => assert_eq!(seq, 3),
            other => panic!("expected chain break, got {other:?}"),
        }
    }

    #[test]
    fn rotation_keeps_the_chain_across_segments() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();

        for index in 0..5 {
            append_event_with_limit(root, event(&format!("c{index}")), 1).expect("append");
        }
        for generation in 1..=GENERATIONS {
            assert!(
                rotated_path(root, generation).exists(),
                "generation {generation} must exist"
            );
        }
        let report = verify_ledger(root);
        assert!(report.ok, "chain must survive rotation: {report:?}");
        assert_eq!(report.records, 4, "oldest generation is dropped by design");
        assert_eq!(report.first_seq, Some(2));
        assert!(
            report.truncated_history,
            "seq starts above 1 after rotation"
        );
        assert_eq!(report.segments.len(), 4);
    }

    #[test]
    fn restart_recovers_chain_from_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let first = append_event(root, event("c1")).expect("append first");
        let second = append_event(root, event("c2")).expect("append second");

        clear_chain_cache();

        let third = append_event(root, event("c3")).expect("append after restart");
        assert_eq!(third.seq, 3, "seq must continue across restarts");
        assert_eq!(third.prev_hash, second.hash, "chain must continue");
        assert_eq!(first.seq + 2, third.seq);

        let report = verify_ledger(root);
        assert!(report.ok, "verify must pass after restart: {report:?}");
        assert_eq!(report.records, 3);
    }

    #[test]
    fn torn_tail_is_preserved_and_repaired() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let first = append_event(root, event("c1")).expect("append first");
        let second = append_event(root, event("c2")).expect("append second");

        let path = active_path(root);
        let mut bytes = std::fs::read(&path).expect("read ledger");
        bytes.extend_from_slice(b"{\"schema\":\"qaqh.audit/v2\",\"seq\":3");
        std::fs::write(&path, bytes).expect("write torn tail");

        clear_chain_cache();

        let third = append_event(root, event("c3")).expect("append after torn tail");
        assert_eq!(third.seq, 3);
        assert_eq!(third.prev_hash, second.hash);
        assert_eq!(first.seq, 1);

        let report = verify_ledger(root);
        assert!(report.ok, "repaired ledger must verify: {report:?}");
        assert_eq!(report.records, 3);

        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(".torn");
        let torn = std::fs::read_to_string(PathBuf::from(sidecar)).expect("torn sidecar exists");
        assert!(
            torn.contains("qaqh.audit/v2"),
            "torn bytes must be preserved: {torn:?}"
        );
    }

    #[test]
    fn verify_reports_torn_tail_without_repair() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        append_event(root, event("c1")).expect("append");
        let path = active_path(root);
        let mut bytes = std::fs::read(&path).expect("read");
        bytes.extend_from_slice(b"{\"half\":");
        std::fs::write(&path, bytes).expect("write torn tail");

        let report = verify_ledger(root);
        assert!(!report.ok);
        assert!(
            matches!(report.problem, Some(VerifyProblem::TornTail { .. })),
            "got {:?}",
            report.problem
        );

        let raw = std::fs::read_to_string(&path).expect("read after verify");
        assert!(raw.contains("{\"half\":"));
    }

    #[cfg(unix)]
    #[test]
    fn ledger_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        append_event(root, event("c1")).expect("append");
        let mode = std::fs::metadata(active_path(root))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "audit ledger must be owner-only, got {mode:o}");
    }

    #[test]
    fn concurrent_first_append_with_torn_tail_preserves_all_records_and_chain() {
        use std::sync::{Arc, Barrier};

        const ROUNDS: usize = 16;
        const THREADS: usize = 8;

        for round in 0..ROUNDS {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            append_event(&root, event(&format!("seed-{round}"))).expect("seed append");

            let path = active_path(&root);
            let mut bytes = std::fs::read(&path).expect("read seed");
            bytes.extend_from_slice(b"{\"schema\":\"qaqh.audit/v2\",\"seq\":2");
            std::fs::write(&path, bytes).expect("inject torn tail");

            clear_chain_cache();

            let barrier = Arc::new(Barrier::new(THREADS));
            let mut handles = Vec::with_capacity(THREADS);
            for tid in 0..THREADS {
                let root = root.clone();
                let barrier = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    barrier.wait();
                    append_event(&root, event(&format!("r{round}-t{tid}")))
                }));
            }
            for handle in handles {
                handle
                    .join()
                    .expect("worker thread must not panic")
                    .expect("concurrent append must succeed");
            }

            let report = verify_ledger(&root);
            assert!(
                report.ok,
                "round {round}: ledger corrupted under concurrent recovery: {report:?}"
            );
            assert_eq!(
                report.records,
                (1 + THREADS) as u64,
                "round {round}: lost records under concurrent recovery"
            );

            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(".torn");
            let torn =
                std::fs::read_to_string(PathBuf::from(sidecar)).expect("torn sidecar exists");
            assert_eq!(
                torn.lines().count(),
                1,
                "round {round}: torn tail must be repaired exactly once, got: {torn:?}"
            );
        }
    }

#[test]
fn causal_headers_flow_through_the_hash_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let record = append_event(
        root,
        Event {
            kind: AuditKind::ToolCall,
            actor: actor("call-child"),
            tool: Some(ToolInfo {
                name: "mcp_call".to_string(),
                action: String::new(),
                category: "exec".to_string(),
                effective_name: None,
                permission_level: Some(4),
            }),
            decision: Some(Decision {
                outcome: "auto".to_string(),
                reason: None,
            }),
            args: ArgsMeta {
                hash: "aa11".to_string(),
                bytes: 7,
            },
            result: Some(ResultMeta {
                status: "ok".to_string(),
                error_code: None,
                elapsed_ms: 4,
                output_bytes: 9,
                retry_count: 0,
            }),
            objects: Vec::new(),
            causal: CausalMeta {
                parent_session_id: Some("parent-seed".to_string()),
                turn_id: Some("turn-7".to_string()),
                parent_call_id: Some("call-parent:ptc:3".to_string()),
                tool_origin: Some(ToolOrigin::Mcp {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                }),
                frozen_surface_hash: Some("f1".repeat(64)),
                policy_hash: Some("p1".repeat(64)),
                artifact_blobs: vec![BlobRef {
                    hash: "ab".repeat(32),
                    len: 20480,
                }],
                resources: vec![ResourceAudit {
                    op: "network".to_string(),
                    key: "files/grep".to_string(),
                    before_sha: None,
                    after_sha: None,
                }],
                terminal: Some(TerminalState::Succeeded),
            },
        },
    )
    .expect("append with causal headers");
    assert!(record.causal.terminal.is_some());

    let report = verify_ledger(root);
    assert!(report.ok, "causal-rich record must verify: {report:?}");
}

#[test]
fn legacy_records_without_causal_key_still_verify() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let record = append_event(root, event("legacy-call")).expect("append");
    let path = active_path(root);
    let bytes = std::fs::read(&path).expect("read");
    let line = String::from_utf8(bytes).expect("utf8");

    assert!(
        !line.contains("\"causal\""),
        "empty causal must be omitted from canonical JSON: {line}"
    );
    let report = verify_ledger(root);
    assert!(report.ok, "legacy-shaped record must verify: {report:?}");
    assert_eq!(record.seq, 1);
}

#[test]
fn intent_barrier_closes_with_indeterminate_and_recovery_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    append_event(
        root,
        Event {
            kind: AuditKind::ToolIntent,
            actor: actor("call-crash"),
            tool: Some(ToolInfo {
                name: "exec_command".to_string(),
                action: String::new(),
                category: "exec".to_string(),
                effective_name: None,
                permission_level: Some(4),
            }),
            decision: Some(Decision {
                outcome: "auto".to_string(),
                reason: None,
            }),
            args: ArgsMeta {
                hash: "bb22".to_string(),
                bytes: 9,
            },
            result: None,
            objects: Vec::new(),
            causal: CausalMeta::default(),
        },
    )
    .expect("intent barrier");
    let unresolved = find_unresolved_intents(root);
    assert_eq!(unresolved.len(), 1, "crashed intent must be flagged");
    assert_eq!(unresolved[0].actor.call_id, "call-crash");

    mark_indeterminate(
        root,
        actor("call-crash"),
        ToolInfo {
            name: "exec_command".to_string(),
            action: String::new(),
            category: "exec".to_string(),
            effective_name: None,
            permission_level: Some(4),
        },
        ArgsMeta {
            hash: "bb22".to_string(),
            bytes: 9,
        },
        "process killed past cancel grace; side effects unknown",
    )
    .expect("indeterminate terminal");

    mark_indeterminate(
        root,
        actor("call-timeout"),
        ToolInfo {
            name: "mcp_call".to_string(),
            action: String::new(),
            category: "exec".to_string(),
            effective_name: None,
            permission_level: Some(4),
        },
        ArgsMeta {
            hash: "cc33".to_string(),
            bytes: 5,
        },
        "cancel grace elapsed; upstream may still be executing",
    )
    .expect("timeout indeterminate");

    assert!(
        find_unresolved_intents(root).is_empty(),
        "all intents must be closed after recovery writes"
    );
    let report = verify_ledger(root);
    assert!(report.ok, "indeterminate records must verify: {report:?}");
}

#[test]
fn raw_args_plaintext_never_reach_the_ledger() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let secret_args = serde_json::json!({ "cmd": "echo sk-secret-token-42" });
    let canonical = serde_json::to_string(&secret_args).expect("serialize args");
    let hash = format!("sha256:{}", {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(canonical.as_bytes()))
    });
    append_event(
        root,
        Event {
            kind: AuditKind::ToolIntent,
            actor: actor("call-secret"),
            tool: Some(ToolInfo {
                name: "mcp_call".to_string(),
                action: String::new(),
                category: "exec".to_string(),
                effective_name: None,
                permission_level: Some(4),
            }),
            decision: Some(Decision {
                outcome: "auto".to_string(),
                reason: None,
            }),
            args: ArgsMeta {
                hash,
                bytes: canonical.len() as u64,
            },
            result: None,
            objects: Vec::new(),
            causal: CausalMeta::default(),
        },
    )
    .expect("intent with secret args");

    let bytes = std::fs::read(active_path(root)).expect("read ledger");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains("sk-secret-token"),
        "raw args plaintext must never reach the ledger: {text}"
    );
    assert!(text.contains("call-secret"), "hash/ids still present");
}

}
