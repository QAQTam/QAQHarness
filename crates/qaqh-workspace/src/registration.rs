//! ToolManager 装配器（v4.9 P4-4 终局形态）。
//!
//! v1 `register_*` 注册器与 `ToolRegistrar` 注入面已处决：模型面与执行面
//! 唯一事实源是 v2 [`NativeToolRegistry`]。装配 = 收集 v2 工具 → 构建
//! registry → 注入 manager（描述符投影 + FileRuntime 账本）。

use super::ToolManager;

/// v4.9 P4-4：进程级基础面（file 10 + process 2 + workspace 8 v2；tool_search
/// 以 `Weak` 回指 manager，避免 manager→registry→tool→manager 强环）。
/// 返回 `Arc`：`tool_search` 的 Weak 升级与 daemon 快照面共用同一实例。
pub fn build_tool_manager(
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
) -> std::sync::Arc<std::sync::Mutex<ToolManager>> {
    build_session_tool_surface(todo_host, Vec::new()).manager
}

/// v4.9 P4-3（P4-4 重写）：一次装配产出 v2-only manager + [`NativeToolRegistry`]。
///
/// 基础 v2 面 = file 十件 + process 两件 + workspace 八件；`extra_v2_tools`
/// 由宿主按会话画像注入（gitx/subagent/goal/task，qaqh-runtime
/// `SessionToolHosts::v2_tools`）。全部工具共享同一 `Arc<FileRuntime>` 账本。
pub fn build_session_tool_surface(
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
    extra_v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool>,
) -> SessionToolSurface {
    let files = std::sync::Arc::new(qaqh_file_tools::FileRuntime::default());
    let mut mgr = ToolManager::new();
    mgr.set_file_runtime(std::sync::Arc::clone(&files));

    let manager = std::sync::Arc::new(std::sync::Mutex::new(mgr));
    let mut v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool> = Vec::new();
    v2_tools.extend(qaqh_file_tools::v2::v2_tools(&files));
    v2_tools.extend(qaqh_process_tools::v2::v2_tools());
    v2_tools.extend(crate::v2::v2_tools(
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

/// v4.9 P4-3：manager + Native 注册表成对产出（assembly 直通 port/executor）。
pub struct SessionToolSurface {
    /// 会话 manager（port 与执行器共享同一实例）。
    pub manager: std::sync::Arc<std::sync::Mutex<ToolManager>>,
    /// 权威 Native 注册表（冻结面与调度的唯一事实源）。
    pub registry: qaqh_tool_core::v2::NativeToolRegistry,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_registry_exposes_the_formal_tool_vocabulary() {
        let host = std::sync::Arc::new(crate::todo::MemoryTodoHost::default());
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
                "tool_search",
                "visualize",
                "web_fetch",
                "write",
                "write_stdin",
            ]
        );
    }
}
