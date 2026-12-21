
use qaqh_protocol::{
    ToolAvailability, ToolCapabilityConstraints, ToolCatalog, ToolCatalogEntry, ToolConcurrency,
    ToolGroup, ToolOrigin, ToolRiskLevel, ToolUnavailableReason,
};
use qaqh_tool_core::ToolExposure;
use qaqh_tool_core::tool_api::ToolDescriptor;
use qaqh_config::provider::ModelCapabilities;
use qaqh_config::policy::ToolCategory;

use crate::workspace::ToolRisk;
use crate::workspace::manager::ToolManager;
use qaqh_protocol::ToolMode;

const SUMMARY_MAX_CHARS: usize = 160;

pub fn project_tool_catalog(
    manager: &ToolManager,
    mode: ToolMode,
    capabilities: &ModelCapabilities,
) -> ToolCatalog {
    let mut entries = Vec::with_capacity(manager.builtins.len());
    for (name, tool) in manager.builtins.iter() {
        let descriptor = &tool.descriptor;
        if matches!(
            descriptor.exposure,
            ToolExposure::Hidden | ToolExposure::Internal
        ) {
            continue;
        }
        entries.push(project_entry(
            name,
            &tool.descriptor,
            tool.display_meta,
            mode_allows(manager, mode, name),
            global_ceiling_allows(manager, name),
            capabilities,
        ));
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    ToolCatalog::new(mode, entries)
}

fn mode_allows(manager: &ToolManager, mode: ToolMode, name: &str) -> bool {
    if mode == ToolMode::Ptc {
        if manager.is_ptc_wrapped(name) {
            return false;
        }
    } else if name == qaqh_tool_core::PTC_TOOL_NAME {
        return false;
    }
    manager
        .allowed
        .as_ref()
        .is_none_or(|allowed| allowed.iter().any(|candidate| candidate == name))
}

fn global_ceiling_allows(manager: &ToolManager, name: &str) -> bool {
    manager
        .global_allowed
        .as_ref()
        .is_none_or(|allowed| allowed.iter().any(|candidate| candidate == name))
}

fn project_entry(
    name: &str,
    descriptor: &ToolDescriptor,
    display_meta: qaqh_tool_core::v2::ToolDisplayMeta,
    allowed_by_mode: bool,
    allowed_by_global_ceiling: bool,
    capabilities: &ModelCapabilities,
) -> ToolCatalogEntry {
    let constraints = ToolCapabilityConstraints {
        concurrency: match descriptor.capabilities.concurrency {
            qaqh_tool_core::tool_api::Concurrency::Parallel => ToolConcurrency::Parallel,
            qaqh_tool_core::tool_api::Concurrency::Serial => ToolConcurrency::Serial,
            qaqh_tool_core::tool_api::Concurrency::Exclusive => ToolConcurrency::Exclusive,
        },
        streaming: descriptor.capabilities.streaming,
        idempotent: descriptor.capabilities.idempotent,
        workspace_bound: descriptor.capabilities.workspace_bound,
        interactive: descriptor.capabilities.interactive,
        image_output: descriptor.capabilities.image_output,
    };
    ToolCatalogEntry {
        name: name.to_string(),
        group: group_of(descriptor.category),
        summary: summarize(&descriptor.description),
        risk: risk_of(descriptor.risk.clone()),
        icon: display_meta.icon,
        label_active: display_meta.label_active.to_owned(),
        label_done: display_meta.label_done.to_owned(),
        constraints,
        origin: ToolOrigin::Builtin,
        availability: availability_of(constraints.image_output, capabilities, allowed_by_mode, allowed_by_global_ceiling),
    }
}

fn availability_of(
    image_output: bool,
    capabilities: &ModelCapabilities,
    allowed_by_mode: bool,
    allowed_by_global_ceiling: bool,
) -> ToolAvailability {
    let reason = if !capabilities.tool_calls {
        Some(ToolUnavailableReason::ModelLacksToolCalls)
    } else if image_output && !capabilities.image_input {
        Some(ToolUnavailableReason::ModelLacksImageInput)
    } else if !allowed_by_global_ceiling {
        Some(ToolUnavailableReason::ExcludedByGlobalCeiling)
    } else if !allowed_by_mode {
        Some(ToolUnavailableReason::ExcludedByToolMode)
    } else {
        None
    };
    match reason {
        Some(reason) => ToolAvailability::Unavailable { reason },
        None => ToolAvailability::Available,
    }
}

fn group_of(category: ToolCategory) -> ToolGroup {
    match category {
        ToolCategory::Read => ToolGroup::Read,
        ToolCategory::Write => ToolGroup::Write,
        ToolCategory::Exec => ToolGroup::Exec,
        ToolCategory::Net => ToolGroup::Net,
    }
}

fn risk_of(risk: ToolRisk) -> ToolRiskLevel {
    match risk {
        ToolRisk::ReadOnly => ToolRiskLevel::ReadOnly,
        ToolRisk::Write => ToolRiskLevel::Write,
        ToolRisk::Destructive => ToolRiskLevel::Destructive,
        ToolRisk::Administrative => ToolRiskLevel::Administrative,
    }
}

fn summarize(description: &str) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() <= SUMMARY_MAX_CHARS {
        return line.to_string();
    }
    let mut truncated: String = line.chars().take(SUMMARY_MAX_CHARS.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use qaqh_tool_core::tool_mode::MINIMAL;
    use crate::workspace::registration::preset_tools_for_mode;

    use super::*;
    use crate::workspace::registration::build_tool_manager;
    use crate::workspace::ToolManager;

    fn full_registry() -> std::sync::Arc<std::sync::Mutex<ToolManager>> {
        let host = Arc::new(crate::workspace::todo::MemoryTodoHost::default());
        build_tool_manager(host)
    }

    fn sighted_model() -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            image_input: true,
            native_web_search: false,
            reasoning: false,
        }
    }

    fn standard_catalog(
        manager: &std::sync::Mutex<ToolManager>,
        capabilities: &ModelCapabilities,
    ) -> ToolCatalog {
        let guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        project_tool_catalog(&guard, ToolMode::Standard, capabilities)
    }

    fn reason(catalog: &ToolCatalog, name: &str) -> Option<ToolUnavailableReason> {
        catalog
            .entry(name)
            .unwrap_or_else(|| panic!("目录缺条目 {name}"))
            .unavailable_reason()
    }

    #[test]
    fn no_vision_model_blocks_exactly_the_image_output_tools() {
        let manager = full_registry();
        let capabilities = ModelCapabilities {
            image_input: false,
            ..sighted_model()
        };
        let catalog = standard_catalog(&manager, &capabilities);

        assert_eq!(
            reason(&catalog, "read_image"),
            Some(ToolUnavailableReason::ModelLacksImageInput),
            "read_image 会返回图像，模型不吃图时必须标不可用"
        );
        assert_eq!(
            reason(&catalog, "confirm_apply"),
            Some(ToolUnavailableReason::ModelLacksImageInput),
            "confirm_apply 会把既有产图结果带回模型"
        );
        for name in ["read", "grep", "exec_command", "write"] {
            assert_eq!(reason(&catalog, name), None, "{name} 不该被视觉能力牵连");
        }

        let sighted = standard_catalog(&manager, &sighted_model());
        assert_eq!(reason(&sighted, "read_image"), None);
        assert_eq!(reason(&sighted, "confirm_apply"), None);
    }

    #[test]
    fn model_without_tool_calls_blocks_the_entire_surface() {
        let manager = full_registry();
        let capabilities = ModelCapabilities {
            tool_calls: false,
            ..sighted_model()
        };
        let catalog = standard_catalog(&manager, &capabilities);
        assert!(!catalog.is_empty(), "装置失效：注册表为空");
        assert_eq!(
            catalog.available().count(),
            0,
            "无工具调用能力时不允许任何工具可用"
        );
        for entry in catalog.unavailable() {
            assert_eq!(
                entry.unavailable_reason(),
                Some(ToolUnavailableReason::ModelLacksToolCalls),
                "{} 的原因必须是 ModelLacksToolCalls",
                entry.name
            );
        }
    }

    #[test]
    fn core_mode_marks_the_rest_excluded_by_tool_mode() {
        let manager = full_registry();
        let allowlist = preset_tools_for_mode(MINIMAL).expect("minimal 预设");
        manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_allowed(allowlist.clone());
        let catalog = {
            let guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            project_tool_catalog(&guard, ToolMode::Core, &sighted_model())
        };

        assert_eq!(catalog.mode, ToolMode::Core);
        for name in &allowlist {
            assert_eq!(reason(&catalog, name), None, "{name} 在 minimal 名单内应可用");
        }
        for name in ["read_image", "web_fetch", "a2ui", "todo_write"] {
            assert_eq!(
                reason(&catalog, name),
                Some(ToolUnavailableReason::ExcludedByToolMode),
                "{name} 不在 minimal 名单内"
            );
        }

        assert!(ToolMode::from_runtime_mode(Some("minimal:b")).is_err());
        assert!(ToolMode::from_runtime_mode(Some("minimal:c")).is_err());
    }

    #[test]
    fn global_ceiling_wins_over_session_mode() {
        let manager = full_registry();
        {
            let mut guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.set_allowed(vec!["read".to_string(), "exec_command".to_string()]);
            guard.set_global_allowed(Some(vec!["read".to_string()]));
        }
        let catalog = standard_catalog(&manager, &sighted_model());

        assert_eq!(reason(&catalog, "read"), None);
        assert_eq!(
            reason(&catalog, "exec_command"),
            Some(ToolUnavailableReason::ExcludedByGlobalCeiling),
            "两层都排除时只报更严的全局天花板"
        );
        assert_eq!(
            reason(&catalog, "write"),
            Some(ToolUnavailableReason::ExcludedByGlobalCeiling)
        );

        manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_global_allowed(None);
        let relaxed = standard_catalog(&manager, &sighted_model());
        assert_eq!(
            reason(&relaxed, "exec_command"),
            None,
            "天花板放开后名单内工具恢复可用"
        );
        assert_eq!(
            reason(&relaxed, "write"),
            Some(ToolUnavailableReason::ExcludedByToolMode)
        );
    }

    #[test]
    fn catalog_is_a_stable_sorted_snapshot() {
        let manager = full_registry();
        let catalog = standard_catalog(&manager, &sighted_model());
        let names: Vec<&str> = catalog.entries.iter().map(|e| e.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "条目必须按名字升序");
        let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "条目不得重名");
        for entry in &catalog.entries {
            assert!(
                !entry.summary.contains('\n'),
                "{} 的简述必须单行",
                entry.name
            );
            assert!(entry.summary.chars().count() <= SUMMARY_MAX_CHARS);
        }

        let again = standard_catalog(&manager, &sighted_model());
        assert_eq!(catalog, again);
    }

    #[test]
    fn summaries_take_the_first_line_and_truncate_on_char_boundary() {
        assert_eq!(summarize("  第一行\n第二行  "), "第一行");
        assert_eq!(summarize(""), "");
        let long = "中".repeat(SUMMARY_MAX_CHARS + 10);
        let short = summarize(&long);
        assert_eq!(short.chars().count(), SUMMARY_MAX_CHARS);
        assert!(short.ends_with('…'));
    }
}
