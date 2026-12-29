
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use crate::workspace::ToolRisk;

use crate::workspace::tool_api::{ToolDescriptor, ToolExposure, ToolName, ToolSource};

pub mod catalog;

pub struct RegisteredTool {

    pub descriptor: ToolDescriptor,

    pub search_tags: &'static [&'static str],

    pub display_meta: qaqh_tool_core::v2::ToolDisplayMeta,
}

impl RegisteredTool {
    pub(crate) fn tool_def(&self) -> qaqh_tool_core::ToolDef {
        let descriptor = &self.descriptor;
        qaqh_tool_core::ToolDef {
            call_type: "function".into(),
            function: qaqh_tool_core::ToolFunction {
                name: descriptor.name.as_str().to_owned(),
                description: descriptor.description.clone(),
                parameters: descriptor.input_schema.clone(),
            },
        }
    }
}

pub struct ToolManager {
    pub(crate) builtins: BTreeMap<String, RegisteredTool>,

    allowed: Option<Vec<String>>,
    global_allowed: Option<Vec<String>>,

    file_hash_lookup: std::sync::Arc<dyn qaqh_tool_core::path_util::FileHashLookup>,

    native_registry: Option<qaqh_tool_core::v2::NativeToolRegistry>,
}

impl Default for ToolManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolManager {

    pub fn builtin(&self, name: &str) -> Option<&RegisteredTool> {
        self.builtins.get(name)
    }
}

impl ToolManager {
    pub fn new() -> Self {
        Self {
            builtins: BTreeMap::new(),
            allowed: None,
            global_allowed: None,
            file_hash_lookup: std::sync::Arc::new(qaqh_tool_core::path_util::NoopFileHashLookup),
            native_registry: None,
        }
    }

    pub fn set_file_hash_lookup(
        &mut self,
        lookup: std::sync::Arc<dyn qaqh_tool_core::path_util::FileHashLookup>,
    ) {
        self.file_hash_lookup = lookup;
    }

    pub fn file_hash_lookup(
        &self,
    ) -> &std::sync::Arc<dyn qaqh_tool_core::path_util::FileHashLookup> {
        &self.file_hash_lookup
    }

    pub fn set_allowed(&mut self, allowed_tools: Vec<String>) {
        if allowed_tools.is_empty() {
            self.allowed = None;
            return;
        }
        let total = allowed_tools.len();
        let known: Vec<String> = allowed_tools
            .into_iter()
            .filter(|name| self.builtins.contains_key(name))
            .collect();
        if known.len() != total {
            log::warn!(
                "[TOOLS] allowlist filtered: {} of {total} tool names unknown (renamed/removed); kept: {}",
                total - known.len(),
                if known.is_empty() {
                    "<none (fail-closed)>".to_string()
                } else {
                    known.join(", ")
                }
            );
        }
        self.allowed = Some(known);
    }

    pub fn apply_init(&mut self, allowed_tools: Vec<String>) {
        self.set_allowed(allowed_tools);
    }

    pub fn set_global_allowed(&mut self, tools: Option<Vec<String>>) {
        self.global_allowed = tools;
    }

    pub fn global_allowed_names(&self) -> Option<Vec<String>> {
        self.global_allowed.clone()
    }

    pub fn allowed_names(&self) -> Option<Vec<String>> {
        self.allowed.clone()
    }

    pub fn install_native_registry(
        &mut self,
        registry: qaqh_tool_core::v2::NativeToolRegistry,
    ) {
        let snapshot = registry.snapshot().clone();
        let mut builtins = BTreeMap::new();
        for name in snapshot.names() {
            let Some(tool) = snapshot.get(name) else {
                continue;
            };
            let spec = tool.spec();
            let mut input_schema = tool.input_schema().clone();
            qaqh_tool_core::v2::inject_description_property(&mut input_schema, name == "exec_command");
            let descriptor = ToolDescriptor {
                name: ToolName::new(name).expect("registry names are validated at build"),
                display_name: None,
                description: spec.description.clone(),
                input_schema,
                output_schema: serde_json::json!({ "type": "object" }),
                category: spec.category,
                risk: spec.risk.clone(),
                default_timeout: spec.default_timeout,
                exposure: ToolExposure::Direct,
                source: ToolSource::Builtin,
                output_budget: spec.output_budget.clone(),
                capabilities: spec.capabilities.clone(),
                native_text: None,
            };
            descriptor
                .validate()
                .unwrap_or_else(|error| panic!("invalid projected descriptor for {name}: {error}"));
            builtins.insert(
                name.to_owned(),
                RegisteredTool {
                    descriptor,
                    search_tags: tool.search_tags(),
                    display_meta: tool.display_meta(),
                },
            );
        }
        self.builtins = builtins;
        self.native_registry = Some(registry);
    }

    pub fn native_registry(&self) -> Option<&qaqh_tool_core::v2::NativeToolRegistry> {
        self.native_registry.as_ref()
    }

    fn is_allowed(&self, name: &str) -> bool {
        self.allowed
            .as_ref()
            .is_none_or(|v| v.iter().any(|n| n == name))
            && self
                .global_allowed
                .as_ref()
                .is_none_or(|v| v.iter().any(|n| n == name))
    }

    pub fn all_defs(&self) -> Vec<qaqh_tool_core::ToolDef> {

        self.builtins
            .values()
            .filter(|tool| tool.descriptor.exposure == ToolExposure::Direct)
            .map(RegisteredTool::tool_def)
            .collect()
    }

    pub fn filtered_defs(&self) -> Vec<qaqh_tool_core::ToolDef> {
        self.all_defs()
            .into_iter()
            .filter(|d| self.is_allowed(&d.function.name))
            .collect()
    }

    pub fn lookup(&self, name: &str) -> Option<&ToolDescriptor> {
        self.builtins.get(name).map(|tool| &tool.descriptor)
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &ToolDescriptor> {
        self.builtins.values().map(|tool| &tool.descriptor)
    }

    pub fn category_of(&self, name: &str) -> Option<crate::workspace::permission::ToolCategory> {
        self.lookup(name).map(|descriptor| descriptor.category)
    }
}

pub const TOOL_LOAD_NAME: &str = "tool_load";

#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolLoadArgs {
    /// Capability keyword(s), or "*" for a lightweight deferred tool catalog
    #[serde(default)]
    pub query: Option<String>,
    /// Exact deferred tool name(s) to activate for subsequent requests
    #[serde(default)]
    pub names: Vec<String>,
    /// Max results for keyword search (default 12)
    #[serde(default = "default_tool_load_max_results")]
    pub max_results: u32,
}

fn default_tool_load_max_results() -> u32 {
    12
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SearchHit {
    pub name: String,
    pub description: String,
    pub exposure: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ToolLoadResolution {
    pub catalog_only: bool,
    pub loaded: Vec<String>,
    pub already_direct: Vec<String>,
    pub not_found: Vec<String>,
    pub hits: Vec<SearchHit>,
}

impl ToolLoadArgs {
    pub fn is_catalog_only(&self) -> bool {
        self.names.is_empty()
            && matches!(
                self.query
                    .as_deref()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("*" | "all")
            )
    }

    pub fn is_empty_request(&self) -> bool {
        self.names.is_empty()
            && self
                .query
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
    }
}

impl ToolManager {
    pub fn defer_non_direct(&mut self, direct: &[&str]) -> usize {
        let mut deferred = 0;
        for (name, tool) in &mut self.builtins {
            if !direct.iter().any(|candidate| candidate == name)
                && tool.descriptor.exposure == ToolExposure::Direct
            {
                tool.descriptor.exposure = ToolExposure::Deferred;
                deferred += 1;
            }
        }
        deferred
    }

    pub fn is_callable(&self, name: &str) -> bool {
        self.builtins.get(name).is_some_and(|tool| {
            self.is_allowed(name)
                && self.is_global_allowed(name)
                && !matches!(
                    tool.descriptor.exposure,
                    ToolExposure::Hidden | ToolExposure::Internal
                )
        })
    }

    pub fn is_discovered_deferred(&self, name: &str) -> bool {
        self.builtins.get(name).is_some_and(|tool| {
            self.is_allowed(name)
                && self.is_global_allowed(name)
                && tool.descriptor.exposure == ToolExposure::Deferred
        })
    }

    pub fn tool_def_for(&self, name: &str) -> Option<qaqh_tool_core::ToolDef> {
        let tool = self.builtins.get(name)?;
        if !self.is_allowed(name)
            || !self.is_global_allowed(name)
            || matches!(
                tool.descriptor.exposure,
                ToolExposure::Hidden | ToolExposure::Internal
            )
        {
            return None;
        }
        Some(tool.tool_def())
    }

    pub fn deferred_tool_defs(&self) -> Vec<qaqh_tool_core::ToolDef> {
        self.builtins
            .iter()
            .filter(|(name, tool)| {
                self.is_allowed(name)
                    && self.is_global_allowed(name)
                    && tool.descriptor.exposure == ToolExposure::Deferred
            })
            .map(|(_, tool)| tool.tool_def())
            .collect()
    }

    pub fn defer_tools<I, S>(&mut self, names: I) -> usize
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut deferred = 0;
        for name in names {
            if let Some(tool) = self.builtins.get_mut(name.as_ref())
                && tool.descriptor.exposure == ToolExposure::Direct
            {
                tool.descriptor.exposure = ToolExposure::Deferred;
                deferred += 1;
            }
        }
        deferred
    }

    pub fn promote_tools<I, S>(&mut self, names: I) -> usize
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut promoted = 0;
        for name in names {
            if let Some(tool) = self.builtins.get_mut(name.as_ref())
                && tool.descriptor.exposure == ToolExposure::Deferred
            {
                tool.descriptor.exposure = ToolExposure::Direct;
                promoted += 1;
            }
        }
        promoted
    }

    pub fn hide_tools(&mut self, names: &[&str]) -> usize {
        let mut hidden = 0;
        for name in names {
            if let Some(tool) = self.builtins.get_mut(*name)
                && tool.descriptor.exposure != ToolExposure::Hidden
            {
                tool.descriptor.exposure = ToolExposure::Hidden;
                hidden += 1;
            }
        }
        hidden
    }

    pub fn reset_exposures(&mut self) {
        for tool in self.builtins.values_mut() {
            if tool.descriptor.exposure != ToolExposure::Internal {
                tool.descriptor.exposure = ToolExposure::Direct;
            }
        }
    }

    pub fn is_global_allowed(&self, name: &str) -> bool {
        self.global_allowed
            .as_ref()
            .is_none_or(|v| v.iter().any(|n| n == name))
    }

    pub fn is_ptc_wrapped(&self, name: &str) -> bool {
        self.native_registry
            .as_ref()
            .is_some_and(|reg| reg.is_ptc_wrapped(name))
    }

    pub fn ptc_wrapped_names(&self) -> Vec<String> {
        self.native_registry
            .as_ref()
            .map(|reg| reg.ptc_wrapped_names())
            .unwrap_or_default()
    }

    pub fn standard_direct_names(&self) -> Vec<String> {
        self.native_registry
            .as_ref()
            .map(|reg| reg.standard_direct_names())
            .unwrap_or_default()
    }

    pub fn is_auto_approve(&self, name: &str) -> bool {
        self.native_registry
            .as_ref()
            .is_some_and(|reg| reg.is_auto_approve(name))
    }

    pub fn preset_names(&self, mode: &str) -> Option<Vec<String>> {
        self.native_registry
            .as_ref()
            .and_then(|reg| reg.preset_names(mode))
    }

    pub fn tool_resources(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<qaqh_tool_core::v2::ResourceScope> {
        self.native_registry
            .as_ref()
            .and_then(|reg| reg.tool_resources(name, args))
    }

    pub fn tool_permission_category(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<crate::workspace::permission::ToolCategory> {
        self.native_registry
            .as_ref()
            .and_then(|reg| reg.tool_permission_category(name, args))
    }

    pub fn apply_standard_direct(&mut self) -> usize {
        let direct = self.standard_direct_names();
        let refs: Vec<&str> = direct.iter().map(String::as_str).collect();
        self.defer_non_direct(&refs)
    }

    pub fn hide_ptc_wrapped(&mut self) -> usize {
        let wrapped = self.ptc_wrapped_names();
        let refs: Vec<&str> = wrapped.iter().map(String::as_str).collect();
        self.hide_tools(&refs)
    }

    pub fn ptc_tool_specs(&self) -> Vec<(String, String, serde_json::Value)> {
        let mut out = Vec::new();
        for name in self.ptc_wrapped_names() {
            if !self.is_global_allowed(&name) {
                continue;
            }
            if let Some(tool) = self.builtins.get(&name) {
                out.push((
                    name,
                    tool.descriptor.description.clone(),
                    tool.descriptor.input_schema.clone(),
                ));
            }
        }
        out
    }

    pub fn search_tools(&self, query: &str, max_results: usize) -> Vec<SearchHit> {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let max_results = max_results.max(1);
        let list_all = matches!(query.as_str(), "*" | "all");
        let tokens: Vec<&str> = query
            .split(['-', '_', ' ', '.', ','])
            .filter(|token| !token.is_empty())
            .collect();
        let mut scored: Vec<(i64, SearchHit)> = Vec::new();
        for (name, tool) in &self.builtins {
            let exposure = tool.descriptor.exposure;
            if !self.is_allowed(name)
                || !self.is_global_allowed(name)
                || matches!(exposure, ToolExposure::Hidden | ToolExposure::Internal)
                || name == TOOL_LOAD_NAME
            {
                continue;
            }
            let score = if list_all {
                if exposure == ToolExposure::Deferred {
                    10
                } else {
                    0
                }
            } else {
                let lower_name = name.to_ascii_lowercase();
                let lower_desc = tool.descriptor.description.to_ascii_lowercase();
                let mut score = 0i64;
                if lower_name == query {
                    score += 100;
                } else if lower_name.starts_with(&query) {
                    score += 60;
                } else if lower_name.contains(&query) {
                    score += 40;
                } else if tokens.iter().any(|token| lower_name.contains(token)) {
                    score += 20;
                }
                for tag in tool.search_tags {
                    let lower_tag = tag.to_ascii_lowercase();
                    if lower_tag == query || tokens.iter().any(|token| lower_tag == *token) {
                        score += 35;
                    } else if lower_tag.contains(&query)
                        || tokens.iter().any(|token| lower_tag.contains(token))
                    {
                        score += 15;
                    }
                }
                if lower_desc.contains(&query) {
                    score += 10;
                } else if tokens.iter().any(|token| lower_desc.contains(token)) {
                    score += 5;
                }
                if score > 0 && exposure == ToolExposure::Deferred {
                    score += 1;
                }
                score
            };
            if score > 0 {
                scored.push((
                    score,
                    SearchHit {
                        name: name.to_owned(),
                        description: tool.descriptor.description.clone(),
                        exposure: match exposure {
                            ToolExposure::Direct => "direct",
                            _ => "deferred",
                        },
                    },
                ));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored.truncate(max_results);
        scored.into_iter().map(|(_, hit)| hit).collect()
    }

    pub fn resolve_load(&self, args: &ToolLoadArgs) -> Result<ToolLoadResolution, String> {
        if args.is_empty_request() {
            return Err("tool_load requires non-empty `query` or `names`".to_string());
        }
        let max_results = args.max_results.max(1) as usize;
        let mut resolution = ToolLoadResolution::default();
        if !args.names.is_empty() {
            for raw in &args.names {
                let name = raw.trim();
                if name.is_empty() {
                    continue;
                }
                if name == TOOL_LOAD_NAME {
                    resolution.already_direct.push(name.to_string());
                    continue;
                }
                match self.builtins.get(name) {
                    Some(tool)
                        if self.is_allowed(name)
                            && self.is_global_allowed(name)
                            && !matches!(
                                tool.descriptor.exposure,
                                ToolExposure::Hidden | ToolExposure::Internal
                            ) =>
                    {
                        let exposure = tool.descriptor.exposure;
                        resolution.hits.push(SearchHit {
                            name: name.to_string(),
                            description: tool.descriptor.description.clone(),
                            exposure: match exposure {
                                ToolExposure::Direct => "direct",
                                _ => "deferred",
                            },
                        });
                        if exposure == ToolExposure::Deferred {
                            if !resolution.loaded.iter().any(|existing| existing == name) {
                                resolution.loaded.push(name.to_string());
                            }
                        } else if !resolution
                            .already_direct
                            .iter()
                            .any(|existing| existing == name)
                        {
                            resolution.already_direct.push(name.to_string());
                        }
                    }
                    _ => resolution.not_found.push(name.to_string()),
                }
            }
            return Ok(resolution);
        }
        let query = args.query.as_deref().unwrap_or_default();
        resolution.catalog_only = args.is_catalog_only();
        resolution.hits = self.search_tools(query, max_results);
        if !resolution.catalog_only {
            for hit in &resolution.hits {
                if hit.exposure == "deferred"
                    && !resolution.loaded.iter().any(|existing| existing == &hit.name)
                {
                    resolution.loaded.push(hit.name.clone());
                }
            }
        }
        Ok(resolution)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use qaqh_tool_core::v2::{
        AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceScope, ToolArtifact, ToolDomain,
        ToolSpec,
    };
    use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};

    fn fake_tool(name: &'static str) -> ErasedAsyncTool {
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct FakeArgs {
            #[serde(default)]
            _x: Option<String>,
        }
        struct Fake {
            name: &'static str,
        }
        impl AsyncTool for Fake {
            type Args = FakeArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("static tool name"),
                    domain: ToolDomain::ControlPlane,
                    description: format!("fake tool {}", self.name),
                    category: crate::workspace::permission::ToolCategory::Read,
                    risk: ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: Concurrency::Parallel,
                        streaming: false,
                        cancel_grace: std::time::Duration::from_secs(1),
                        idempotent: true,
                        workspace_bound: false,
                        interactive: false,
                        image_output: false,
                    },
                    output_budget: OutputBudget::default(),
                    default_timeout: std::time::Duration::from_secs(10),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(&self, _ctx: Arc<qaqh_tool_core::ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
                Box::pin(std::future::ready(Ok(ToolArtifact::ControlAck {
                    tool: self.name.to_owned(),
                    message: "ok".to_owned(),
                })))
            }
        }
        ErasedAsyncTool::erase(Fake { name })
    }

    fn mgr_with(names: &[&'static str]) -> ToolManager {
        let mut mgr = ToolManager::new();
        let tools: Vec<_> = names.iter().map(|name| fake_tool(name)).collect();
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(tools)
            .expect("fake registry must build");
        mgr.install_native_registry(registry);
        mgr
    }

    fn names(mgr: &ToolManager) -> Vec<String> {
        let mut v: Vec<String> = mgr
            .filtered_defs()
            .into_iter()
            .map(|d| d.function.name)
            .collect();
        v.sort();
        v
    }

    #[test]
    fn projection_installs_all_registry_tools() {
        let mgr = mgr_with(&["alpha", "beta"]);
        assert_eq!(names(&mgr), vec!["alpha", "beta"]);
        assert!(mgr.lookup("alpha").is_some());
        assert_eq!(
            mgr.category_of("alpha"),
            Some(crate::workspace::permission::ToolCategory::Read)
        );
    }

    #[test]
    fn apply_init_filters_unknown_renamed_tool_names() {
        let mut mgr = mgr_with(&["read", "exec"]);

        mgr.apply_init(vec![
            "read".to_string(),
            "edit".to_string(),
            "read".to_string(),
            "exec".to_string(),
        ]);
        assert_eq!(names(&mgr), vec!["exec", "read"]);
    }

    #[test]
    fn apply_init_all_unknown_fails_closed_to_empty() {
        let mut mgr = mgr_with(&["exec"]);

        mgr.apply_init(vec!["read_file".to_string(), "edit_file_v2".to_string()]);
        assert!(names(&mgr).is_empty());
    }

    #[test]
    fn apply_init_empty_stays_all_tools() {
        let mut mgr = mgr_with(&["exec"]);
        mgr.apply_init(vec![]);
        assert_eq!(names(&mgr), vec!["exec"]);
    }

    #[test]
    fn global_allowlist_is_a_fail_closed_ceiling() {
        let mut mgr = mgr_with(&["exec", "read"]);
        mgr.set_global_allowed(Some(vec!["read".into(), "unknown".into()]));
        assert_eq!(names(&mgr), vec!["read"]);
        assert!(mgr.search_tools("exec", 10).is_empty());
        mgr.set_allowed(vec!["exec".into()]);
        assert!(names(&mgr).is_empty());
        mgr.set_allowed(vec![]);
        mgr.set_global_allowed(Some(vec!["unknown".into()]));
        assert!(names(&mgr).is_empty());
        mgr.set_global_allowed(Some(vec![]));
        assert!(names(&mgr).is_empty());
        mgr.set_global_allowed(None);
        assert_eq!(names(&mgr), vec!["exec", "read"]);
    }

    #[test]
    fn set_allowed_restricts_and_restores() {
        let mut mgr = mgr_with(&["exec", "read", "write"]);

        mgr.set_allowed(vec!["exec".to_string(), "read".to_string()]);
        assert_eq!(names(&mgr), vec!["exec", "read"]);

        mgr.set_allowed(vec![]);
        assert_eq!(names(&mgr), vec!["exec", "read", "write"]);
    }

    #[test]
    fn set_allowed_filters_unknown_names_fail_closed() {
        let mut mgr = mgr_with(&["exec"]);

        mgr.set_allowed(vec!["exec".to_string(), "ghost".to_string()]);
        assert_eq!(names(&mgr), vec!["exec"]);
        mgr.set_allowed(vec!["ghost".to_string()]);
        assert!(names(&mgr).is_empty());
    }

    #[test]
    fn tool_setup_preserves_registered_tools() {
        let mut mgr = mgr_with(&["exec"]);
        mgr.apply_init(vec![]);
        mgr.set_allowed(vec!["exec".to_string()]);
        assert_eq!(mgr.filtered_defs().len(), 1);
    }

    #[test]
    fn tool_load_finds_and_resolves_deferred_tools_without_schema_bloat() {
        let mut mgr = mgr_with(&["glob", TOOL_LOAD_NAME]);
        assert_eq!(mgr.defer_tools(["glob"]), 1, "glob 降为 Deferred");
        assert!(
            !mgr.all_defs().iter().any(|d| d.function.name == "glob"),
            "Deferred 工具不进首轮 defs"
        );
        assert!(mgr.builtins.contains_key("glob"), "注册仍在，可执行");

        let hits = mgr.search_tools("glob", 8);
        assert_eq!(hits.first().expect("hit").name, "glob");
        assert_eq!(hits.first().expect("hit").exposure, "deferred");
        assert_eq!(mgr.search_tools("*", 8).len(), 1);
        assert!(mgr.is_callable("glob"));

        let catalog = mgr
            .resolve_load(&ToolLoadArgs {
                query: Some("*".to_string()),
                names: Vec::new(),
                max_results: 8,
            })
            .expect("catalog query");
        assert!(catalog.catalog_only);
        assert!(catalog.loaded.is_empty(), "wildcard catalog must not activate tools");
        assert_eq!(catalog.hits.len(), 1);

        let by_name = mgr
            .resolve_load(&ToolLoadArgs {
                query: None,
                names: vec!["glob".to_string(), "ghost".to_string()],
                max_results: 8,
            })
            .expect("exact name load");
        assert!(!by_name.catalog_only);
        assert_eq!(by_name.loaded, vec!["glob".to_string()]);
        assert_eq!(by_name.not_found, vec!["ghost".to_string()]);
        assert!(
            mgr.resolve_load(&ToolLoadArgs::default()).is_err(),
            "empty tool_load must fail closed"
        );

        mgr.promote_tools(["glob"]);
        assert!(
            mgr.all_defs().iter().any(|d| d.function.name == "glob"),
            "提升后下一轮 defs 注入"
        );
    }

    #[test]
    fn defer_non_direct_keeps_standard_surface_and_tags_find_deferred() {
        let mut mgr = mgr_with(&["read", "worktree_list", TOOL_LOAD_NAME]);
        mgr.defer_non_direct(&["read", TOOL_LOAD_NAME]);
        assert_eq!(names(&mgr), vec!["read", TOOL_LOAD_NAME]);
        assert!(mgr.is_callable("worktree_list"));
        let hits = mgr.search_tools("*", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "worktree_list");
    }

    #[test]
    fn tool_load_hides_internal_skips_itself_and_respects_global_ceiling() {
        let mut mgr = mgr_with(&[TOOL_LOAD_NAME, "read"]);
        mgr.set_global_allowed(Some(vec![TOOL_LOAD_NAME.into()]));
        let hits = mgr.search_tools("load", 8);
        assert!(
            !hits.iter().any(|hit| hit.name == TOOL_LOAD_NAME),
            "元工具自身不出现在命中里"
        );
        assert!(mgr.search_tools("read", 8).is_empty(), "全局天花板外不得泄露");
        assert!(mgr.search_tools("", 8).is_empty(), "空查询不命中");
    }
}
