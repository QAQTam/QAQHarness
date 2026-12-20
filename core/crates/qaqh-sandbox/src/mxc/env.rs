//! Explicit sandbox environment construction (B3).
//!
//! MXC is always handed `environment: Some(entries)` with
//! `inherit_default_environment: Some(false)`. Keys are de-duplicated
//! case-insensitively with last-writer-wins, matching Windows environment
//! semantics, and process-hijack variables named by ADR-0080 B3 are rejected.

use std::path::Path;

use crate::path_policy::VerifiedAbsPath;

use super::error::MxcError;

/// Validated, case-insensitively de-duplicated environment entries in
/// insertion order (a later duplicate replaces the earlier key/value pair).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SandboxEnvironment {
    entries: Vec<(String, String)>,
}

impl SandboxEnvironment {
    /// Build from explicit `(key, value)` pairs. Later pairs win on a
    /// case-insensitive key collision (including the key's spelling).
    pub fn from_pairs<I, K, V>(pairs: I) -> Result<Self, MxcError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut env = Self::default();
        for (key, value) in pairs {
            env.set(key, value)?;
        }
        Ok(env)
    }

    /// Insert or overwrite one entry (case-insensitive key match, last wins).
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) -> Result<(), MxcError> {
        let key = key.into();
        let value = value.into();
        validate_key(&key)?;
        if value.contains('\0') {
            return Err(MxcError::environment_invalid(
                "environment value must not contain NUL",
            ));
        }
        if is_forbidden_key(&key) {
            return Err(MxcError::environment_invalid(format!(
                "environment variable {key} is not allowed inside the sandbox"
            )));
        }
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&key))
        {
            *existing = (key, value);
        } else {
            self.entries.push((key, value));
        }
        Ok(())
    }

    /// Builder form of [`SandboxEnvironment::set`].
    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Result<Self, MxcError> {
        self.set(key, value)?;
        Ok(self)
    }

    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// Case-insensitive lookup (Windows environment key semantics).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Minimal explicit environment for MXC ProcessContainer.
    ///
    /// Creates the scratch layout `<scratch>/{tmp,home,appdata,localappdata}`
    /// and points TEMP/TMP, USERPROFILE/HOME, APPDATA and LOCALAPPDATA at it.
    /// SYSTEMROOT comes from the host and is required (fail-closed: no invented
    /// fallback). PATH contains only Windows system directories; callers may
    /// extend it explicitly with toolchain directories they also grant
    /// read-only. The caller must add `scratch` itself as a writable root
    /// (`MxcRunRequest::with_scratch`).
    pub fn windows_default(scratch: &Path) -> Result<Self, MxcError> {
        let scratch_verified = VerifiedAbsPath::from_path_native(scratch)
            .map_err(|error| MxcError::environment_invalid(format!("scratch path rejected: {error}")))?;
        let scratch = scratch_verified.as_path();
        for sub in ["", "tmp", "home", "appdata", "localappdata"] {
            let dir = if sub.is_empty() {
                scratch.to_path_buf()
            } else {
                scratch.join(sub)
            };
            std::fs::create_dir_all(&dir).map_err(|error| {
                MxcError::environment_invalid(format!(
                    "creating sandbox scratch directory failed: {error}"
                ))
            })?;
        }
        let system_root = std::env::var("SystemRoot")
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                MxcError::environment_invalid("host SystemRoot is missing; cannot build environment")
            })?;
        let system_root = system_root.trim_end_matches('\\').to_owned();
        let cmd = format!("{system_root}\\System32\\cmd.exe");
        let path = [
            format!("{system_root}\\system32"),
            system_root.clone(),
            format!("{system_root}\\System32\\Wbem"),
            format!("{system_root}\\System32\\WindowsPowerShell\\v1.0\\"),
            format!("{system_root}\\System32\\OpenSSH\\"),
        ]
        .join(";");
        let join = |sub: &str| scratch.join(sub).to_string_lossy().into_owned();
        Self::from_pairs([
            ("SystemRoot", system_root),
            ("LOCALAPPDATA", join("localappdata")),
            ("APPDATA", join("appdata")),
            ("USERPROFILE", join("home")),
            ("HOME", join("home")),
            ("TEMP", join("tmp")),
            ("TMP", join("tmp")),
            ("ComSpec", cmd),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".to_owned()),
            ("PATH", path),
            ("OS", "Windows_NT".to_owned()),
        ])
    }
}

fn validate_key(key: &str) -> Result<(), MxcError> {
    if key.is_empty() {
        return Err(MxcError::environment_invalid(
            "environment variable name must not be empty",
        ));
    }
    if key.contains('=') || key.contains('\0') {
        return Err(MxcError::environment_invalid(
            "environment variable name must not contain `=` or NUL",
        ));
    }
    if key.chars().any(|c| (c as u32) < 0x20) {
        return Err(MxcError::environment_invalid(
            "environment variable name must not contain control characters",
        ));
    }
    Ok(())
}

fn is_forbidden_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper == "QAQH_SANDBOX_EXEC"
        || upper == "NODE_OPTIONS"
        || upper == "BASH_ENV"
        || upper == "ENV"
        || upper == "LD_PRELOAD"
        || upper == "LD_LIBRARY_PATH"
        || upper.starts_with("LD_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_last_writer_wins() {
        let env = SandboxEnvironment::from_pairs([
            ("Path", "first"),
            ("TEMP", "a"),
            ("PATH", "second"),
            ("path", "third"),
        ])
        .expect("env");
        assert_eq!(env.entries().len(), 2);
        assert_eq!(env.get("PATH"), Some("third"));
        assert_eq!(env.get("temp"), Some("a"));
        assert!(!env.entries().iter().any(|(key, _)| key == "Path"));
    }

    #[test]
    fn forbidden_and_malformed_entries_are_rejected() {
        assert!(SandboxEnvironment::from_pairs([("NODE_OPTIONS", "--require x")]).is_err());
        assert!(SandboxEnvironment::from_pairs([("QAQH_SANDBOX_EXEC", "x")]).is_err());
        assert!(SandboxEnvironment::from_pairs([("LD_PRELOAD", "x")]).is_err());
        assert!(SandboxEnvironment::from_pairs([("A=B", "x")]).is_err());
        assert!(SandboxEnvironment::from_pairs([("", "x")]).is_err());
        assert!(SandboxEnvironment::from_pairs([("OK", "a\0b")]).is_err());
    }

    #[test]
    fn windows_default_is_explicit_and_complete() {
        let base = tempfile::tempdir().expect("tempdir");
        let scratch = base.path().join("scratch");
        let env = SandboxEnvironment::windows_default(&scratch).expect("default env");
        for key in [
            "SystemRoot",
            "LOCALAPPDATA",
            "APPDATA",
            "USERPROFILE",
            "HOME",
            "TEMP",
            "TMP",
            "ComSpec",
            "PATHEXT",
            "PATH",
        ] {
            assert!(env.contains_key(key), "missing {key}");
        }
        assert!(env.get("TEMP").expect("TEMP").contains("scratch"));
        assert!(scratch.join("tmp").is_dir());
        assert!(scratch.join("home").is_dir());
        assert!(!env.contains_key("QAQH_SANDBOX_EXEC"));
    }
}
