
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, DESKTOP_CONTROL_FLAGS};
use windows::core::{PCWSTR, Result};

pub struct Desktop {
    handle: HANDLE,
    name: String,
}

unsafe impl Send for Desktop {}
unsafe impl Sync for Desktop {}

impl Desktop {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

const SDDL_REVISION_1: u32 = 1;

pub fn create_private_desktop(cap_sid_text: &str) -> Result<Desktop> {

    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    // RestrictedToken tokens keep the caller's TokenUser in the normal SID list and place
    // cap_sid only in TokenRestrictedSids; Windows intersects both checks, so the desktop
    // DACL must grant both or user32.dll fails initialization with 0xC0000142.
    let user_sid = crate::win::token::process_user_sid()?;
    let user_sid_text = crate::win::sid::sid_to_string(&user_sid);
    let sddl = format!("D:(A;;GA;;;{cap_sid_text})(A;;GA;;;{user_sid_text})");
    let sddl_w: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
    let name = format!(
        "sbx-desktop-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        crate::win::events::now_millis()
    );
    let name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();

    unsafe {
        let mut psd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut psd,
            None,
        )?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: psd.0,
            bInheritHandle: false.into(),
        };
        let created = CreateDesktopW(
            PCWSTR(name_w.as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            GENERIC_ALL.0,
            Some(&sa),
        );
        local_free_sd(&psd);
        let hdesk = created?;
        Ok(Desktop {
            handle: HANDLE(hdesk.0 as _),
            name,
        })
    }
}

unsafe fn local_free_sd(psd: &PSECURITY_DESCRIPTOR) {
    unsafe {
        if !psd.0.is_null() {
            use windows::Win32::Foundation::{HLOCAL, LocalFree};
            let _ = LocalFree(Some(HLOCAL(psd.0)));
        }
    }
}
