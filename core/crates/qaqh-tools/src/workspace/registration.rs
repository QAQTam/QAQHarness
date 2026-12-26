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
    let manager = std::sync::Arc::new(std::sync::Mutex::new(ToolManager::new()));
    let mut v2_tools = crate::workspace::v2::v2_tools(
        todo_host,
        std::sync::Arc::downgrade(&manager),
    );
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
    fn workspace_registry_exposes_workspace_tools() {
        let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
        let manager = build_tool_manager(host);
        let guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let names: Vec<String> = guard
            .all_defs()
            .into_iter()
            .map(|def| def.function.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "a2ui",
                "ask",
                "skill_list",
                "todo_update",
                "todo_write",
                "tool_call",
                "tool_search",
            ]
        );
    }
}
