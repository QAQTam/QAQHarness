//! Variant C interactive ConPTY × PSEC launcher (ADR-0090 M2-2).
//!
//! Host invokes `IsoSessionOps.RunProcessWithOptionsAsync(..., InteractiveConsole=true)`
//! targeting `<helper> __qaqh-sandbox-iso-psec-pty <spec-file>`.
//! Inside the `AgentUser` Utility Session, [`iso_psec_pty_main`] reads & deletes
//! the single-use `postcard` spec (derived from `mxc::plan::build_plan`), creates
//! a PSEC v1.0 security environment via `processmodel.dll`, and spawns the target
//! process with `EXTENDED_STARTUPINFO_PRESENT + PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT`
//! inheriting the `IsoSession` ConPTY (`bInheritHandles=true`, no `CREATE_NO_WINDOW`).

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use qaqh_config_schema::policy::NetworkPolicy;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, STARTUPINFOEXW, STARTUPINFOW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows_core::{HRESULT, PCSTR, PCWSTR, PWSTR};

use super::psec_fb::encode_psec_v1;
use super::{IsoError, IsoErrorCode};

/// Hidden subcommand dispatched by `qaqh_sandbox::helper_main()`.
pub const ISO_PSEC_PTY_SUBCOMMAND: &str = "__qaqh-sandbox-iso-psec-pty";

/// `ProcThreadAttributeSecurityEnvironment` (enum value 35 | PROC_THREAD_ATTRIBUTE_INPUT).
const PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT: usize = 35 | 0x0002_0000;

type PfnCreateProcessSecurityEnvironment = unsafe extern "system" fn(
    sandbox_specification: *const c_void,
    sandbox_specification_size: u32,
    flags: u32,
    process_security_environment: *mut HANDLE,
) -> HRESULT;

type PfnCloseProcessSecurityEnvironment = unsafe extern "system" fn(HANDLE);

/// Single-use `postcard` launch spec built strictly from `mxc::plan::PreparedPlan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IsoPsecLaunchSpec {
    pub(crate) command_line: String,
    pub(crate) cwd: String,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) readwrite: Vec<String>,
    pub(crate) readonly: Vec<String>,
    pub(crate) denied: Vec<String>,
    pub(crate) allow_network: bool,
}

impl IsoPsecLaunchSpec {
    pub(crate) fn from_prepared_plan(plan: &crate::mxc::plan::PreparedPlan) -> Self {
        Self {
            command_line: plan.command_line.clone(),
            cwd: plan.cwd.as_str().to_owned(),
            env: plan.env.clone(),
            readwrite: plan.readwrite.iter().map(|p| p.as_str().to_owned()).collect(),
            readonly: plan.readonly.iter().map(|p| p.as_str().to_owned()).collect(),
            denied: plan.denied.iter().map(|p| p.as_str().to_owned()).collect(),
            allow_network: matches!(plan.network, NetworkPolicy::Allow),
        }
    }
}

/// Entrypoint executed inside the `AgentUser` Utility Session when invoked as
/// `<helper> __qaqh-sandbox-iso-psec-pty <spec-path>`.
pub fn iso_psec_pty_main() -> i32 {
    let Some(spec_path) = std::env::args_os().nth(2) else {
        eprintln!("qaqh-iso-psec-pty: missing spec path argument");
        return 2;
    };
    let path = Path::new(&spec_path);
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("qaqh-iso-psec-pty: read spec {}: {err}", path.display());
            return 3;
        }
    };
    // Single-use payload: delete immediately after reading so secrets/paths do not linger.
    let _ = std::fs::remove_file(path);

    let spec: IsoPsecLaunchSpec = match postcard::from_bytes(&bytes) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("qaqh-iso-psec-pty: decode spec: {err}");
            return 4;
        }
    };

    match run_inherited_conpty_psec(&spec) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("qaqh-iso-psec-pty: {err}");
            1
        }
    }
}

struct PsecHandle {
    handle: HANDLE,
    close_fn: PfnCloseProcessSecurityEnvironment,
}

impl Drop for PsecHandle {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: handle returned by CreateProcessSecurityEnvironment; closed once.
            unsafe { (self.close_fn)(self.handle) };
        }
    }
}

fn load_psec_api() -> Result<
    (
        HMODULE,
        PfnCreateProcessSecurityEnvironment,
        PfnCloseProcessSecurityEnvironment,
    ),
    IsoError,
> {
    let dll: Vec<u16> = OsStr::new("processmodel.dll")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: restricted to System32 via LOAD_LIBRARY_SEARCH_SYSTEM32.
    let module = unsafe { LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|err| {
            IsoError::new(
                IsoErrorCode::PsecError,
                format!("LoadLibraryExW(processmodel.dll) failed: {err}"),
            )
        })?;
    let create_raw = unsafe { GetProcAddress(module, PCSTR(c"CreateProcessSecurityEnvironment".as_ptr().cast())) }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::PsecError,
                "processmodel.dll missing CreateProcessSecurityEnvironment",
            )
        })?;
    let close_raw = unsafe { GetProcAddress(module, PCSTR(c"CloseProcessSecurityEnvironment".as_ptr().cast())) }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::PsecError,
                "processmodel.dll missing CloseProcessSecurityEnvironment",
            )
        })?;
    // SAFETY: function signatures verified against processmodel.dll & mxc-sdk secenv.rs.
    let create_fn: PfnCreateProcessSecurityEnvironment = unsafe { core::mem::transmute(create_raw) };
    let close_fn: PfnCloseProcessSecurityEnvironment = unsafe { core::mem::transmute(close_raw) };
    Ok((module, create_fn, close_fn))
}

fn build_unicode_env_block(env: &[(String, String)]) -> Vec<u16> {
    let mut sorted = env.to_vec();
    sorted.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let mut block = Vec::new();
    for (k, v) in sorted {
        block.extend(OsStr::new(&k).encode_wide());
        block.push(b'=' as u16);
        block.extend(OsStr::new(&v).encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn run_inherited_conpty_psec(spec: &IsoPsecLaunchSpec) -> Result<i32, IsoError> {
    let (_module, create_fn, close_fn) = load_psec_api()?;
    let network = if spec.allow_network {
        NetworkPolicy::Allow
    } else {
        NetworkPolicy::Deny
    };
    let fb = encode_psec_v1(&spec.readwrite, &spec.readonly, &spec.denied, network);

    let mut raw_env = HANDLE::default();
    // SAFETY: `fb` is a valid PSEC v1.0 FlatBuffer.
    let hr = unsafe { create_fn(fb.as_ptr().cast(), fb.len() as u32, 0, &mut raw_env) };
    if hr.is_err() || raw_env.is_invalid() {
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!(
                "CreateProcessSecurityEnvironment failed (hr=0x{:08X})",
                hr.0 as u32
            ),
        ));
    }
    let sec_env = PsecHandle {
        handle: raw_env,
        close_fn,
    };

    // Allocate PROC_THREAD_ATTRIBUTE_LIST with 1 attribute: SECURITY_ENVIRONMENT.
    let mut attr_bytes = 0usize;
    let sized = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut attr_bytes) };
    let size_err = unsafe { GetLastError() };
    if sized.is_ok() || size_err != ERROR_INSUFFICIENT_BUFFER || attr_bytes == 0 {
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!("InitializeProcThreadAttributeList(size) failed: win32={}", size_err.0),
        ));
    }
    let mut storage = vec![0usize; attr_bytes.div_ceil(core::mem::size_of::<usize>())];
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
    unsafe { InitializeProcThreadAttributeList(Some(attr_list), 1, None, &mut attr_bytes) }
        .map_err(|err| {
            IsoError::new(
                IsoErrorCode::PsecError,
                format!("InitializeProcThreadAttributeList failed: {err}"),
            )
        })?;

    struct AttrListGuard(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.0) };
        }
    }
    let _attr_guard = AttrListGuard(attr_list);

    let env_handle_slot = Box::new(sec_env.handle);
    unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT,
            Some((&raw const *env_handle_slot).cast()),
            core::mem::size_of::<HANDLE>(),
            None,
            None,
        )
    }
    .map_err(|err| {
        IsoError::new(
            IsoErrorCode::PsecError,
            format!("UpdateProcThreadAttribute(SECURITY_ENVIRONMENT) failed: {err}"),
        )
    })?;

    let mut cmd_wide: Vec<u16> = OsStr::new(&spec.command_line)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let cwd_wide: Vec<u16> = OsStr::new(&spec.cwd)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let env_block = build_unicode_env_block(&spec.env);

    let si = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: core::mem::size_of::<STARTUPINFOEXW>() as u32,
            ..Default::default()
        },
        lpAttributeList: attr_list,
    };
    let mut pi = PROCESS_INFORMATION::default();

    // Variant C invariant: EXTENDED_STARTUPINFO_PRESENT MUST be set (prevents
    // silent Medium-IL escape), and bInheritHandles=true without CREATE_NO_WINDOW
    // inherits the outer IsoSession ConPTY.
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            true,
            flags,
            Some(env_block.as_ptr().cast()),
            PCWSTR(cwd_wide.as_ptr()),
            &si.StartupInfo,
            &mut pi,
        )
    }
    .map_err(|err| {
        IsoError::new(
            IsoErrorCode::PsecError,
            format!("CreateProcessW(ConPTY x PSEC) failed: {err}"),
        )
    })?;

    unsafe {
        let _ = WaitForSingleObject(pi.hProcess, INFINITE);
        let mut exit_code = 1u32;
        let _ = GetExitCodeProcess(pi.hProcess, &mut exit_code);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(exit_code as i32)
    }
}
