
use super::ToolManager;

pub fn build_tool_manager(
    todo_host: std::sync::Arc<dyn crate::workspace::todo::TodoHost>,
) -> std::sync::Arc<std::sync::Mutex<ToolManager>> {
    build_session_tool_surface(todo_host, Vec::new()).manager
}

pub fn build_session_tool_surface(
    todo_host: std::sync::Arc<dyn crate::workspace::todo::TodoHost>,
    extra_v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool>,
) -> SessionToolSurface {
    let files = std::sync::Arc::new(crate::file::FileRuntime::default());
    let mut mgr = ToolManager::new();
    mgr.set_file_runtime(std::sync::Arc::clone(&files));

    let manager = std::sync::Arc::new(std::sync::Mutex::new(mgr));
    let mut v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool> = Vec::new();
    #[cfg(feature = "local-fs")]
    v2_tools.extend(crate::file::v2::v2_tools(&files));
    #[cfg(not(feature = "local-fs"))]
    v2_tools.push(crate::file::v2::read_image_tool());
    #[cfg(feature = "local-exec")]
    v2_tools.extend(crate::process::v2::v2_tools());
    v2_tools.extend(crate::workspace::v2::v2_tools(
        todo_host,
        std::sync::Arc::downgrade(&manager),
    ));
    v2_tools.extend(extra_v2_tools);
    let registry = qaqh_tool_core::v2::NativeToolRegistry::build(v2_tools)
        .expect("v2 registry names are unique across tool groups");
    manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .install_native_registry(registry.clone());
    SessionToolSurface {
        manager,
        registry,
    }
}

pub struct SessionToolSurface {

    pub manager: std::sync::Arc<std::sync::Mutex<ToolManager>>,

    pub registry: qaqh_tool_core::v2::NativeToolRegistry,
}

pub fn preset_tools_for_mode(mode: &str) -> Option<Vec<String>> {
    static REGISTRY: std::sync::OnceLock<qaqh_tool_core::v2::NativeToolRegistry> =
        std::sync::OnceLock::new();
    let registry = REGISTRY.get_or_init(|| {
        let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
        build_session_tool_surface(host, Vec::new()).registry
    });
    registry.preset_names(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_registry_exposes_the_formal_tool_vocabulary() {
        let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
        let manager = build_tool_manager(host);
        let guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let names: Vec<String> = guard
            .all_defs()
            .into_iter()
            .map(|def| def.function.name)
            .collect();
        let mut expected = vec![
            "a2ui",
            "apply_patch",
            "ask",
            "copy_range",
            "delete",
            "edit",
            "exec_command",
            "glob",
            "grep",
            "read",
            "read_image",
            "search",
            "skill_list",
            "todo_update",
            "todo_write",
            "tool_call",
            "tool_search",
            "web_fetch",
            "write",
            "write_stdin",
        ];
        if cfg!(feature = "explore") {
            expected.push("explore");
            expected.sort();
        }
        assert_eq!(names, expected);
    }

    #[test]
    fn self_declared_tool_mode_membership_matches_preset_contracts() {
        let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
        let surface = build_session_tool_surface(host, Vec::new());
        let reg = &surface.registry;

        let mut expected_ptc = vec![
            "apply_patch",
            "copy_range",
            "edit",
            "exec_command",
            "glob",
            "grep",
            "read",
            "read_image",
            "write",
            "write_stdin",
        ];
        if cfg!(feature = "explore") {
            expected_ptc.push("explore");
            expected_ptc.sort();
        }
        assert_eq!(reg.ptc_wrapped_names(), expected_ptc);
        let mut expected_std = vec![
            "a2ui",
            "apply_patch",
            "edit",
            "exec_command",
            "glob",
            "grep",
            "read",
            "skill_list",
            "todo_update",
            "todo_write",
            "tool_call",
            "tool_search",
            "write",
            "write_stdin",
        ];
        if cfg!(feature = "explore") {
            expected_std.push("explore");
            expected_std.sort();
        }
        assert_eq!(reg.standard_direct_names(), expected_std);
        let mut expected_min = vec![
            "edit",
            "exec_command",
            "glob",
            "grep",
            "read",
            "write",
            "write_stdin",
        ];
        if cfg!(feature = "explore") {
            expected_min.push("explore");
            expected_min.sort();
        }
        assert_eq!(
            reg.preset_names(qaqh_tool_core::tool_mode::MINIMAL).unwrap(),
            expected_min
        );
        let mut expected_min_b = vec![
            "edit",
            "exec_command",
            "glob",
            "grep",
            "read",
            "write_stdin",
        ];
        if cfg!(feature = "explore") {
            expected_min_b.push("explore");
            expected_min_b.sort();
        }
        assert_eq!(
            reg.preset_names(qaqh_tool_core::tool_mode::MINIMAL_B).unwrap(),
            expected_min_b
        );
        assert_eq!(
            reg.preset_names(qaqh_tool_core::tool_mode::MINIMAL_C).unwrap(),
            vec![
                "edit",
                "exec_command",
                "glob",
                "write_stdin",
            ]
        );
        for name in ["ask", "a2ui", "todo_write", "todo_update"] {
            assert!(reg.is_auto_approve(name), "{name} should declare auto_approve");
        }
        for name in ["read", "edit", "write", "exec_command"] {
            assert!(!reg.is_auto_approve(name), "{name} must not declare auto_approve");
        }
        assert_eq!(
            reg.tool_permission_category("write_stdin", &serde_json::json!({"exec_session_id": "execs_01M8GK93YHA6EN4QKRN4H0V01G"})),
            Some(qaqh_tool_core::permission::ToolCategory::Read)
        );
        assert_eq!(
            reg.tool_permission_category("write_stdin", &serde_json::json!({"exec_session_id": "execs_01M8GK93YHA6EN4QKRN4H0V01G", "chars": "ls\n"})),
            Some(qaqh_tool_core::permission::ToolCategory::Exec)
        );
    }
}
