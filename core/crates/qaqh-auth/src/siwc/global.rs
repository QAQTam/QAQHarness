
use std::sync::{Arc, OnceLock};

use crate::siwc::manager::SiwcManager;

static MANAGER: OnceLock<Arc<SiwcManager>> = OnceLock::new();

pub fn install_manager(manager: Arc<SiwcManager>) {
    let _ = MANAGER.set(manager);
}

pub fn manager() -> Option<Arc<SiwcManager>> {
    MANAGER.get().map(Arc::clone)
}
