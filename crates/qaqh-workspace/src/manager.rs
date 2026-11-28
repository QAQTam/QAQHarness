//! ToolManager: v4.9 P4-4 终局形态——**注册表投影门面**。
//!
//! v1 时代本文件承载注册/路由/统计/动态层（MCP）/展示投影五套职责；
//! ADR-0049 P4-4 处决 v1 SDK 后，模型面与执行面的唯一事实源是
//! [`qaqh_tool_core::v2::NativeToolRegistry`]（`tool_defs`/`category_of`/
//! 冻结面均单源自它）。本 manager 只保留三类仍在役的状态：
//!
//! 1. **描述符投影**（`builtins`）：装配期从 registry snapshot 合成
//!    `ToolDescriptor`，供 catalog 投影与 allowlist 过滤读取；
//! 2. **暴露面策略**（`allowed`/`global_allowed` + defer/promote）：
//!    `tool_search` 元工具经 Weak 句柄在此检索并提升 Deferred 工具；
//! 3. **会话文件运行时**（`file_runtime`）：审计指纹与工具 handler 共享
//!    同一份账本。
//!
//! 旧执行 metadata（ToolExecReport/ToolStats）、prepare/finalize 三阶段、
//! 动态层（MCP 注册/重建/聚合）与展示投影均随 v1 路径物理删除——
//! 审计与调度改走 v2（见 `execution::dispatch_authorized_v2`）。

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use crate::ToolRisk;

use crate::tool_api::{ToolDescriptor, ToolExposure, ToolName, ToolSource};

/// v4.6 P3-2：运行期能力 → `qaqh_core_vocab::ToolCatalog` 单向投影（独立子模块；
/// 宪法 #8：本文件已过千行，投影实现不在此堆叠）。
pub mod catalog;

/// 统一注册项：P4-4 起只剩描述符（执行面由 NativeToolRegistry 承载）。
pub struct RegisteredTool {
    /// P2(d)：工具组 crate 测试经 `ToolManager::builtin` 读取描述符。
    pub descriptor: ToolDescriptor,
}

impl RegisteredTool {
    pub(crate) fn tool_def(&self) -> qaqh_types::ToolDef {
        let descriptor = &self.descriptor;
        qaqh_types::ToolDef {
            call_type: "function".into(),
            function: qaqh_types::ToolFunction {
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
    /// 会话私有文件运行时状态（账本 + 读缓存；P0-2 实例化）。`new()` 自带
    /// 独立实例，`build_tool_manager` 用统一实例覆盖后注册文件工具——
    /// 审计指纹（execution.rs before/after）与工具 handler 共享同一账本。
    file_runtime: std::sync::Arc<qaqh_file_tools::FileRuntime>,
    /// v4.9：权威 Native 注册表（装配期注入；executor cutover 的调度源）。
    native_registry: Option<qaqh_tool_core::v2::NativeToolRegistry>,
}

impl Default for ToolManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolManager {
    /// P2(d)：工具组 crate 的测试读取注册项的受限访问器
    /// （`builtins` 本体保持 pub(crate)，注册路径不经此处）。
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
            file_runtime: std::sync::Arc::new(qaqh_file_tools::FileRuntime::default()),
            native_registry: None,
        }
    }

    /// 统一注册期覆盖：让全部文件工具与审计指纹共享同一份账本。
    pub fn set_file_runtime(&mut self, files: std::sync::Arc<qaqh_file_tools::FileRuntime>) {
        self.file_runtime = files;
    }

    /// 会话私有文件运行时状态（审计 before/after 指纹与 handler 同源）。
    pub fn file_runtime(&self) -> &std::sync::Arc<qaqh_file_tools::FileRuntime> {
        &self.file_runtime
    }

    /// 运行时重设工具白名单（工具模式切换的入口）：空列表 = 全量（标准模式）；
    /// 非空输入过滤后若全为未知名，则 `Some(vec![])` Fail-Closed 禁用全部工具，绝不静默回退全开。
    /// 与 `apply_init` 共享 known 过滤语义；两者都不碰进程级全局。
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

    /// Freeze the tool set for one session.
    ///
    /// 只改工具集。会话身份由 ToolCallContext 提供，并在工具执行作用域中绑定。
    pub fn apply_init(&mut self, allowed_tools: Vec<String>) {
        self.set_allowed(allowed_tools);
    }

    /// Independent global ceiling; Some(empty) means no tools, never all.
    pub fn set_global_allowed(&mut self, tools: Option<Vec<String>>) {
        self.global_allowed = tools;
    }

    /// 全局白名单上限快照（`None` = 不设上限；`Some(vec![])` = 禁用全部）。
    pub fn global_allowed_names(&self) -> Option<Vec<String>> {
        self.global_allowed.clone()
    }

    /// v4.9：会话白名单快照（`None` = 权威全量）。冻结面用它构造
    /// `EffectiveToolPolicy`——策略与执行共用同一份 manager 状态。
    pub fn allowed_names(&self) -> Option<Vec<String>> {
        self.allowed.clone()
    }

    /// v4.9：装配期注入 Native 注册表（一次），并从 registry snapshot 合成
    /// 描述符投影。此后 `all_defs`/`lookup`/`category_of` 均为本投影的只读
    /// 视图；执行面单源仍是 registry 本体。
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
            let descriptor = ToolDescriptor {
                name: ToolName::new(name).expect("registry names are validated at build"),
                display_name: None,
                description: spec.description.clone(),
                input_schema: tool.input_schema().clone(),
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
            builtins.insert(name.to_owned(), RegisteredTool { descriptor });
        }
        self.builtins = builtins;
        self.native_registry = Some(registry);
    }

    /// v4.9：Native 注册表只读视图（executor cutover 的调度源）。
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

    pub fn all_defs(&self) -> Vec<qaqh_types::ToolDef> {
        // P3-3：exposure 策略化——只有 Direct（或被 tool_search 提升回的
        // Deferred）进入模型面；Hidden/Internal 永不出现。
        self.builtins
            .values()
            .filter(|tool| tool.descriptor.exposure == ToolExposure::Direct)
            .map(RegisteredTool::tool_def)
            .collect()
    }

    pub fn filtered_defs(&self) -> Vec<qaqh_types::ToolDef> {
        self.all_defs()
            .into_iter()
            .filter(|d| self.is_allowed(&d.function.name))
            .collect()
    }

    pub fn lookup(&self, name: &str) -> Option<&ToolDescriptor> {
        self.builtins.get(name).map(|tool| &tool.descriptor)
    }

    /// 查工具能力类别（权限决策单一事实源）。
    pub fn category_of(&self, name: &str) -> Option<crate::permission::ToolCategory> {
        self.lookup(name).map(|descriptor| descriptor.category)
    }
}

// ── P3：Deferred + tool_search（研究文档 §5.1）───────────────────────────

/// `tool_search` 元工具名：模型首轮即见，按需检索其余 Deferred 工具。
pub const TOOL_SEARCH_NAME: &str = "tool_search";

// `tool_search` 的 typed 参数面：schema 由擦除层生成、run 期校验共用
// 本类型，杜绝手写 schema 与手取字段两套事实源漂移。
#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolSearchArgs {
    /// keyword(s) for the capability you need.
    pub query: String,
    /// maximum hits to return (default 8).
    #[serde(default = "default_tool_search_max_results")]
    pub max_results: u32,
}

fn default_tool_search_max_results() -> u32 {
    8
}

/// 一条工具检索命中。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchHit {
    pub name: String,
    pub description: String,
    /// 命中时的暴露面（direct = 本轮已注入 defs；deferred = 提升后下轮注入）。
    pub exposure: &'static str,
}

impl ToolManager {
    /// P3-1：把已注册的内置工具降为 Deferred（注册仍在、首轮 defs 不再携带，
    /// 仅可被 `tool_search` 检索）。返回实际降级的数量。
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

    /// P3-1：把检索命中的 Deferred 工具升回 Direct（下一轮 defs 注入）。
    /// 返回实际提升的数量。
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

    /// P3-1：注册表检索（跳过 Hidden/Internal 与元工具自身）。
    ///
    /// 打分：名字精确/前缀/子串 > 名词分词命中 > 描述子串。大小写不敏感。
    pub fn search_tools(&self, query: &str, max_results: usize) -> Vec<SearchHit> {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let max_results = max_results.max(1);
        let mut scored: Vec<(i64, SearchHit)> = Vec::new();
        let push = |scored: &mut Vec<(i64, SearchHit)>,
                    name: &str,
                    description: &str,
                    exposure: ToolExposure| {
            if !self.is_allowed(name)
                || matches!(exposure, ToolExposure::Hidden | ToolExposure::Internal)
                || name == TOOL_SEARCH_NAME
            {
                return;
            }
            let lower_name = name.to_ascii_lowercase();
            let lower_desc = description.to_ascii_lowercase();
            let mut score = 0;
            if lower_name == query {
                score += 100;
            } else if lower_name.starts_with(&query) {
                score += 60;
            } else if lower_name.contains(&query) {
                score += 40;
            } else if query
                .split(['-', '_', ' ', '.'])
                .filter(|token| !token.is_empty())
                .any(|token| lower_name.contains(token))
            {
                score += 20;
            }
            if lower_desc.contains(&query) {
                score += 10;
            }
            if score > 0 {
                scored.push((
                    score,
                    SearchHit {
                        name: name.to_owned(),
                        description: description.to_owned(),
                        exposure: match exposure {
                            ToolExposure::Direct => "direct",
                            _ => "deferred",
                        },
                    },
                ));
            }
        };
        for (name, tool) in &self.builtins {
            let exposure = tool.descriptor.exposure;
            push(&mut scored, name, &tool.descriptor.description, exposure);
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored.truncate(max_results);
        scored.into_iter().map(|(_, hit)| hit).collect()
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

    /// allowlist 语义测试的最小 v2 工具桩：恒等 ack，无副作用。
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
                    routing_hint: None,
                    category: crate::permission::ToolCategory::Read,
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

    /// 以 v2 注册表装配 manager（生产装配路径的最小复刻）。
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
            Some(crate::permission::ToolCategory::Read)
        );
    }

    #[test]
    fn apply_init_filters_unknown_renamed_tool_names() {
        let mut mgr = mgr_with(&["read", "exec"]);
        // 冻结期间改名/删除的旧名（read/edit/web/search）必须被剔除。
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
        // 非空配置全部未知名时 Fail-Closed 为零工具（严禁静默回退全部工具）。
        mgr.apply_init(vec!["read_file".to_string(), "edit_file_v2".to_string()]);
        assert!(names(&mgr).is_empty());
    }

    #[test]
    fn apply_init_empty_stays_all_tools() {
        let mut mgr = mgr_with(&["exec"]);
        mgr.apply_init(vec![]);
        assert_eq!(names(&mgr), vec!["exec"]);
    }

    // ── set_allowed（4.1：工具模式运行时切换入口）──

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
        // 切到极限白名单
        mgr.set_allowed(vec!["exec".to_string(), "read".to_string()]);
        assert_eq!(names(&mgr), vec!["exec", "read"]);
        // 切回全量（标准模式）
        mgr.set_allowed(vec![]);
        assert_eq!(names(&mgr), vec!["exec", "read", "write"]);
    }

    #[test]
    fn set_allowed_filters_unknown_names_fail_closed() {
        let mut mgr = mgr_with(&["exec"]);
        // 未知名剔除（不静默吞掉，log warn）；非空全无效 → Fail-Closed 空集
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

    // ── P3：Deferred + tool_search ──

    #[test]
    fn tool_search_finds_and_promotes_deferred_tools() {
        let mut mgr = mgr_with(&["glob", TOOL_SEARCH_NAME]);
        assert_eq!(mgr.defer_tools(["glob"]), 1, "glob 降为 Deferred");
        assert!(
            !mgr.all_defs().iter().any(|d| d.function.name == "glob"),
            "Deferred 工具不进首轮 defs"
        );
        assert!(mgr.builtins.contains_key("glob"), "注册仍在，可执行");

        let hits = mgr.search_tools("glob", 8);
        assert_eq!(hits.first().expect("hit").name, "glob");
        assert_eq!(hits.first().expect("hit").exposure, "deferred");
        mgr.promote_tools(["glob"]);
        assert!(
            mgr.all_defs().iter().any(|d| d.function.name == "glob"),
            "提升后下一轮 defs 注入"
        );
    }

    #[test]
    fn tool_search_hides_internal_and_skips_itself() {
        let mgr = mgr_with(&[TOOL_SEARCH_NAME]);
        let hits = mgr.search_tools("search", 8);
        assert!(
            !hits.iter().any(|hit| hit.name == TOOL_SEARCH_NAME),
            "元工具自身不出现在命中里"
        );
        assert!(mgr.search_tools("", 8).is_empty(), "空查询不命中");
    }
}
