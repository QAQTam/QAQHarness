use std::sync::Arc;

use qaqh_config_schema::provider::ModelCapabilities;
use qaqh_engine::tool_registration::{build_tool_manager, preset_tools_for_mode};
use qaqh_protocol::{ToolCatalog, ToolMode, ToolUnavailableReason};
use qaqh_tool_core::tool_mode::MINIMAL;
use qaqh_tools::workspace::manager::catalog::project_tool_catalog;
use qaqh_tools::workspace::todo::MemoryTodoHost;
use qaqh_tools::workspace::ToolManager;

fn full_registry() -> Arc<std::sync::Mutex<ToolManager>> {
    build_tool_manager(Arc::new(MemoryTodoHost::default()))
}

fn sighted_model() -> ModelCapabilities {
    ModelCapabilities {
        tool_calls: true,
        image_input: true,
        native_web_search: false,
        reasoning: false,
        deferred_tools: Default::default(),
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
    for name in ["read", "grep", "exec_command", "write"] {
        assert_eq!(reason(&catalog, name), None, "{name} 不该被视觉能力牵连");
    }

    let sighted = standard_catalog(&manager, &sighted_model());
    assert_eq!(reason(&sighted, "read_image"), None);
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
    assert_eq!(catalog.available().count(), 0, "无工具调用能力时不允许任何工具可用");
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
    assert_eq!(reason(&relaxed, "exec_command"), None, "天花板放开后名单内工具恢复可用");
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
        assert!(!entry.summary.contains('\n'), "{} 的简述必须单行", entry.name);
        assert!(entry.summary.chars().count() <= 160);
    }

    let again = standard_catalog(&manager, &sighted_model());
    assert_eq!(catalog, again);
}
