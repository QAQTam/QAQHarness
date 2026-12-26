
use qaqh_protocol::{
    ToolAvailability, ToolCapabilityConstraints, ToolCatalog, ToolCatalogEntry, ToolConcurrency,
    ToolGroup, ToolOrigin, ToolRiskLevel, ToolUnavailableReason,
};
use qaqh_tool_core::ToolExposure;
use qaqh_tool_core::tool_api::ToolDescriptor;
use qaqh_config_schema::provider::ModelCapabilities;
use qaqh_config_schema::policy::ToolCategory;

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
    use super::*;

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
