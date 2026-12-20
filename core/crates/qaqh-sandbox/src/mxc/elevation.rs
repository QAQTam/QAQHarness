//! Process elevation query used by the preflight report (`elevated` is
//! informational only; MXC ProcessContainer does not depend on the caller's
//! elevation). Uses the minimal Win32 token query directly.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Whether the current process token is elevated. A failed query reports
/// `false` (informational only; never a security gate).
pub(crate) fn is_process_elevated() -> bool {
    // SAFETY: pseudo-handle from GetCurrentProcess is always valid for
    // OpenProcessToken; the output handle is closed exactly once below and the
    // TOKEN_ELEVATION buffer matches the size passed to GetTokenInformation.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut _),
            size,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && returned == size && elevation.TokenIsElevated != 0
    }
}
