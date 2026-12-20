
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Capability {
    pub backend: &'static str,
    pub filesystem_write_isolation: bool,
    pub network_isolation: bool,
    pub process_hardening: bool,
    pub available: bool,
    pub elevated: bool,
    pub detail: String,
}

pub fn detect() -> Capability {
    // B1/P0-8：写隔离只有在当前进程 preflight 实测通过后才可宣称。本结构体未接入
    // 隔离证明，因此与 `SandboxCapabilities` 共用同一 fail-closed 能力缓存。
    #[cfg(feature = "host")]
    let filesystem_write_isolation =
        crate::preflight::cached_write_isolation_verified().unwrap_or(false);
    #[cfg(not(feature = "host"))]
    let filesystem_write_isolation = false;
    Capability {
        backend: "windows_restricted_token",
        filesystem_write_isolation,

        network_isolation: false,
        process_hardening: true,
        available: cfg!(windows),
        elevated: crate::win::token::is_elevated(),
        detail: "token plane: WRITE_RESTRICTED + capability-SID DACL + private desktop".into(),
    }
}
