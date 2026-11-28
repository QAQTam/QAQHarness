//! 首回合冻结 Native 工具面 + 严格 Fail-Closed 策略格（ADR-0049 §决策五·8）。
//!
//! - [`NativeToolRegistry`]：权威 Native 注册表（不可变 `Arc<RegistrySnapshot>`）；
//! - [`EffectiveToolPolicy::freeze`]：一次执行产出不可变
//!   [`FrozenToolSurface`]（带 `frozen_surface_hash` 与 `policy_hash`），
//!   后续不可原地修改；
//! - **严格 Fail-Closed**：自定义白名单中出现未匹配/旧工具名绝不回退全放行，
//!   严格不放行并产出结构化 [`PolicyDiagnostic`]；全未匹配返回空工具集。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sha2::Digest;

use super::spec::{ErasedAsyncTool, ToolSpec};
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

/// 诊断级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

/// 结构化策略诊断（Fail-Closed 的唯一补偿通道：报得出、查得到）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDiagnostic {
    pub severity: DiagnosticSeverity,
    /// 稳定机器码（`unknown_tool_in_allowlist` 等）。
    pub code: String,
    pub message: String,
    /// 相关工具名（全局面诊断为 `None`）。
    pub tool: Option<String>,
}

/// 不可变注册快照：名称 → 擦除工具。
pub struct RegistrySnapshot {
    tools: BTreeMap<String, Arc<ErasedAsyncTool>>,
    /// 快照指纹（全部 spec 的规范序列化 sha256）。
    fingerprint: [u8; 32],
}

impl RegistrySnapshot {
    /// 按名查找。
    pub fn get(&self, name: &str) -> Option<Arc<ErasedAsyncTool>> {
        self.tools.get(name).cloned()
    }

    /// 全部工具名（声明序无关，字典序稳定）。
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.tools.keys().map(String::as_str)
    }

    /// 全部 spec 视图。
    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> + '_ {
        self.tools.values().map(|tool| tool.spec())
    }

    /// 快照指纹。
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
}

/// 权威 Native 工具注册表（不可变；构建期即校验）。
#[derive(Clone)]
pub struct NativeToolRegistry {
    snapshot: Arc<RegistrySnapshot>,
}

impl NativeToolRegistry {
    /// 构建并校验：重名即 `Registry / registry_duplicate` Fail-Closed。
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
                "{name}\u{1f}{}\u{1f}{}\u{1f}{}\u{1e}",
                spec.domain_name(),
                spec.description,
                spec.routing_hint.as_deref().unwrap_or(""),
            ));
        }
        let fingerprint = sha2::Sha256::digest(canonical.as_bytes()).into();
        Ok(Self {
            snapshot: Arc::new(RegistrySnapshot {
                tools: map,
                fingerprint,
            }),
        })
    }

    /// 不可变快照。
    pub fn snapshot(&self) -> &Arc<RegistrySnapshot> {
        &self.snapshot
    }

    /// P4-4：模型面 defs 单源投影（spec + Args 生成 schema；取代 v1 `all_defs`）。
    pub fn tool_defs(&self) -> Vec<qaqh_types::ToolDef> {
        self.snapshot
            .tools
            .values()
            .map(|tool| {
                let spec = tool.spec();
                qaqh_types::ToolDef {
                    call_type: "function".into(),
                    function: qaqh_types::ToolFunction {
                        name: spec.name.as_str().to_owned(),
                        description: spec.description.clone(),
                        parameters: tool.input_schema().clone(),
                    },
                }
            })
            .collect()
    }

    /// 按名查权限类别（权限决策单一事实源）。
    pub fn category_of(&self, name: &str) -> Option<crate::permission::ToolCategory> {
        self.snapshot
            .tools
            .get(name)
            .map(|tool| tool.spec().category)
    }
}

/// 会话工具面策略（None = 权威全量；Some = 自定义白名单）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveToolPolicy {
    /// `None`：放行权威全量；`Some`：仅放行匹配到的白名单项（Fail-Closed）。
    pub allowed: Option<Vec<String>>,
}

impl EffectiveToolPolicy {
    /// 全量策略。
    pub fn allow_all() -> Self {
        Self { allowed: None }
    }

    /// 白名单策略。
    pub fn allow_list(names: Vec<String>) -> Self {
        Self {
            allowed: Some(names),
        }
    }

    /// 冻结求解：产出不可变 [`FrozenToolSurface`]。
    ///
    /// 严格 Fail-Closed：
    /// - 白名单项与权威列表完全未匹配 → 该项被**排除**并产出 `Error` 级诊断；
    /// - 全部白名单项未匹配 → 返回**空工具集** + 诊断，绝不回退全放行
    ///   （修复 v1 `set_allowed` 的 Fail-Open 缺陷，ADR-0049 背景 §2）。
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
        let policy_fingerprint = sha2::Sha256::digest(format!("{:?}", self.allowed).as_bytes())
            .into();
        let mut surface_canonical = format!(
            "surface\u{1f}{}\u{1f}policy\u{1f}{}\u{1f}resolved\u{1f}",
            hex::encode(snapshot.fingerprint()),
            hex::encode(policy_fingerprint),
        );
        for name in &resolved {
            surface_canonical.push_str(name);
            surface_canonical.push('\u{1e}');
        }
        let frozen_surface_hash = sha2::Sha256::digest(surface_canonical.as_bytes()).into();
        FrozenToolSurface {
            snapshot: Arc::clone(snapshot),
            resolved,
            frozen_surface_hash,
            policy_hash: policy_fingerprint,
            diagnostics,
        }
    }
}

/// 首回合冻结的不可变工具面。
///
/// `freeze()` 一旦执行即不可原地修改（无任何 setter）；后续回合只读消费。
pub struct FrozenToolSurface {
    snapshot: Arc<RegistrySnapshot>,
    resolved: BTreeSet<String>,
    frozen_surface_hash: [u8; 32],
    policy_hash: [u8; 32],
    diagnostics: Vec<PolicyDiagnostic>,
}

impl FrozenToolSurface {
    /// 是否放行（调度与声明面唯一闸）。
    pub fn is_allowed(&self, name: &str) -> bool {
        self.resolved.contains(name)
    }

    /// 冻结面工具名（字典序稳定）。
    pub fn tool_names(&self) -> impl Iterator<Item = &str> + '_ {
        self.resolved.iter().map(String::as_str)
    }

    /// 冻结面内工具的 spec 视图。
    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> + '_ {
        self.snapshot
            .specs()
            .filter(|spec| self.resolved.contains(spec.name.as_str()))
    }

    /// 冻结面指纹（入审计与快照）。
    pub fn frozen_surface_hash(&self) -> [u8; 32] {
        self.frozen_surface_hash
    }

    /// 策略指纹（入审计）。
    pub fn policy_hash(&self) -> [u8; 32] {
        self.policy_hash
    }

    /// Fail-Closed 诊断（空白名单全未匹配等）。
    pub fn diagnostics(&self) -> &[PolicyDiagnostic] {
        &self.diagnostics
    }

    /// 系统提示词 Layer 2 路由表条目：`(name, routing_hint)`。
    ///
    /// 仅覆盖冻结面内**真实在场**工具——幽灵工具从结构上不可能出现。
    pub fn prompt_routing_entries(&self) -> Vec<(&str, &str)> {
        self.specs()
            .filter_map(|spec| {
                spec.routing_hint
                    .as_deref()
                    .map(|hint| (spec.name.as_str(), hint))
            })
            .collect()
    }

    /// 冻结面大小。
    pub fn len(&self) -> usize {
        self.resolved.len()
    }

    pub fn is_empty(&self) -> bool {
        self.resolved.is_empty()
    }
}

impl ToolSpec {
    /// 领域名（稳定字符串，入指纹与审计）。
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
            "todo".to_string(), // v4.8 已退役的旧名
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
        // Fail-Open 反证：绝不因全未匹配而回退全放行。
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

    #[test]
    fn routing_entries_only_cover_resolved_tools() {
        let registry = sample_registry(&["alpha", "beta"]);
        let surface = EffectiveToolPolicy::allow_list(vec!["alpha".to_string()]).freeze(&registry);
        let entries = surface.prompt_routing_entries();
        assert_eq!(entries.len(), 1, "only resolved tools with hints appear");
        assert_eq!(entries[0].0, "alpha");
    }
}
