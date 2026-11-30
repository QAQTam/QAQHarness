
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

fn slot() -> &'static RwLock<BTreeMap<String, String>> {
    static OVERLAY: OnceLock<RwLock<BTreeMap<String, String>>> = OnceLock::new();
    OVERLAY.get_or_init(|| RwLock::new(BTreeMap::new()))
}

pub fn apply(env: &BTreeMap<String, String>) {
    let mut slot = slot().write().unwrap_or_else(|e| e.into_inner());
    *slot = env.clone();
}

pub fn snapshot() -> Vec<(String, String)> {
    slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

#[cfg(test)]
pub(crate) fn test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_replaces_whole_map_and_snapshot_is_sorted() {
        let _guard = test_lock().lock().unwrap_or_else(|e| e.into_inner());
        apply(&BTreeMap::from([
            ("B".to_string(), "2".to_string()),
            ("A".to_string(), "1".to_string()),
        ]));
        assert_eq!(
            snapshot(),
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "2".to_string())
            ]
        );

        apply(&BTreeMap::from([("C".to_string(), "3".to_string())]));
        assert_eq!(snapshot(), vec![("C".to_string(), "3".to_string())]);
        apply(&BTreeMap::new());
        assert!(snapshot().is_empty());
    }
}
