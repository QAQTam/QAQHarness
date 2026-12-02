
use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, GetSidSubAuthorityCount,
    GetTokenInformation, LUA_TOKEN, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSID,
    SE_PRIVILEGE_ENABLED, SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
    TOKEN_APPCONTAINER_INFORMATION, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION,
    TOKEN_GROUPS, TOKEN_IMPERSONATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
    TokenAppContainerSid, TokenCapabilities, TokenElevation, TokenUser, WRITE_RESTRICTED,
};
use windows::core::{PCWSTR, Result, w};

const SE_GROUP_ENABLED: u32 = 0x0000_0004;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateLowBoxToken(
        token_handle: *mut HANDLE,
        existing_token_handle: HANDLE,
        desired_access: u32,
        object_attributes: *const core::ffi::c_void,
        package_sid: *const core::ffi::c_void,
        capability_count: u32,
        capabilities: *const core::ffi::c_void,
        handle_count: u32,
        handles: *const core::ffi::c_void,
    ) -> windows::core::HRESULT;
}

pub struct Token(HANDLE);

unsafe impl Send for Token {}
unsafe impl Sync for Token {}

impl Token {
    pub fn handle(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn create_restricted_token(restricting_sids: &[Vec<u8>]) -> Result<Token> {
    unsafe {
        let mut h_base = HANDLE::default();

        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            &mut h_base,
        )?;
        let _base = HandleGuard(h_base);

        let entries: Vec<SID_AND_ATTRIBUTES> = restricting_sids
            .iter()
            .map(|bytes| SID_AND_ATTRIBUTES {
                Sid: windows::Win32::Security::PSID(bytes.as_ptr() as *mut core::ffi::c_void),
                Attributes: 0,
            })
            .collect();

        let mut h_low = HANDLE::default();
        CreateRestrictedToken(
            h_base,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED,
            None,
            None,
            Some(&entries),
            &mut h_low,
        )?;

        enable_change_notify(h_low)?;
        Ok(Token(h_low))
    }
}

pub fn create_lowbox_token(package_sid: &[u8]) -> Result<Token> {
    create_lowbox_token_with_capabilities(package_sid, &[])
}

pub fn create_lowbox_token_with_capabilities(
    package_sid: &[u8],
    capability_sids: &[Vec<u8>],
) -> Result<Token> {
    unsafe {
        let mut h_base = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_IMPERSONATE
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            &mut h_base,
        )?;
        let _base = HandleGuard(h_base);

        let caps: Vec<SID_AND_ATTRIBUTES> = capability_sids
            .iter()
            .map(|s| SID_AND_ATTRIBUTES {
                Sid: PSID(s.as_ptr() as *const core::ffi::c_void as *mut _),
                Attributes: SE_GROUP_ENABLED,
            })
            .collect();

        let mut h_low = HANDLE::default();
        let nt = NtCreateLowBoxToken(
            &mut h_low,
            h_base,
            (TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_IMPERSONATE
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID)
                .0,
            std::ptr::null(),
            package_sid.as_ptr() as *const core::ffi::c_void,
            caps.len() as u32,

            if caps.is_empty() {
                std::ptr::null()
            } else {
                caps.as_ptr() as *const core::ffi::c_void
            },
            0,
            std::ptr::null(),
        );
        if nt.0 < 0 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                nt.0,
            )));
        }
        enable_change_notify(h_low)?;
        Ok(Token(h_low))
    }
}

pub fn token_capabilities(token: HANDLE) -> Result<Vec<(Vec<u8>, u32)>> {
    query_sid_and_attrs(token, TokenCapabilities)
}

pub fn token_app_container_sid(token: HANDLE) -> Result<Vec<u8>> {
    unsafe {
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenAppContainerSid, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(
            token,
            TokenAppContainerSid,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            len,
            &mut len,
        )?;
        let psid = (*(buf.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION)).TokenAppContainer;
        let count = *GetSidSubAuthorityCount(psid) as usize;
        Ok(std::slice::from_raw_parts(psid.0 as *const u8, 8 + 4 * count).to_vec())
    }
}

fn query_sid_and_attrs(
    token: HANDLE,
    class: windows::Win32::Security::TOKEN_INFORMATION_CLASS,
) -> Result<Vec<(Vec<u8>, u32)>> {
    unsafe {
        let mut len = 0u32;
        let _ = GetTokenInformation(token, class, None, 0, &mut len);
        if len == 0 {
            return Ok(vec![]);
        }
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(
            token,
            class,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            len,
            &mut len,
        )?;
        let tg = &*(buf.as_ptr() as *const TOKEN_GROUPS);
        let mut out = Vec::with_capacity(tg.GroupCount as usize);
        for entry in tg.Groups.iter().take(tg.GroupCount as usize) {
            let psid = entry.Sid;
            let count = *GetSidSubAuthorityCount(psid) as usize;
            let bytes = std::slice::from_raw_parts(psid.0 as *const u8, 8 + 4 * count);
            out.push((bytes.to_vec(), entry.Attributes));
        }
        Ok(out)
    }
}

fn enable_change_notify(token: HANDLE) -> Result<()> {
    unsafe {
        let mut luid = LUID::default();
        LookupPrivilegeValueW(PCWSTR::null(), w!("SeChangeNotifyPrivilege"), &mut luid)?;
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };

        let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        Ok(())
    }
}

pub fn process_user_sid() -> Result<Vec<u8>> {
    unsafe {
        let mut h = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h)?;
        let _g = HandleGuard(h);
        let mut len = 0u32;
        let _ = GetTokenInformation(h, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(
            h,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            len,
            &mut len,
        )?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let psid = tu.User.Sid;
        let count = *GetSidSubAuthorityCount(psid) as usize;
        Ok(std::slice::from_raw_parts(psid.0 as *const u8, 8 + 4 * count).to_vec())
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut h = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h).is_err() {
            return false;
        }
        let _g = HandleGuard(h);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        if GetTokenInformation(
            h,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_err()
        {
            return false;
        }
        elevation.TokenIsElevated != 0
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
