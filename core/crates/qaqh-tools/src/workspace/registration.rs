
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
        assert_eq!(
            names,
            vec![
                "apply_patch",
                "ask",
                "confirm_apply",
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
                "visualize",
                "web_fetch",
                "write",
                "write_stdin",
            ]
        );
    }
}
