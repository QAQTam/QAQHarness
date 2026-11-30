
use std::io;
use std::path::{Path, PathBuf};

pub fn data_root() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("win-sbx")
}

pub fn workspace_key(root: &Path) -> String {
    let norm = crate::win::nt::normalize(&root.display().to_string())
        .unwrap_or_else(|_| root.display().to_string().to_lowercase());
    norm.as_bytes().iter().map(|b| format!("{b:02X}")).collect()
}

pub fn ledger_path(root: &Path) -> PathBuf {
    data_root()
        .join("ledgers")
        .join(format!("{}.jsonl", workspace_key(root)))
}

pub fn journal_path(root: &Path) -> PathBuf {
    data_root()
        .join("journals")
        .join(format!("{}.jsonl", workspace_key(root)))
}

pub fn load_or_create_sid(root: &Path) -> io::Result<(Vec<u8>, bool)> {
    let (id, _) = load_or_create_identity(root, crate::win::policy::IsolationKind::Token)?;
    Ok((id.sid, id.created))
}

pub struct Identity {
    pub sid: Vec<u8>,
    pub sid_text: String,

    pub ac_name: Option<String>,
    pub created: bool,
}

pub fn load_or_create_identity(
    root: &Path,
    isolation: crate::win::policy::IsolationKind,
) -> io::Result<(Identity, bool)> {
    let file = data_root()
        .join("sids")
        .join(format!("{}.json", workspace_key(root)));
    let want_kind = match isolation {
        crate::win::policy::IsolationKind::Token => "token",
        crate::win::policy::IsolationKind::AppContainer => "appcontainer",
    };
    if let Ok(text) = std::fs::read_to_string(&file) {
        if let Some(v) = serde_json::from_str::<serde_json::Value>(&text).ok() {
            let sid_text = v.get("sid").and_then(|s| s.as_str()).map(String::from);
            let kind = v
                .get("isolation")
                .and_then(|s| s.as_str())
                .unwrap_or("token");
            let ac_name = v.get("ac_name").and_then(|s| s.as_str()).map(String::from);
            if kind == want_kind
                && ac_name.is_some() == (isolation == crate::win::policy::IsolationKind::AppContainer)
            {
                if let Some(sid_text) = sid_text {
                    if let Ok(sid) = crate::win::sid::parse_sid(&sid_text) {
                        return Ok((
                            Identity {
                                sid,
                                sid_text,
                                ac_name,
                                created: false,
                            },
                            false,
                        ));
                    }
                }
            }
        }
    }
    let (sid, sid_text, ac_name) = match isolation {
        crate::win::policy::IsolationKind::Token => {
            let sid = crate::win::sid::capability_sid().map_err(io::Error::other)?;
            let text = crate::win::sid::sid_to_string(&sid);
            (sid, text, None)
        }
        crate::win::policy::IsolationKind::AppContainer => {
            let name = crate::win::appcontainer::container_name(&workspace_key(root));
            let profile = crate::win::appcontainer::ensure_profile(&name)
                .map_err(|e| io::Error::other(format!("appcontainer profile: {e}")))?;
            (profile.sid, profile.sid_text, Some(profile.name))
        }
    };
    let record = serde_json::json!({
        "sid": sid_text,
        "isolation": want_kind,
        "ac_name": ac_name,
        "workspace": root.display().to_string(),
        "created_ms": crate::win::events::now_millis(),
    });
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, record.to_string())?;
    Ok((
        Identity {
            sid,
            sid_text,
            ac_name,
            created: true,
        },
        true,
    ))
}

pub fn read_identity(root: &Path) -> io::Result<Option<Identity>> {
    let file = data_root()
        .join("sids")
        .join(format!("{}.json", workspace_key(root)));
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Ok(None);
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(None);
    };
    let Some(sid_text) = v.get("sid").and_then(|s| s.as_str()).map(String::from) else {
        return Ok(None);
    };
    let ac_name = v.get("ac_name").and_then(|s| s.as_str()).map(String::from);
    let Ok(sid) = crate::win::sid::parse_sid(&sid_text) else {
        return Ok(None);
    };
    Ok(Some(Identity {
        sid,
        sid_text,
        ac_name,
        created: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_stable_and_distinct() {
        let a = workspace_key(Path::new("E:\\Repo\\A"));
        let a2 = workspace_key(Path::new("E:\\repo\\a\\"));
        assert_eq!(a, a2, "大小写/尾分隔符不敏感");
        assert_ne!(a, workspace_key(Path::new("E:\\Repo\\B")));
    }

    #[test]
    fn sid_persist_roundtrip() {

        let ws = std::env::temp_dir().join(format!(
            "sbx-sidstore-probe-{}-{}",
            std::process::id(),
            crate::win::events::now_millis()
        ));
        std::fs::create_dir_all(&ws).unwrap();
        let (sid1, created1) = load_or_create_sid(&ws).unwrap();
        let (sid2, created2) = load_or_create_sid(&ws).unwrap();
        assert_eq!(sid1, sid2);
        assert!(created1 && !created2, "首次应创建,复用应命中存储");

        let _ = std::fs::remove_file(
            data_root()
                .join("sids")
                .join(format!("{}.json", workspace_key(&ws))),
        );
        let _ = std::fs::remove_dir_all(&ws);
    }
}
