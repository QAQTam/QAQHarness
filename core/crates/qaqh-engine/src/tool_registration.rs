use std::sync::{Arc, Mutex, OnceLock};

use qaqh_tool_core::v2::{ErasedAsyncTool, NativeToolRegistry};
pub use qaqh_tools::workspace::registration::SessionToolSurface;
use qaqh_tools::workspace::todo::{MemoryTodoHost, TodoHost};
use qaqh_tools::workspace::ToolManager;

pub fn build_tool_manager(todo_host: Arc<dyn TodoHost>) -> Arc<Mutex<ToolManager>> {
    build_session_tool_surface(todo_host, Vec::new()).manager
}

pub fn build_session_tool_surface(
    todo_host: Arc<dyn TodoHost>,
    extra_v2_tools: Vec<ErasedAsyncTool>,
) -> SessionToolSurface {
    let files = Arc::new(qaqh_tool_fs::FileRuntime::default());
    let mut mgr = ToolManager::new();
    mgr.set_file_hash_lookup(Arc::clone(&files) as Arc<dyn qaqh_tool_core::path_util::FileHashLookup>);
    let manager = Arc::new(Mutex::new(mgr));

    let mut v2_tools: Vec<ErasedAsyncTool> = Vec::new();
    #[cfg(feature = "local-fs")]
    v2_tools.extend(qaqh_tool_fs::v2::v2_tools(&files));
    #[cfg(not(feature = "local-fs"))]
    v2_tools.push(qaqh_tool_fs::v2::read_image_tool());
    #[cfg(feature = "local-exec")]
    v2_tools.extend(qaqh_tool_exec::v2::v2_tools());
    v2_tools.extend(qaqh_tools::workspace::v2::v2_tools(
        todo_host,
        Arc::downgrade(&manager),
    ));
    v2_tools.extend(extra_v2_tools);
    let registry = NativeToolRegistry::build(v2_tools)
        .expect("v2 registry names are unique across tool groups");
    manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .install_native_registry(registry.clone());
    SessionToolSurface { manager, registry }
}

pub fn preset_tools_for_mode(mode: &str) -> Option<Vec<String>> {
    static REGISTRY: OnceLock<NativeToolRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(|| {
        let host = Arc::new(MemoryTodoHost::default());
        let mut extra = Vec::new();
        #[cfg(feature = "explore")]
        extra.push(ErasedAsyncTool::erase(qaqh_tool_explore::ExploreTool));
        build_session_tool_surface(host, extra).registry
    });
    registry.preset_names(mode)
}
