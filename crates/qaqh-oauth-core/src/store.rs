
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreFailure {
    CreateDir { parent: String, reason: String },
    WriteTemp { temp: String, reason: String },
    Rename { path: String, reason: String },
}

pub fn atomic_write_json(path: &Path, text: &str) -> Result<(), StoreFailure> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| StoreFailure::CreateDir {
        parent: parent.display().to_string(),
        reason: e.to_string(),
    })?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| StoreFailure::WriteTemp {
        temp: path.display().to_string(),
        reason: e.to_string(),
    })?;
    let write = (|| -> std::io::Result<()> {
        restrict_permissions(temp.path());
        std::io::Write::write_all(&mut temp, text.as_bytes())?;
        std::io::Write::flush(&mut temp)?;

        temp.as_file().sync_all()?;
        Ok(())
    })();
    if let Err(e) = write {
        return Err(StoreFailure::WriteTemp {
            temp: temp.path().display().to_string(),
            reason: e.to_string(),
        });
    }
    temp.persist(path)
        .map(|_| ())
        .map_err(|e| StoreFailure::Rename {
            path: path.display().to_string(),
            reason: e.error.to_string(),
        })
}

fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_replace_round_trips_and_leaves_no_temp_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("creds.json");
        atomic_write_json(&path, "{\"a\":1}").expect("first write creates parent");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{\"a\":1}");
        atomic_write_json(&path, "{\"a\":2}").expect("replace existing");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{\"a\":2}");
        assert!(
            !path.with_extension("json.tmp").exists(),
            "temp file must not linger"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "凭据文件必须 0600，实际 {mode:o}");
        }
    }
}
