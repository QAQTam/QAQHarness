
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
struct FileEntry {
    op: &'static str,
    line_count: usize,

    hash: Option<String>,
    order: u64,
}

#[derive(Clone, Debug)]
struct LineShift {
    before_line: usize,
    delta: i64,
}

struct CacheEntry {
    path: String,
    hash: String,
    line_count: usize,
}

const MAX_CACHE: usize = 64;
const MAX_SUMMARY_FILES: usize = 20;

#[derive(Default)]
struct Inner {
    entries: HashMap<String, FileEntry>,
    shifts: HashMap<String, Vec<LineShift>>,
    cache: Vec<CacheEntry>,
    last_read_path: Option<String>,
    counter: u64,
}

#[derive(Clone, Default)]
pub struct FileRuntime {
    inner: Arc<Mutex<Inner>>,
}

impl FileRuntime {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn next_order(inner: &mut Inner) -> u64 {
        inner.counter = inner.counter.wrapping_add(1);
        inner.counter
    }

    fn insert(inner: &mut Inner, key: String, op: &'static str, line_count: usize, hash: Option<String>) {
        let order = Self::next_order(inner);
        inner.entries.insert(
            key,
            FileEntry {
                op,
                line_count,
                hash: hash.clone(),
                order,
            },
        );
    }

    fn invalidate_cache(inner: &mut Inner, path: &str) {
        let before = inner.cache.len();
        inner.cache.retain(|e| e.path != path);
        if inner.cache.len() < before {
            log::info!("[CACHE] invalidated: {}", path);
        }
    }

    pub fn record_read(&self, path: &str, content: &str, line_count: usize) {
        let key = ledger_key(path);
        let ledger = ledger_hash(content);
        let hash = hash_content(content);
        let hash_short = short_hash(&hash).to_string();
        let mut inner = self.lock();
        inner.cache.retain(|e| e.path != path);
        if inner.cache.len() >= MAX_CACHE {
            inner.cache.remove(0);
        }
        inner.cache.push(CacheEntry {
            path: path.to_string(),
            hash,
            line_count,
        });
        log::info!(
            "[CACHE] file_read stored: {} (hash={}, {}L)",
            path,
            hash_short,
            line_count
        );
        Self::insert(&mut inner, key.clone(), "read", line_count, Some(ledger));
        inner.shifts.remove(&key);
    }

    pub fn read_cache_check(&self, path: &str, content: &str) -> Option<String> {
        let hash = hash_content(content);
        let mut inner = self.lock();
        let is_consecutive = inner.last_read_path.as_ref().is_some_and(|p| p == path);
        inner.last_read_path = Some(path.to_string());
        if is_consecutive {
            log::info!("[CACHE] file_read consecutive: {} — passing through", path);
            return None;
        }
        for e in inner.cache.iter() {
            if e.path == path {
                if e.hash == hash {
                    log::info!(
                        "[CACHE] file_read hit: {} (hash={})",
                        path,
                        short_hash(&hash)
                    );
                    return Some(
                        serde_json::json!({
                            "timeis": qaqh_config_schema::platform::now_utc8(),
                            "status": "ok",
                            "path": path,
                            "hash": crate::file_shared::content_hash(content),
                            "cache_hash": short_hash(&hash),
                            "total_lines": e.line_count,
                            "unchanged": true,
                            "content": format!("{} unchanged (hash={})", path, short_hash(&hash)),
                        })
                        .to_string(),
                    );
                }
                break;
            }
        }
        None
    }

    pub fn record_write(&self, path: &str, content: &str) {
        let key = ledger_key(path);
        let ledger = ledger_hash(content);
        let mut inner = self.lock();
        Self::invalidate_cache(&mut inner, path);
        let op = if inner.entries.contains_key(&key) {
            "edited"
        } else {
            "created"
        };
        Self::insert(
            &mut inner,
            key.clone(),
            op,
            content.lines().count(),
            Some(ledger),
        );
        inner.shifts.remove(&key);
    }

    pub fn record_edit_with_shifts(&self, path: &str, content: &str, shifts: &[(usize, i64)]) {
        let key = ledger_key(path);
        let ledger = ledger_hash(content);
        let mut inner = self.lock();
        Self::invalidate_cache(&mut inner, path);
        Self::insert(
            &mut inner,
            key.clone(),
            "edited",
            content.lines().count(),
            Some(ledger),
        );
        let list = inner.shifts.entry(key).or_default();
        for (before_line, delta) in shifts {
            if *delta != 0 {
                list.push(LineShift {
                    before_line: *before_line,
                    delta: *delta,
                });
            }
        }
    }

    pub fn correct_line(&self, path: &str, line: usize) -> Option<(usize, i64)> {
        let key = ledger_key(path);
        let inner = self.lock();
        let list = inner.shifts.get(&key)?;
        if list.is_empty() {
            return Some((line, 0));
        }
        let mut delta: i64 = 0;
        for s in list {
            if line >= s.before_line {
                delta += s.delta;
            }
        }
        Some(((line as i64 + delta).max(1) as usize, delta))
    }

    pub fn record_grep(&self, path: &str) {
        let key = ledger_key(path);
        self.lock().shifts.remove(&key);
    }

    pub fn record_delete(&self, path: &str) {
        let key = ledger_key(path);
        let mut inner = self.lock();
        Self::invalidate_cache(&mut inner, path);
        Self::insert(&mut inner, key, "deleted", 0, None);
    }

    pub fn last_hash(&self, path: &str) -> Option<String> {
        let key = ledger_key(path);
        let inner = self.lock();
        inner
            .entries
            .get(&key)
            .and_then(|e| e.hash.clone())
    }

    pub fn summary(&self) -> String {
        let inner = self.lock();
        let s = &inner.entries;
        if s.is_empty() {
            return String::new();
        }
        let mut entries: Vec<(&String, &FileEntry)> = s.iter().collect();
        entries.sort_by_key(|(_, e)| -(e.order as i64));
        let total = entries.len();
        entries.truncate(MAX_SUMMARY_FILES);

        let mut out = String::from("<file_state>\n");
        for (path, e) in &entries {
            let lines = if e.line_count > 0 {
                format!("{}L", e.line_count)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  {:<50} {:>6}  ({})\n",
                path,
                if lines.is_empty() { "—" } else { &lines },
                e.op,
            ));
        }
        if total > MAX_SUMMARY_FILES {
            out.push_str(&format!(
                "  ... ({} more files)\n",
                total - MAX_SUMMARY_FILES
            ));
        }
        out.push_str("</file_state>");
        out
    }
}

fn strip_verbatim(path: &Path) -> String {
    qaqh_config_schema::platform::strip_verbatim(path)
        .to_string_lossy()
        .into_owned()
}

pub fn ledger_key(raw: &str) -> String {
    let raw_path = Path::new(raw);
    if !raw_path.is_absolute() {
        return raw.to_string();
    }
    let normalized =
        qaqh_tool_core::path_util::normalize_lexically(raw_path).to_string_lossy().to_string();
    let path = Path::new(&normalized);
    if let Ok(canon) = std::fs::canonicalize(path) {
        return strip_verbatim(&canon);
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return strip_verbatim(&canon_parent.join(name));
    }
    normalized
}

fn ledger_hash(content: &str) -> String {
    let (lf, _) = crate::file_shared::normalize_newlines(content);
    crate::file_shared::content_hash(&lf)
}

fn short_hash(h: &str) -> &str {
    h.get(..8).unwrap_or(h)
}

fn hash_content(s: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtimes_are_isolated_by_construction() {
        let a = FileRuntime::default();
        let b = FileRuntime::default();
        a.record_read("shared.txt", "alpha\n", 1);
        assert_eq!(a.last_hash("shared.txt"), Some(ledger_hash("alpha\n")));
        assert_eq!(
            b.last_hash("shared.txt"), None,
            "另一份 FileRuntime 不得看到本实例的基线"
        );

        b.record_write("shared.txt", "beta\n");
        assert_eq!(a.last_hash("shared.txt"), Some(ledger_hash("alpha\n")));
        assert_eq!(b.last_hash("shared.txt"), Some(ledger_hash("beta\n")));
    }

    #[test]
    fn read_cache_hits_and_invalidates_per_instance() {
        let rt = FileRuntime::default();
        rt.record_read("c.txt", "v1\n", 1);

        rt.record_read("other.txt", "o\n", 1);
        let hit = rt.read_cache_check("c.txt", "v1\n").expect("cache hit");
        assert!(hit.contains("unchanged"));

        assert!(rt.read_cache_check("c.txt", "v2\n").is_none());

        rt.record_write("c.txt", "v3\n");
        assert!(rt.read_cache_check("c.txt", "v3\n").is_none());

        assert!(rt.read_cache_check("c.txt", "v3\n").is_none());
    }

    #[test]
    fn file_state_key_matches_resolved_key() {

        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("ledger.txt");
        std::fs::write(&file, "hello\n").expect("write file");

        let dotted = format!("{}/./sub/../ledger.txt", dir.path().display());
        let rt = FileRuntime::default();
        rt.record_read(&dotted, "hello\n", 1);

        let resolved = qaqh_tool_core::path_util::normalize_lexically(Path::new(&file))
            .to_string_lossy()
            .to_string();
        assert!(
            Path::new(&resolved).is_absolute(),
            "fixture must resolve to an absolute key, got {resolved}"
        );
        assert_eq!(
            ledger_key(&dotted),
            ledger_key(&resolved),
            "state key must not depend on the path spelling"
        );
        assert_eq!(
            rt.last_hash(&dotted),
            rt.last_hash(&resolved),
            "file_state key must match the resolved key for the same file"
        );
        assert!(
            rt.last_hash(&resolved).is_some(),
            "the read baseline must be visible through the resolved key"
        );
        assert!(
            !ledger_key(&dotted).contains("/./"),
            "key must be normalized: {}",
            ledger_key(&dotted)
        );
    }
}

impl qaqh_tool_core::path_util::FileHashLookup for FileRuntime {
    fn last_hash(&self, path: &str) -> Option<String> {
        FileRuntime::last_hash(self, path)
    }
}
