
use qaqh_tool_core::ToolDef;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

static TOOL_MANAGER: OnceLock<Arc<Mutex<crate::workspace::ToolManager>>> = OnceLock::new();

pub(crate) fn with_manager<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut crate::workspace::ToolManager) -> R,
{
    let mgr = TOOL_MANAGER.get()?;
    let mut guard = lock_manager(mgr);
    Some(f(&mut guard))
}

fn lock_manager(
    manager: &Mutex<crate::workspace::ToolManager>,
) -> std::sync::MutexGuard<'_, crate::workspace::ToolManager> {
    match manager.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::warn!("[TOOLS] ToolManager Mutex poisoned — recovering with into_inner()");
            poisoned.into_inner()
        }
    }
}

pub fn process_manager() -> Option<&'static Mutex<crate::workspace::ToolManager>> {
    TOOL_MANAGER.get().map(|arc| arc.as_ref())
}

pub fn process_manager_arc() -> Option<Arc<Mutex<crate::workspace::ToolManager>>> {
    TOOL_MANAGER.get().cloned()
}

pub fn set_allowed_tools(tools: Vec<String>) {
    with_manager(|manager| manager.set_allowed(tools));
}

pub fn init_tools(
    allowed_tools: Vec<String>,
    todo_host: std::sync::Arc<dyn crate::workspace::todo::TodoHost>,
) {
    let manager = crate::workspace::registration::build_tool_manager(todo_host);
    let _ = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .apply_init(allowed_tools);
    let _ = TOOL_MANAGER.set(manager);
    log::info!("qaqh: tool manager inited ({} tools)", all_tools().len());
}

pub(crate) fn active_workspace_root() -> PathBuf {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::workspace::permission::resolve_target_path(root)
}

pub fn all_tools() -> Vec<ToolDef> {
    with_manager(|manager| manager.filtered_defs()).unwrap_or_default()
}

pub fn lookup_category(name: &str) -> Option<crate::workspace::permission::ToolCategory> {
    with_manager(|manager| manager.category_of(name)).flatten()
}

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

#[derive(Clone, Debug)]
pub struct ToolCtx {
    pub session_id: String,
    pub permission_level: u8,

    pub workspace_root: Option<String>,

    pub sandbox: Option<crate::workspace::tool_api::SandboxMode>,
}

impl ToolCtx {

    pub fn admitted(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            permission_level: 3,
            workspace_root: None,
            sandbox: None,
        }
    }
}
