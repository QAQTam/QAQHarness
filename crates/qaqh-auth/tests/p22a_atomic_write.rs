
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use qaqh_auth::oauth::store::atomic_write_json;

struct OldWriter {
    path: PathBuf,
}

impl OldWriter {
    fn write(&self, text: &str) -> Result<(), String> {
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, text.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&temp, &self.path).map_err(|e| e.to_string())
    }
}

#[test]
fn old_fixed_name_write_can_be_raced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("creds.json");
    let a = OldWriter {
        path: target.clone(),
    };
    let b = OldWriter {
        path: target.clone(),
    };

    assert_eq!(
        a.path.with_extension("json.tmp"),
        b.path.with_extension("json.tmp")
    );

    a.write("{\"k\":\"a\"}").expect("a write");

    b.write("{\"k\":\"b\"}").expect("b write");
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "{\"k\":\"b\"}");
}

#[test]
fn new_atomic_write_never_leaves_torn_or_temp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("creds.json");
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let mut handles = Vec::new();
    for _ in 0..8 {
        let path = target.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..20 {
                let n = COUNTER.fetch_add(1, Ordering::Relaxed);

                let text = format!("{{\"n\":{n},\"pad\":\"{}\"}}", "x".repeat((n % 7) as usize));
                atomic_write_json(&path, &text).expect("atomic write");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("writer thread panicked");
    }

    let final_text = std::fs::read_to_string(&target).expect("final read");
    let parsed: serde_json::Value =
        serde_json::from_str(&final_text).expect("final content must be valid JSON (no torn write)");
    assert!(parsed.get("n").is_some(), "unexpected: {final_text}");

    let leftovers: Vec<String> = std::fs::read_dir(&target.parent().unwrap())
        .expect("read_dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "creds.json")
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件：{leftovers:?}");
}

#[test]
fn new_atomic_write_creates_parent_and_replaces() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path: &Path = &dir.path().join("nested").join("creds.json");
    atomic_write_json(path, "{\"a\":1}").expect("first");
    assert_eq!(std::fs::read_to_string(path).expect("read"), "{\"a\":1}");
    atomic_write_json(path, "{\"a\":2}").expect("replace");
    assert_eq!(std::fs::read_to_string(path).expect("read2"), "{\"a\":2}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "凭据文件必须 0600，实际 {mode:o}");
    }
}
