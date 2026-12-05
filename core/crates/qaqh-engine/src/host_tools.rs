use std::sync::{Arc, RwLock};

use qaqh_tool_core::v2::ErasedAsyncTool;

/// 宿主运行时注入的原生工具工厂（如 Android 移动端通过 UniFFI 回调桥注入的本机能力工具）。
pub type HostToolFactory = Arc<dyn Fn() -> Vec<ErasedAsyncTool> + Send + Sync>;

static HOST_TOOL_FACTORY: RwLock<Option<HostToolFactory>> = RwLock::new(None);

pub fn install_host_tool_factory(factory: HostToolFactory) {
    let mut guard = HOST_TOOL_FACTORY
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(factory);
}

pub(crate) fn build_host_tools() -> Vec<ErasedAsyncTool> {
    let factory = HOST_TOOL_FACTORY
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    factory.map(|f| f()).unwrap_or_default()
}
