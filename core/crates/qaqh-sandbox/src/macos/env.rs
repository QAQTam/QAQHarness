//! B3 separated environments for macOS Seatbelt wrapper vs. sandboxed commands.
//!
//! Blocks both Linux `LD_*` and macOS `DYLD_*` dynamic-linker injection keys
//! as well as shell/runtime startup hooks.

const HIJACK_KEYS: &[&str] = &[
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "DYLD_FALLBACK_FRAMEWORK_PATH",
    "DYLD_IMAGE_SUFFIX",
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
    key.starts_with("DYLD_")
        || key.starts_with("LD_")
        || HIJACK_KEYS.iter().any(|banned| *banned == key)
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

/// Fixed minimal environment for probe/helper invocations of `sandbox-exec`.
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

/// Validated environment passed to the sandboxed child process.
/// Rejects `DYLD_*`, `LD_*`, and shell/runtime hijack keys fail-closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildEnv {
    pairs: Vec<(String, String)>,
}

impl ChildEnv {
    pub fn from_pairs(raw: &[(String, String)]) -> Result<Self, String> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (key, value) in raw {
            validate_env_pair(key, value)?;
            if is_hijack_key(key) {
                return Err(format!(
                    "environment variable {key:?} is rejected inside macOS sandbox (B3 hijack guard)"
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
    fn wrapper_env_is_minimal() {
        assert_eq!(
            WrapperEnv::minimal().into_pairs(),
            vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]
        );
    }

    #[test]
    fn child_env_rejects_dyld_and_ld_hijack_keys() {
        for key in [
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "DYLD_CUSTOM",
            "LD_PRELOAD",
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
            ("FOO".to_owned(), "one".to_owned()),
            ("FOO".to_owned(), "two".to_owned()),
        ])
        .expect("valid child env")
        .into_pairs();
        assert!(env.contains(&("FOO".to_owned(), "two".to_owned())));
        assert!(!env.iter().any(|(k, v)| k == "FOO" && v == "one"));
        assert!(env.iter().any(|(k, _)| k == "PATH"));
    }
}
