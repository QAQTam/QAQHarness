//! ToolManager lifecycle + process-manager access（v4.9 P4-4 终局形态）。
//!
//! P0-2 终局形态：本模块**零线程局部状态、零 ambient 视图**。生产执行
//! 链是 `WorkspaceToolPort` 持有会话私有 manager 并显式构造
//! `ToolCallContext`（见 `execution::dispatch_authorized_v2`）。
//! 本模块只剩进程级快照面（daemon `skills.list_tools` 等基础设施查询用的
//! `TOOL_MANAGER`，现以 `Arc` 持有——tool_search v2 的 Weak 升级共享同一
//! 实例）与装配入口 [`init_tools`]。
//!
//! serve/CLI 的显式入口参数类型 [`ToolCtx`] 留守于此（它本身不是线程态——
//! 是调用方逐调用组装的参数；`sandbox` 字段显式携带，不再读线程态）。

use qaqh_types::ToolDef;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

static TOOL_MANAGER: OnceLock<Arc<Mutex<crate::ToolManager>>> = OnceLock::new();

pub(crate) fn with_manager<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut crate::ToolManager) -> R,
{
    let mgr = TOOL_MANAGER.get()?;
    let mut guard = lock_manager(mgr);
    Some(f(&mut guard))
}

fn lock_manager(
    manager: &Mutex<crate::ToolManager>,
) -> std::sync::MutexGuard<'_, crate::ToolManager> {
    match manager.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::warn!("[TOOLS] ToolManager Mutex poisoned — recovering with into_inner()");
            poisoned.into_inner()
        }
    }
}

/// 进程快照 manager 的裸访问（serve/CLI 显式入口用）。未初始化返回 `None`。
pub fn process_manager() -> Option<&'static Mutex<crate::ToolManager>> {
    TOOL_MANAGER.get().map(|arc| arc.as_ref())
}

/// 进程快照 manager 的 Arc 视图（v2 调度入口需要；与 `tool_search` 的
/// Weak 升级共享同一实例）。
pub fn process_manager_arc() -> Option<Arc<Mutex<crate::ToolManager>>> {
    TOOL_MANAGER.get().cloned()
}

/// 运行时重设工具白名单（工具模式 Standard/Minimal/Custom 的入口）。
/// 空列表 = 全量（标准模式）；未知名自动剔除并 warn（复用 apply_init 语义）。
pub fn set_allowed_tools(tools: Vec<String>) {
    with_manager(|manager| manager.set_allowed(tools));
}

/// Initialize the process-global tool manager（v2-only 基础面装配）。
pub fn init_tools(
    allowed_tools: Vec<String>,
    todo_host: std::sync::Arc<dyn crate::todo::TodoHost>,
) {
    let manager = crate::registration::build_tool_manager(todo_host);
    let _ = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .apply_init(allowed_tools);
    let _ = TOOL_MANAGER.set(manager);
    log::info!("qaqh: tool manager inited ({} tools)", all_tools().len());
}

/// Return the canonical workspace root used for authorization and execution.
///
/// 显式化后仅剩 serve/CLI 入口的「进程工作目录」兜底语义——`workspace_root`
/// 为空或 "." 时回落 cwd。
pub(crate) fn active_workspace_root() -> PathBuf {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::permission::resolve_target_path(root)
}

pub fn all_tools() -> Vec<ToolDef> {
    with_manager(|manager| manager.filtered_defs()).unwrap_or_default()
}

/// 查询 handler 声明的能力类别（权限决策单一事实源）。
/// 未注册/未初始化返回 None——调用方回退保守默认（Write）。
pub fn lookup_category(name: &str) -> Option<crate::permission::ToolCategory> {
    with_manager(|manager| manager.category_of(name)).flatten()
}

/// Tool names from the **process** manager. Used by daemon-side snapshots
/// (e.g. `skills.list_tools`) that must stay stable while session ports run
/// their own managers.
pub fn process_all_tool_names() -> Vec<String> {
    with_manager(|manager| {
        manager
            .all_defs()
            .into_iter()
            .map(|definition| definition.function.name)
            .collect()
    })
    .unwrap_or_default()
}

/// serve/CLI 的显式工具执行入口参数（PR-3-2 / D5-G2）：调用方逐调用组装，
/// 不改任何进程/线程状态。`sandbox` 显式携带。
#[derive(Clone, Debug)]
pub struct ToolCtx {
    pub session_id: String,
    pub permission_level: u8,
    /// Workspace root for this execution. `None` = 进程 cwd（CLI 场景）。
    pub workspace_root: Option<String>,
    /// 生效沙箱模式。`None` = Main。
    pub sandbox: Option<crate::tool_api::SandboxMode>,
}

impl ToolCtx {
    /// Context for an already-admitted caller (CLI/tests): full permission,
    /// current process workspace, Main sandbox.
    pub fn admitted(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            permission_level: 3,
            workspace_root: None,
            sandbox: None,
        }
    }
}
