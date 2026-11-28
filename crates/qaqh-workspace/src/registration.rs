//! ToolManager 初始化构造器。
//!
//! 各模块的 `register()` 在此组装。外部注册器通过 `extra_registrars` 注入。

use super::ToolManager;
// use super::journal;
use super::read_image;
use super::web;

use super::apply_patch;
use super::confirm_apply;
use super::copy_range;
use super::file_glob;
use super::file_mutate;
use super::file_query;
use super::grep_tool;

use super::ask_user;
use super::todo;

use super::skill;

use super::visualize;

/// 工具注册器函数签名。
///
/// v4.5 P2-1b：从裸 `fn` 指针改为可捕获状态的 `Arc<dyn Fn>`——会话工具面
/// （subagent/gitx/todo/goal）的宿主 `Arc<dyn *Host>` 在注册期闭包内显式
/// 注入工具实例，全仓不再存在进程级 `OnceLock` 动态宿主反向槽。
pub type ToolRegistrar = std::sync::Arc<dyn Fn(&mut ToolManager) + Send + Sync>;

/// 构造并注册全部工具 handler，返回初始化后的 ToolManager。
/// `extra_registrars` 允许外部 crate（如 qaqh-subagent）注入工具。
/// `todo_host` 是 todo 工具面的状态权威端口（注册期显式注入，无全局槽）。
///
/// P0-2：manager 持有一份**会话私有** [`qaqh_file_tools::FileRuntime`]（账本 +
/// 读缓存），全部文件工具共享同一 `Arc`；进程级 `LEDGER`/`file_cache` 单例与
/// 门面线程态钩子（`hooks::set_ambient_provider` 等 OnceLock<fn()>）已随旧
/// 「执行线程 ambient 视图」前提一并退役。
pub fn build_tool_manager(
    extra_registrars: &[ToolRegistrar],
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
) -> ToolManager {
    let files = std::sync::Arc::new(qaqh_file_tools::FileRuntime::default());
    let mut mgr = ToolManager::new();
    mgr.set_file_runtime(files);
    register_v1_tools(&mut mgr, extra_registrars, todo_host);
    mgr
}

/// v1 注册序列（`build_tool_manager` 与 `build_session_tool_surface` 共用）。
fn register_v1_tools(
    mgr: &mut ToolManager,
    extra_registrars: &[ToolRegistrar],
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
) {
    qaqh_process_tools::exec_session::register(mgr);
    web::register(mgr);

    let files = std::sync::Arc::clone(mgr.file_runtime());
    crate::edit::register(mgr, &files);
    file_mutate::register(mgr, &files);
    file_query::register(mgr, &files);
    file_glob::register(mgr);
    apply_patch::register(mgr, &files);
    copy_range::register(mgr, &files);
    grep_tool::register(mgr, &files);
    confirm_apply::register(mgr, &files);
    todo::register(mgr, todo_host);
    ask_user::register(mgr);
    read_image::register(mgr);
    skill::register(mgr);
    visualize::register(mgr);
    mgr.register_tool_search();

    for reg in extra_registrars {
        reg(mgr);
    }
}

/// v4.9 P4-3：一次装配产出 v1 manager + v2 [`NativeToolRegistry`]。
///
/// 基础 v2 面 = file 十件 + process 两件 + workspace 八件（tool_search 以
/// `Weak` 回指 manager，避免 manager→registry→tool→manager 强环）；
/// `extra_v2_tools` 由宿主按会话画像注入（gitx/subagent/goal/task，qaqh-runtime
/// `SessionToolHosts::v2_tools`）。两代共用同一 `Arc<FileRuntime>` 账本。
pub fn build_session_tool_surface(
    extra_registrars: &[ToolRegistrar],
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
    extra_v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool>,
) -> SessionToolSurface {
    let files = std::sync::Arc::new(qaqh_file_tools::FileRuntime::default());
    let mut mgr = ToolManager::new();
    mgr.set_file_runtime(std::sync::Arc::clone(&files));
    register_v1_tools(&mut mgr, extra_registrars, std::sync::Arc::clone(&todo_host));

    // ── v2 权威面 ──
    let manager = std::sync::Arc::new(std::sync::Mutex::new(mgr));
    let mut v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool> = Vec::new();
    v2_tools.extend(qaqh_file_tools::v2::v2_tools(&files));
    v2_tools.extend(qaqh_process_tools::v2::v2_tools());
    v2_tools.extend(crate::v2::v2_tools(
        std::sync::Arc::clone(&todo_host),
        std::sync::Arc::downgrade(&manager),
    ));
    v2_tools.extend(extra_v2_tools);
    let registry = qaqh_tool_core::v2::NativeToolRegistry::build(v2_tools)
        .expect("v2 registry names are unique across tool groups");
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
    use super::build_tool_manager;

    #[test]
    fn default_registry_exposes_the_formal_tool_vocabulary() {
        let host = std::sync::Arc::new(crate::todo::MemoryTodoHost::default());
        let names: Vec<String> = build_tool_manager(&[], host)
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
