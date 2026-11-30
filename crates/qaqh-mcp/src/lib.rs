
pub mod bridge;
pub mod connection;
pub mod error;
pub mod gateway;
pub mod manager;
pub mod sanitize;

#[doc(hidden)]
pub mod adapter;

pub use bridge::shutdown_global;

pub use connection::{
    CallGuard, ClientService, ConnStatus, ConnectFactory, ConnectFuture, LifecycleSettings,
    ServerConnection,
};
pub use error::{McpError, McpErrorKind};
pub use gateway::{
    GwCallOutcome, GwToolInfo, GatewayTransport, McpCallArgs, McpCallTool, McpListArgs,
    McpListTool, ManagerTransport, MCP_CALL_TOOL, MCP_LIST_TOOL, default_blob_store,
};
pub use manager::McpManager;
pub use sanitize::redact_secrets;

pub const CRATE_PURPOSE: &str = "QAQ-Harness MCP client support";

use std::sync::{Arc, OnceLock, RwLock};

fn manager_slot_raw() -> &'static RwLock<Arc<McpManager>> {
    static MANAGER_SLOT: OnceLock<RwLock<Arc<McpManager>>> = OnceLock::new();

    MANAGER_SLOT.get_or_init(|| RwLock::new(McpManager::disabled()))
}

pub fn manager_slot() -> Arc<McpManager> {
    manager_slot_raw()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub fn install_manager(manager: Arc<McpManager>) -> Arc<McpManager> {
    let mut slot = manager_slot_raw()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::replace(&mut *slot, manager)
}
