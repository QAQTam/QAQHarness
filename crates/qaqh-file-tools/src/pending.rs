
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::RwLock;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(30 * 60);

pub struct PendingApply {
    pub tool_name: String,

    pub args: serde_json::Value,
    pub created_at: Instant,
}

static PENDING: LazyLock<RwLock<HashMap<String, PendingApply>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn store(tool_name: &str, args: &serde_json::Value) -> String {
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = format!(
        "p{:x}{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
        seq
    );
    let mut map = PENDING.write().unwrap_or_else(|e| e.into_inner());
    map.insert(
        id.clone(),
        PendingApply {
            tool_name: tool_name.to_string(),
            args: args.clone(),
            created_at: Instant::now(),
        },
    );
    id
}

pub fn take(id: &str) -> Option<PendingApply> {
    let mut map = PENDING.write().unwrap_or_else(|e| e.into_inner());
    match map.remove(id) {
        Some(p) if p.created_at.elapsed() <= TTL => Some(p),
        Some(_) => None,
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_take_roundtrip() {
        let id = store("edit", &serde_json::json!({"path": "a.rs"}));
        assert!(id.starts_with('p'));
        let p = take(&id).expect("pending exists");
        assert_eq!(p.tool_name, "edit");
        assert_eq!(p.args["path"], "a.rs");

        assert!(take(&id).is_none());
    }

    #[test]
    fn unknown_or_taken_id_is_none() {
        assert!(take("pnonexistent").is_none());
        let id = store("write", &serde_json::json!({}));
        take(&id).unwrap();
        assert!(take(&id).is_none());
    }

    #[test]
    fn expired_pending_is_removed_without_replay() {
        let id = store("apply_patch", &serde_json::json!({"patch": "fixture"}));
        {
            let mut map = PENDING.write().unwrap_or_else(|e| e.into_inner());
            let pending = map.get_mut(&id).expect("pending exists");
            pending.created_at = Instant::now() - TTL - Duration::from_secs(1);
        }
        assert!(take(&id).is_none());
        assert!(take(&id).is_none());
    }
}
