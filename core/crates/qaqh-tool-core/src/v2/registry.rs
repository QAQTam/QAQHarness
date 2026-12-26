
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::spec::{ErasedAsyncTool, ToolSpec};
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDiagnostic {
    pub severity: DiagnosticSeverity,

    pub code: String,
    pub message: String,

    pub tool: Option<String>,
}

pub struct RegistrySnapshot {
    tools: BTreeMap<String, Arc<ErasedAsyncTool>>,

    fingerprint: [u8; 32],
}

impl RegistrySnapshot {

    pub fn get(&self, name: &str) -> Option<Arc<ErasedAsyncTool>> {
        self.tools.get(name).cloned()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.tools.keys().map(String::as_str)
    }

    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> + '_ {
        self.tools.values().map(|tool| tool.spec())
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
}

#[derive(Clone)]
pub struct NativeToolRegistry {
    snapshot: Arc<RegistrySnapshot>,
}

impl NativeToolRegistry {

    pub fn build(tools: Vec<ErasedAsyncTool>) -> Result<Self, ToolFailure> {
        let mut map = BTreeMap::new();
        for tool in tools {
            let name = tool.spec().name.as_str().to_owned();
            if map.contains_key(&name) {
                return Err(ToolFailure::new(
                    ErrorStage::Registry,
                    ToolErrorCode::registry_duplicate(),
                    ErrorDetail::PolicyDenied {
                        reason: format!("duplicate native tool registration: {name}"),
                    },
                ));
            }
            map.insert(name, Arc::new(tool));
        }
        let mut canonical = String::new();
        for (name, tool) in &map {
            let spec = tool.spec();
            canonical.push_str(&format!(
                "{name}\u{1f}{}\u{1f}{}\u{1e}",
                spec.domain_name(),
                spec.description,
            ));
        }
        let fingerprint = qaqh_config_schema::sha256_bytes(canonical.as_bytes());
        Ok(Self {
            snapshot: Arc::new(RegistrySnapshot {
                tools: map,
                fingerprint,
            }),
        })
    }

    pub fn snapshot(&self) -> &Arc<RegistrySnapshot> {
        &self.snapshot
    }

    pub fn is_ptc_wrapped(&self, name: &str) -> bool {
        self.snapshot
            .tools
            .get(name)
            .is_some_and(|tool| tool.mode_membership().ptc_wrapped)
    }

    pub fn ptc_wrapped_names(&self) -> Vec<String> {
        self.snapshot
            .tools
            .iter()
            .filter(|(_, tool)| tool.mode_membership().ptc_wrapped)
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn standard_direct_names(&self) -> Vec<String> {
        self.snapshot
            .tools
            .iter()
            .filter(|(_, tool)| tool.mode_membership().standard_direct)
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn preset_names(&self, mode: &str) -> Option<Vec<String>> {
        if !matches!(
            mode,
            crate::tool_mode::MINIMAL | crate::tool_mode::MINIMAL_B | crate::tool_mode::MINIMAL_C
        ) {
            return None;
        }
        Some(
            self.snapshot
                .tools
                .iter()
                .filter(|(_, tool)| tool.mode_membership().matches_preset(mode))
                .map(|(name, _)| name.clone())
                .collect(),
        )
    }

    pub fn is_auto_approve(&self, name: &str) -> bool {
        self.snapshot
            .tools
            .get(name)
            .is_some_and(|tool| tool.auto_approve())
    }

    pub fn tool_resources(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<super::scope::ResourceScope> {
        self.snapshot.tools.get(name).map(|tool| tool.resources(args))
    }

    pub fn tool_permission_category(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<crate::permission::ToolCategory> {
        self.snapshot
            .tools
            .get(name)
            .map(|tool| tool.permission_category(args))
    }

    pub fn tool_defs(&self) -> Vec<crate::ToolDef> {
        self.snapshot
            .tools
            .values()
            .map(|tool| {
                let spec = tool.spec();
                crate::ToolDef {
                    call_type: "function".into(),
                    function: crate::ToolFunction {
                        name: spec.name.as_str().to_owned(),
                        description: spec.description.clone(),
                        parameters: tool.input_schema().clone(),
                    },
                }
            })
            .collect()
    }

    pub fn category_of(&self, name: &str) -> Option<crate::permission::ToolCategory> {
        self.snapshot
            .tools
            .get(name)
            .map(|tool| tool.spec().category)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveToolPolicy {

    pub allowed: Option<Vec<String>>,
}

impl EffectiveToolPolicy {

    pub fn allow_all() -> Self {
        Self { allowed: None }
    }

    pub fn allow_list(names: Vec<String>) -> Self {
        Self {
            allowed: Some(names),
        }
    }

    pub fn freeze(&self, registry: &NativeToolRegistry) -> FrozenToolSurface {
        let snapshot = registry.snapshot();
        let mut resolved = BTreeSet::new();
        let mut diagnostics = Vec::new();
        match &self.allowed {
            None => {
                resolved.extend(snapshot.names().map(str::to_owned));
            }
            Some(allowlist) => {
                for raw in allowlist {
                    if snapshot.get(raw).is_some() {
                        resolved.insert(raw.clone());
                    } else {
                        diagnostics.push(PolicyDiagnostic {
                            severity: DiagnosticSeverity::Error,
                            code: "unknown_tool_in_allowlist".to_string(),
                            message: format!(
                                "allowlist entry '{raw}' matches no native tool; it is \
                                 excluded (fail-closed, never allow-all fallback)"
                            ),
                            tool: Some(raw.clone()),
                        });
                    }
                }
            }
        }
        let policy_fingerprint = qaqh_config_schema::sha256_bytes(format!("{:?}", self.allowed).as_bytes());
        let mut surface_canonical = format!(
            "surface\u{1f}{}\u{1f}policy\u{1f}{}\u{1f}resolved\u{1f}",
            hex::encode(snapshot.fingerprint()),
            hex::encode(policy_fingerprint),
        );
        for name in &resolved {
            surface_canonical.push_str(name);
            surface_canonical.push('\u{1e}');
        }
        let frozen_surface_hash = qaqh_config_schema::sha256_bytes(surface_canonical.as_bytes());
        FrozenToolSurface {
            snapshot: Arc::clone(snapshot),
            resolved,
            frozen_surface_hash,
            policy_hash: policy_fingerprint,
            diagnostics,
        }
    }
}

pub struct FrozenToolSurface {
    snapshot: Arc<RegistrySnapshot>,
    resolved: BTreeSet<String>,
    frozen_surface_hash: [u8; 32],
    policy_hash: [u8; 32],
    diagnostics: Vec<PolicyDiagnostic>,
}

impl FrozenToolSurface {

    pub fn is_allowed(&self, name: &str) -> bool {
        self.resolved.contains(name)
    }

    pub fn tool_names(&self) -> impl Iterator<Item = &str> + '_ {
        self.resolved.iter().map(String::as_str)
    }

    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> + '_ {
        self.snapshot
            .specs()
            .filter(|spec| self.resolved.contains(spec.name.as_str()))
    }

    pub fn frozen_surface_hash(&self) -> [u8; 32] {
        self.frozen_surface_hash
    }

    pub fn policy_hash(&self) -> [u8; 32] {
        self.policy_hash
    }

    pub fn diagnostics(&self) -> &[PolicyDiagnostic] {
        &self.diagnostics
    }

    pub fn len(&self) -> usize {
        self.resolved.len()
    }

    pub fn is_empty(&self) -> bool {
        self.resolved.is_empty()
    }
}

impl ToolSpec {

    pub fn domain_name(&self) -> &'static str {
        let domain = &self.domain;
        match domain {
            super::spec::ToolDomain::File => "file",
            super::spec::ToolDomain::Search => "search",
            super::spec::ToolDomain::Process => "process",
            super::spec::ToolDomain::Worktree => "worktree",
            super::spec::ToolDomain::Subagent => "subagent",
            super::spec::ToolDomain::TaskBoard => "task_board",
            super::spec::ToolDomain::Goal => "goal",
            super::spec::ToolDomain::Todo => "todo",
            super::spec::ToolDomain::Interaction => "interaction",
            super::spec::ToolDomain::Web => "web",
            super::spec::ToolDomain::Skill => "skill",
            super::spec::ToolDomain::Visualization => "visualization",
            super::spec::ToolDomain::Mcp => "mcp",
            super::spec::ToolDomain::ControlPlane => "control_plane",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_registry(names: &[&str]) -> NativeToolRegistry {
        let tools = names
            .iter()
            .map(|name| super::super::spec::tests::stub_tool_named(name))
            .collect();
        NativeToolRegistry::build(tools).expect("stub registry must build")
    }

    #[test]
    fn duplicate_registration_fails_closed() {
        let dup = vec![
            super::super::spec::tests::stub_tool_named("alpha"),
            super::super::spec::tests::stub_tool_named("alpha"),
        ];
        let error = match NativeToolRegistry::build(dup) {
            Err(error) => error,
            Ok(_) => panic!("duplicate registration must fail"),
        };
        assert_eq!(error.stage, ErrorStage::Registry);
        assert_eq!(error.code.as_str(), "registry_duplicate");
    }

    #[test]
    fn allow_all_resolves_every_native_tool() {
        let registry = sample_registry(&["alpha", "beta"]);
        let surface = EffectiveToolPolicy::allow_all().freeze(&registry);
        assert_eq!(surface.len(), 2);
        assert!(surface.is_allowed("alpha") && surface.is_allowed("beta"));
        assert!(surface.diagnostics().is_empty());
    }

    #[test]
    fn unknown_allowlist_entry_is_excluded_with_diagnostic() {
        let registry = sample_registry(&["alpha", "beta"]);
        let surface = EffectiveToolPolicy::allow_list(vec![
            "alpha".to_string(),
            "todo".to_string(),
        ])
        .freeze(&registry);
        assert!(surface.is_allowed("alpha"));
        assert!(!surface.is_allowed("todo"), "unknown name must not pass");
        assert!(!surface.is_allowed("beta"), "unlisted native must not pass");
        let diagnostics = surface.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].severity, DiagnosticSeverity::Error);
        assert_eq!(diagnostics[0].tool.as_deref(), Some("todo"));
    }

    #[test]
    fn fully_unknown_allowlist_yields_empty_surface_never_allow_all() {
        let registry = sample_registry(&["alpha", "beta"]);
        let surface = EffectiveToolPolicy::allow_list(vec![
            "ghost_one".to_string(),
            "ghost_two".to_string(),
        ])
        .freeze(&registry);
        assert!(
            surface.is_empty(),
            "all-unknown allowlist must produce an empty surface"
        );
        assert_eq!(surface.diagnostics().len(), 2);

        assert!(!surface.is_allowed("alpha"));
        assert!(!surface.is_allowed("beta"));
    }

    #[test]
    fn freeze_is_immutable_and_hashes_are_deterministic() {
        let registry = sample_registry(&["alpha", "beta"]);
        let policy = EffectiveToolPolicy::allow_list(vec!["alpha".to_string()]);
        let a = policy.freeze(&registry);
        let b = policy.freeze(&registry);
        assert_eq!(a.frozen_surface_hash(), b.frozen_surface_hash());
        assert_eq!(a.policy_hash(), b.policy_hash());

        let other = EffectiveToolPolicy::allow_list(vec!["beta".to_string()]);
        let c = other.freeze(&registry);
        assert_ne!(a.frozen_surface_hash(), c.frozen_surface_hash());
        assert_ne!(a.policy_hash(), c.policy_hash());
    }
}
