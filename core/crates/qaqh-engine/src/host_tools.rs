use std::sync::{Arc, RwLock};

use qaqh_tool_core::ToolInteractionHost;
use qaqh_tool_core::v2::ErasedAsyncTool;

pub type HostToolFactory =
    Arc<dyn Fn(Option<Arc<dyn ToolInteractionHost>>) -> Vec<ErasedAsyncTool> + Send + Sync>;

static HOST_TOOL_FACTORIES: RwLock<Vec<HostToolFactory>> = RwLock::new(Vec::new());

/// Installs a single host tool factory (replaces prior list; used by FFI bridges).
pub fn install_host_tool_factory(factory: HostToolFactory) {
    let mut guard = HOST_TOOL_FACTORIES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.clear();
    guard.push(factory);
}

/// Appends an external capability tool factory (e.g. `qaqh-github-tools`) without clobbering others.
pub fn register_host_tool_factory(factory: HostToolFactory) {
    let mut guard = HOST_TOOL_FACTORIES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.push(factory);
}

pub(crate) fn build_host_tools(
    interaction_host: Option<Arc<dyn ToolInteractionHost>>,
) -> Vec<ErasedAsyncTool> {
    let factories = HOST_TOOL_FACTORIES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut out = Vec::new();
    for factory in factories {
        out.extend(factory(interaction_host.clone()));
    }
    out
}
