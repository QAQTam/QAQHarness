
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCategory {

    Read,

    Write,

    Exec,

    Net,
}

impl ToolCategory {

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Exec => "exec",
            Self::Net => "net",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRisk {
    Low,
    Medium,
    High,
}

impl PermissionRisk {
    pub fn consequence(self) -> &'static str {
        match self {
            Self::Low => "Reads data without changing it.",
            Self::Medium => "Changes files inside the current workspace.",
            Self::High => "May affect external resources or execute arbitrary actions.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PermissionLevel {

    ReadOnly = 1,

    WorkspaceWrite = 2,

    SkipPermissions = 3,

    SandboxRun = 4,
}

impl PermissionLevel {

    pub fn from_u8(value: u8) -> Self {
        Self::try_from_u8(value).unwrap_or(Self::ReadOnly)
    }

    pub fn try_from_u8(value: u8) -> Result<Self, String> {
        match value {
            1 => Ok(Self::ReadOnly),
            2 => Ok(Self::WorkspaceWrite),
            3 => Ok(Self::SkipPermissions),
            4 => Ok(Self::SandboxRun),
            other => Err(format!(
                "invalid permission level {other} (must be 1-4: 1=read-only, 2=workspace-write, 3=skip-permissions, 4=sandbox-run)"
            )),
        }
    }

    pub fn from_legacy_u8(value: u8) -> Option<Self> {
        match value {
            1 | 2 => Some(Self::ReadOnly),
            3 => Some(Self::WorkspaceWrite),
            4 => Some(Self::SkipPermissions),
            _ => None,
        }
    }

    pub fn is_valid_u8(value: u8) -> bool {
        (1..=4).contains(&value)
    }

    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::SkipPermissions => "skip-permissions",
            Self::SandboxRun => "sandbox-run",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-Only",
            Self::WorkspaceWrite => "Workspace-Write",
            Self::SkipPermissions => "Skip Permissions",
            Self::SandboxRun => "Sandbox Run",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ReadOnly => {
                "Workspace reads auto-approve. Every mutation (write/exec/net) requires per-call approval."
            }
            Self::WorkspaceWrite => {
                "Auto-approve within the workspace; cross-workspace writes are trusted once per folder. Exec/net require approval."
            }
            Self::SkipPermissions => {
                "Explicit bypass: ordinary tools auto-approve, including exec/net. Sensitive-path guards still ask."
            }
            Self::SandboxRun => {
                "Exec auto-runs inside the enforced sandbox; unauthorized writes are denied by the kernel and reported back. Deny patterns (recursive delete/secrets/download pipes/metadata) and net tools still ask."
            }
        }
    }
}

#[derive(Debug)]
pub enum PermissionDecision {

    AutoApprove,

    AskUser {
        reason: String,
        paths: Vec<PathBuf>,
        category: ToolCategory,
        risk: PermissionRisk,
        consequence: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackend {

    Auto,

    LinuxBubblewrap,

    LinuxLandlockSeccomp,

    ProcessHardening,

    /// Windows MXC ProcessContainer (the only Windows sandbox backend, ADR-0080).
    /// `Auto` resolves to this on Windows.
    WindowsProcessContainer,

    /// macOS Seatbelt (`/usr/bin/sandbox-exec`) backend.
    /// `Auto` resolves to this on macOS.
    MacosSeatbelt,

    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    Deny,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    pub enabled: bool,
    pub backend: SandboxBackend,
    pub writable_roots: Vec<PathBuf>,

    #[serde(default)]
    pub writable_files: Vec<PathBuf>,

    #[serde(default)]
    pub deny_write_paths: Vec<PathBuf>,
    pub network: NetworkPolicy,
    pub max_open_files: Option<u64>,

    #[serde(default)]
    pub redirect: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<PathBuf>,
}

impl SandboxSpec {

    pub fn workspace_write(workspace_root: PathBuf) -> Self {
        Self {
            enabled: true,
            backend: SandboxBackend::Auto,
            writable_roots: vec![workspace_root.clone()],
            writable_files: Vec::new(),
            deny_write_paths: Vec::new(),
            network: NetworkPolicy::Deny,
            max_open_files: Some(1024),
            redirect: false,
            workspace_root: Some(workspace_root.clone()),
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            backend: SandboxBackend::None,
            writable_roots: Vec::new(),
            writable_files: Vec::new(),
            deny_write_paths: Vec::new(),
            network: NetworkPolicy::Allow,
            max_open_files: None,
            redirect: false,
            workspace_root: None,
        }
    }

    pub fn for_permission(
        workspace_root: PathBuf,
        level: PermissionLevel,
        sandbox_enabled: bool,
    ) -> Self {
        Self::for_permission_with_network(workspace_root, level, sandbox_enabled, false)
    }

    pub fn for_permission_with_network(
        workspace_root: PathBuf,
        level: PermissionLevel,
        sandbox_enabled: bool,
        allow_network: bool,
    ) -> Self {
        if !sandbox_enabled {
            return Self::disabled();
        }
        let mut spec = Self::workspace_write(workspace_root);
        if allow_network || level == PermissionLevel::SkipPermissions {
            spec.network = NetworkPolicy::Allow;
        }
        spec
    }

    pub fn with_trusted_roots(mut self, roots: impl IntoIterator<Item = PathBuf>) -> Self {
        if !self.enabled {
            return self;
        }
        for root in roots {
            if !self.writable_roots.contains(&root) {
                self.writable_roots.push(root);
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_permission_level_fails_closed() {
        assert_eq!(PermissionLevel::from_u8(0), PermissionLevel::ReadOnly);
        assert_eq!(PermissionLevel::from_u8(99), PermissionLevel::ReadOnly);
        assert!(PermissionLevel::try_from_u8(0).is_err());
        assert!(PermissionLevel::try_from_u8(5).is_err());

        assert_eq!(PermissionLevel::from_u8(4), PermissionLevel::SandboxRun);
        assert_eq!(
            PermissionLevel::try_from_u8(4),
            Ok(PermissionLevel::SandboxRun)
        );
    }

    #[test]
    fn legacy_values_migrate_to_three_tiers() {
        assert_eq!(
            PermissionLevel::from_legacy_u8(1),
            Some(PermissionLevel::ReadOnly)
        );
        assert_eq!(
            PermissionLevel::from_legacy_u8(2),
            Some(PermissionLevel::ReadOnly)
        );
        assert_eq!(
            PermissionLevel::from_legacy_u8(3),
            Some(PermissionLevel::WorkspaceWrite)
        );
        assert_eq!(
            PermissionLevel::from_legacy_u8(4),
            Some(PermissionLevel::SkipPermissions)
        );
        assert_eq!(PermissionLevel::from_legacy_u8(0), None);
        assert_eq!(PermissionLevel::from_legacy_u8(5), None);
    }

    #[test]
    fn workspace_write_spec_is_network_deny_and_workspace_scoped() {
        let root = PathBuf::from("/tmp/ws");
        let spec = SandboxSpec::workspace_write(root.clone());
        assert_eq!(spec.backend, SandboxBackend::Auto);
        assert_eq!(spec.network, NetworkPolicy::Deny);
        assert_eq!(spec.writable_roots, vec![root.clone()]);
        assert_eq!(spec.max_open_files, Some(1024));

        let disabled_spec =
            SandboxSpec::for_permission(root.clone(), PermissionLevel::WorkspaceWrite, false);
        assert!(!disabled_spec.enabled);
        assert_eq!(disabled_spec.network, NetworkPolicy::Allow);
        assert!(disabled_spec.writable_roots.is_empty());

        let skip_spec =
            SandboxSpec::for_permission(root.clone(), PermissionLevel::SkipPermissions, true);
        assert!(skip_spec.enabled);
        assert_eq!(skip_spec.network, NetworkPolicy::Allow);
        assert_eq!(skip_spec.writable_roots, vec![root.clone()]);

        let write_spec =
            SandboxSpec::for_permission(root.clone(), PermissionLevel::WorkspaceWrite, true);
        assert!(write_spec.enabled);
        assert_eq!(write_spec.network, NetworkPolicy::Deny);

        let trusted = PathBuf::from("/tmp/other-repo");
        let extended = write_spec.with_trusted_roots([trusted.clone(), root.clone()]);
        assert_eq!(extended.writable_roots, vec![root, trusted]);
    }

    #[test]
    fn explicit_allow_network_overrides_default_deny() {
        let root = PathBuf::from("/workspace");
        let denied = SandboxSpec::for_permission_with_network(
            root.clone(),
            PermissionLevel::WorkspaceWrite,
            true,
            false,
        );
        assert_eq!(denied.network, NetworkPolicy::Deny);

        let allowed = SandboxSpec::for_permission_with_network(
            root,
            PermissionLevel::WorkspaceWrite,
            true,
            true,
        );
        assert_eq!(allowed.network, NetworkPolicy::Allow);
    }
}
