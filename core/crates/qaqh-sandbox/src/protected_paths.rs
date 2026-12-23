//! B4 single cross-platform source of protected paths (ADR-0075 / ADR-0080).
//!
//! The manifest is a pure constant table compiled on every platform; nothing in
//! this module consults `exists()` to decide whether something is protected.
//! The Windows MXC policy generator consumes [`TOP_LEVEL_PROTECTED`] and
//! [`CREDENTIAL_PROTECTED`] and is responsible for the "direct child of a
//! writable root only" shape and for placeholder creation / fail-closed refusal.

use std::fmt;

use crate::path_policy::{PathPolicyError, VerifiedAbsPath};

/// How a top-level protected entry is expressed in the MXC filesystem policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedKind {
    /// Directory that must stay readable but never writable (`.git`, `.qaqh`).
    /// Missing targets are materialised as empty placeholder directories and
    /// then granted read-only, so protection never depends on prior existence.
    ReadOnlyDir,
    /// Directory that must be denied read+write (`sessions`). Missing targets
    /// get an empty placeholder directory and are still denied.
    DenyDir,
    /// Top-level file or database sidecar that is always denied, existing or
    /// not. Missing files are denied by path (MXC blocks creation of a missing
    /// denied file whose parent exists).
    DenyFile,
}

/// A protected entry that applies directly below every writable root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopLevelProtected {
    pub name: &'static str,
    pub kind: ProtectedKind,
}

/// Top-level protected entries. These literals exist only here (single source).
pub const TOP_LEVEL_PROTECTED: &[TopLevelProtected] = &[
    TopLevelProtected {
        name: ".git",
        kind: ProtectedKind::ReadOnlyDir,
    },
    TopLevelProtected {
        name: ".qaqh",
        kind: ProtectedKind::ReadOnlyDir,
    },
    TopLevelProtected {
        name: "qaqh.db",
        kind: ProtectedKind::DenyFile,
    },
    TopLevelProtected {
        name: "qaqh.db-wal",
        kind: ProtectedKind::DenyFile,
    },
    TopLevelProtected {
        name: "qaqh.db-shm",
        kind: ProtectedKind::DenyFile,
    },
    TopLevelProtected {
        name: "trusted_folders.json",
        kind: ProtectedKind::DenyFile,
    },
    TopLevelProtected {
        name: "workspace-hook-trust-v1.json",
        kind: ProtectedKind::DenyFile,
    },
    TopLevelProtected {
        name: "sessions",
        kind: ProtectedKind::DenyDir,
    },
];

/// Base directory a credential entry is relative to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialBase {
    UserProfile,
    AppData,
    LocalAppData,
    Home,
    XdgConfig,
}

/// A credential/secret directory that must be explicitly denied when reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialProtected {
    pub base: CredentialBase,
    pub relative: &'static [&'static str],
}

/// Credential and browser-profile directories. Never granted read-only or
/// read-write by QAQH; existing targets are explicitly denied on both Windows
/// MXC and Linux bwrap when reachable.
pub const CREDENTIAL_PROTECTED: &[CredentialProtected] = &[
    // Windows entries
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".ssh"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".aws"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".kube"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".docker"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".gnupg"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".azure"],
    },
    CredentialProtected {
        base: CredentialBase::UserProfile,
        relative: &[".config", "gcloud"],
    },
    CredentialProtected {
        base: CredentialBase::AppData,
        relative: &["Microsoft", "Credentials"],
    },
    CredentialProtected {
        base: CredentialBase::AppData,
        relative: &["Microsoft", "Protect"],
    },
    CredentialProtected {
        base: CredentialBase::AppData,
        relative: &["Mozilla", "Firefox", "Profiles"],
    },
    CredentialProtected {
        base: CredentialBase::LocalAppData,
        relative: &["Microsoft", "Credentials"],
    },
    CredentialProtected {
        base: CredentialBase::LocalAppData,
        relative: &["Google", "Chrome", "User Data"],
    },
    CredentialProtected {
        base: CredentialBase::LocalAppData,
        relative: &["Microsoft", "Edge", "User Data"],
    },
    CredentialProtected {
        base: CredentialBase::LocalAppData,
        relative: &["BraveSoftware", "Brave-Browser", "User Data"],
    },
    // Unix / Linux entries (single source, consumed by bwrap overlay protection)
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".ssh"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".aws"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".kube"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".docker"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".gnupg"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".azure"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".netrc"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".git-credentials"],
    },
    CredentialProtected {
        base: CredentialBase::Home,
        relative: &[".mozilla", "firefox"],
    },
    CredentialProtected {
        base: CredentialBase::XdgConfig,
        relative: &["qaqh"],
    },
    CredentialProtected {
        base: CredentialBase::XdgConfig,
        relative: &["gcloud"],
    },
    CredentialProtected {
        base: CredentialBase::XdgConfig,
        relative: &["google-chrome"],
    },
    CredentialProtected {
        base: CredentialBase::XdgConfig,
        relative: &["chromium"],
    },
    CredentialProtected {
        base: CredentialBase::XdgConfig,
        relative: &["BraveSoftware", "Brave-Browser"],
    },
];

/// Platform base directories used to expand [`CREDENTIAL_PROTECTED`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CredentialBases {
    pub user_profile: Option<VerifiedAbsPath>,
    pub app_data: Option<VerifiedAbsPath>,
    pub local_app_data: Option<VerifiedAbsPath>,
    pub home: Option<VerifiedAbsPath>,
    pub xdg_config: Option<VerifiedAbsPath>,
}

/// Failure while deriving protected paths from the cross-platform manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtectedPathError {
    MissingEnvironment(&'static str),
    InvalidBase(&'static str, PathPolicyError),
    InvalidJoin(&'static str, PathPolicyError),
}

impl fmt::Display for ProtectedPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingEnvironment(name) => {
                write!(f, "required host environment variable {name} is missing")
            }
            Self::InvalidBase(name, error) => {
                write!(f, "credential base directory {name} rejected: {error}")
            }
            Self::InvalidJoin(name, error) => {
                write!(f, "protected manifest entry {name} rejected: {error}")
            }
        }
    }
}

impl std::error::Error for ProtectedPathError {}

impl CredentialBases {
    /// Resolve the Windows credential bases from the host process environment.
    ///
    /// All three directories are required: a missing value would silently drop
    /// explicit denies and is rejected instead (fail-closed).
    #[cfg(windows)]
    pub fn from_process_environment() -> Result<Self, ProtectedPathError> {
        let read = |name: &'static str| -> Result<VerifiedAbsPath, ProtectedPathError> {
            let value = std::env::var(name)
                .map_err(|_| ProtectedPathError::MissingEnvironment(name))?;
            VerifiedAbsPath::parse_native(&value)
                .map_err(|error| ProtectedPathError::InvalidBase(name, error))
        };
        Ok(Self {
            user_profile: Some(read("USERPROFILE")?),
            app_data: Some(read("APPDATA")?),
            local_app_data: Some(read("LOCALAPPDATA")?),
            home: None,
            xdg_config: None,
        })
    }

    /// Resolve the Unix credential bases from the host process environment.
    #[cfg(unix)]
    pub fn from_unix_environment() -> Result<Self, ProtectedPathError> {
        let home_raw = std::env::var("HOME")
            .map_err(|_| ProtectedPathError::MissingEnvironment("HOME"))?;
        let home = VerifiedAbsPath::parse_unix(&home_raw)
            .map_err(|error| ProtectedPathError::InvalidBase("HOME", error))?;
        let xdg_config = match std::env::var("XDG_CONFIG_HOME") {
            Ok(raw) if !raw.is_empty() => VerifiedAbsPath::parse_unix(&raw)
                .map_err(|error| ProtectedPathError::InvalidBase("XDG_CONFIG_HOME", error))?,
            _ => home
                .join_component(".config")
                .map_err(|error| ProtectedPathError::InvalidJoin(".config", error))?,
        };
        Ok(Self {
            user_profile: None,
            app_data: None,
            local_app_data: None,
            home: Some(home),
            xdg_config: Some(xdg_config),
        })
    }

    fn base(&self, which: CredentialBase) -> Option<&VerifiedAbsPath> {
        match which {
            CredentialBase::UserProfile => self.user_profile.as_ref(),
            CredentialBase::AppData => self.app_data.as_ref(),
            CredentialBase::LocalAppData => self.local_app_data.as_ref(),
            CredentialBase::Home => self.home.as_ref(),
            CredentialBase::XdgConfig => self.xdg_config.as_ref(),
        }
    }

    /// Expand the credential manifest into verified absolute paths. Bases that
    /// are absent from this value are skipped; the Windows policy generator
    /// always builds this from `from_process_environment` (all bases present).
    pub fn credential_paths(&self) -> Result<Vec<VerifiedAbsPath>, ProtectedPathError> {
        let mut out = Vec::with_capacity(CREDENTIAL_PROTECTED.len());
        for entry in CREDENTIAL_PROTECTED {
            let Some(base) = self.base(entry.base) else {
                continue;
            };
            let mut path = base.clone();
            for component in entry.relative {
                let label = entry.relative.last().copied().unwrap_or("credential");
                path = path
                    .join_component(component)
                    .map_err(|error| ProtectedPathError::InvalidJoin(label, error))?;
            }
            out.push(path);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
