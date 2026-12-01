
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
    Capability {
        backend: "windows_restricted_token",
        filesystem_write_isolation: true,

        network_isolation: false,
        process_hardening: true,
        available: cfg!(windows),
        elevated: crate::win::token::is_elevated(),
        detail: "token plane: WRITE_RESTRICTED + capability-SID DACL + private desktop".into(),
    }
}
