//! B3 separated environments for Linux sandbox wrappers vs. sandboxed commands.
//!
//! Wrapper processes (`bwrap`, `qaqh-sandbox-exec`) MUST only ever receive
//! [`WrapperEnv`], built strictly from a hardcoded minimal whitelist.
//! Caller-controlled variables only enter [`ChildEnv`], which travels inside
//! the serialized [`crate::SandboxRequest`] and is applied exclusively inside
//! the sandbox immediately before `execvp`.

/// Environment keys that can hijack dynamic loading, shell startup, runtime
/// code injection, or helper dispatch before/around sandbox entry.
const HIJACK_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_DEBUG",
    "LD_ORIGIN_PATH",
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "RUBYOPT",
    "PERL5OPT",
    "QAQH_SANDBOX_EXEC",
];

pub fn is_hijack_key(key: &str) -> bool {
    key.starts_with("LD_") || HIJACK_KEYS.iter().any(|banned| *banned == key)
}

pub fn validate_env_pair(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(format!("invalid sandbox environment variable name: {key:?}"));
    }
    if value.contains('\0') {
        return Err(format!(
            "sandbox environment variable {key:?} contains a NUL byte"
        ));
    }
    Ok(())
}

/// Fixed minimal environment for outer wrapper processes (`bwrap` and
/// `qaqh-sandbox-exec`). Never accepts caller-supplied key/value pairs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperEnv {
    pairs: Vec<(String, String)>,
}

impl WrapperEnv {
    pub fn minimal() -> Self {
        Self {
            pairs: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
        }
    }

    pub fn into_pairs(self) -> Vec<(String, String)> {
        self.pairs
    }
}

/// Environment applied exclusively inside the sandbox immediately prior to
/// `execvp`. Last-writer-wins deduplication; wrapper hijack keys are rejected
/// fail-closed for untrusted layers or stripped when loading raw requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildEnv {
    pairs: Vec<(String, String)>,
}

impl ChildEnv {
    /// Build a validated child environment from ordered pairs (later entries
    /// override earlier ones with the same key). Rejects malformed keys/values
    /// and dynamic-linker / helper-hijack keys.
    pub fn from_pairs(raw: &[(String, String)]) -> Result<Self, String> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (key, value) in raw {
            validate_env_pair(key, value)?;
            if is_hijack_key(key) {
                return Err(format!(
                    "environment variable {key:?} is rejected inside sandbox (B3 hijack guard)"
                ));
            }
            if let Some((_, existing)) = pairs.iter_mut().find(|(k, _)| k == key) {
                existing.clone_from(value);
            } else {
                pairs.push((key.clone(), value.clone()));
            }
        }
        if !pairs.iter().any(|(k, _)| k == "PATH") {
            pairs.push(("PATH".to_owned(), "/usr/bin:/bin".to_owned()));
        }
        Ok(Self { pairs })
    }

    pub fn into_pairs(self) -> Vec<(String, String)> {
        self.pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_env_contains_only_fixed_minimal_path() {
        let pairs = WrapperEnv::minimal().into_pairs();
        assert_eq!(pairs, vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
    }

    #[test]
    fn child_env_rejects_hijack_keys_and_deduplicates_last_writer_wins() {
        for key in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "LD_CUSTOM",
            "BASH_ENV",
            "PROMPT_COMMAND",
            "NODE_OPTIONS",
            "QAQH_SANDBOX_EXEC",
        ] {
            assert!(
                ChildEnv::from_pairs(&[(key.to_owned(), "evil".to_owned())]).is_err(),
                "{key} must be rejected"
            );
        }
        let env = ChildEnv::from_pairs(&[
            ("FOO".to_owned(), "first".to_owned()),
            ("FOO".to_owned(), "second".to_owned()),
        ])
        .expect("valid child env")
        .into_pairs();
        assert!(env.contains(&("FOO".to_owned(), "second".to_owned())));
        assert!(!env.iter().any(|(k, v)| k == "FOO" && v == "first"));
        assert!(env.iter().any(|(k, _)| k == "PATH"));
    }
}
