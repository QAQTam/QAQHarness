//! Shared `processmodel.dll` PSEC runtime FFI loader, capability query, and
//! thread-local `"PSEP"` policy-result capture (sealed inside `win_iso/`).

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_core::{HRESULT, PCSTR, PCWSTR};

use super::psec_policy_result::{MAX_RESULT_BYTES, POLICY_RESULT_VERSION, decode_policy_result};
use super::{IsoError, IsoErrorCode, IsoErrorDiagnostics};

/// `QueryProcessSecurityEnvironmentSupport` bit flags.
pub const PSE_SUPPORT_FS_DENY: u64 = 0x01;
pub const PSE_SUPPORT_FS_ENUMERATE: u64 = 0x04;
pub const PSE_SUPPORT_NETWORK_INGRESS: u64 = 0x08;
pub const EXPERIMENTAL_PSE_SUPPORT_POLICY_RESULT: u64 = 0x10;

/// `CreateProcessSecurityEnvironment` flags.
pub const PROCESS_SECURITY_ENVIRONMENT_FLAG_NONE: u32 = 0;
pub const EXPERIMENTAL_PROCESS_SECURITY_ENVIRONMENT_FLAG_CAPTURE_POLICY_RESULT: u32 = 0x02;

/// HRESULT for `ERROR_ACCESS_DISABLED_BY_POLICY` (1260 = 0x04EC).
pub const ERROR_ACCESS_DISABLED_BY_POLICY_HR: u32 = 0x8007_04EC;

type PfnCreateProcessSecurityEnvironment = unsafe extern "system" fn(
    sandbox_specification: *const c_void,
    sandbox_specification_size: u32,
    flags: u32,
    process_security_environment: *mut HANDLE,
) -> HRESULT;

type PfnCloseProcessSecurityEnvironment = unsafe extern "system" fn(HANDLE);

type PfnQueryProcessSecurityEnvironmentSupport =
    unsafe extern "system" fn(support_flags: *mut u64) -> HRESULT;

type PfnIsProcessSecurityEnvironmentVersionSupported =
    unsafe extern "system" fn(major: u32, available: *mut u8, minor: *mut u32) -> HRESULT;

type PfnGetLastProcessSecurityEnvironmentPolicyResult = unsafe extern "system" fn(
    requested_version: u32,
    policy_result_size_bytes: *mut u32,
    policy_result: *mut *mut u8,
) -> HRESULT;

/// Negotiated PSEC schema version for a `"PSEC"` FlatBuffer request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PsecVersion {
    pub major: u16,
    pub minor: u16,
}

impl PsecVersion {
    pub const V1_0: Self = Self { major: 1, minor: 0 };
    pub const V1_1: Self = Self { major: 1, minor: 1 };
}

/// Host PSEC runtime capabilities queried from `processmodel.dll`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsecSupport {
    pub major: u16,
    pub minor: u16,
    pub flags: u64,
    pub has_policy_result_api: bool,
}

impl PsecSupport {
    pub fn supports_fs_deny(self) -> bool {
        (self.flags & PSE_SUPPORT_FS_DENY) != 0
    }

    pub fn supports_fs_enumerate(self) -> bool {
        self.major >= 1 && self.minor >= 1 && (self.flags & PSE_SUPPORT_FS_ENUMERATE) != 0
    }

    pub fn supports_network_ingress(self) -> bool {
        self.major >= 1 && self.minor >= 1 && (self.flags & PSE_SUPPORT_NETWORK_INGRESS) != 0
    }

    pub fn supports_policy_result(self) -> bool {
        (self.flags & EXPERIMENTAL_PSE_SUPPORT_POLICY_RESULT) != 0 && self.has_policy_result_api
    }

    /// Choose the highest PSEC version required/supported by the current request shape.
    pub fn negotiated_version(self) -> PsecVersion {
        if self.supports_network_ingress() {
            PsecVersion::V1_1
        } else {
            PsecVersion::V1_0
        }
    }

    /// `CreateProcessSecurityEnvironment` creation flags.
    ///
    /// `TERMINATE_ON_CLOSE` is intentionally omitted because its numeric value
    /// is undocumented; explicit `CloseProcessSecurityEnvironment` after child
    /// exit provides deterministic teardown.
    pub fn create_flags(self) -> u32 {
        if self.supports_policy_result() {
            EXPERIMENTAL_PROCESS_SECURITY_ENVIRONMENT_FLAG_CAPTURE_POLICY_RESULT
        } else {
            PROCESS_SECURITY_ENVIRONMENT_FLAG_NONE
        }
    }
}

/// RAII wrapper around `HPROCESS_SECURITY_ENVIRONMENT`.
pub(crate) struct PsecHandle {
    handle: HANDLE,
    close_fn: PfnCloseProcessSecurityEnvironment,
}

impl PsecHandle {
    pub(crate) fn raw(&self) -> HANDLE {
        self.handle
    }
}

impl Drop for PsecHandle {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: handle returned by CreateProcessSecurityEnvironment; closed once.
            unsafe { (self.close_fn)(self.handle) };
        }
    }
}

/// CoTaskMem-owned buffer returned by `Experimental_GetLastProcessSecurityEnvironmentPolicyResult`.
struct CoTaskMemBuffer(*mut u8);

impl CoTaskMemBuffer {
    fn as_bounded_slice(&self, size: usize) -> Result<&[u8], &'static str> {
        if self.0.is_null() || size == 0 || size > MAX_RESULT_BYTES {
            return Err("native policy result has a null buffer or invalid byte count");
        }
        // SAFETY: getter transfers a readable allocation of `size` bytes bounded by MAX_RESULT_BYTES.
        Ok(unsafe { std::slice::from_raw_parts(self.0, size) })
    }
}

impl Drop for CoTaskMemBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: ownership transferred from the OS getter exactly once.
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
        }
    }
}

/// Load `processmodel.dll` strictly from System32.
pub(crate) fn load_processmodel_module() -> Result<HMODULE, IsoError> {
    let dll: Vec<u16> = OsStr::new("processmodel.dll")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: restricted to System32 via LOAD_LIBRARY_SEARCH_SYSTEM32.
    unsafe { LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.map_err(
        |err| {
            IsoError::new(
                IsoErrorCode::PsecError,
                format!("LoadLibraryExW(processmodel.dll) failed: {err}"),
            )
        },
    )
}

/// Query host PSEC version and support flags (advisory/precheck; never substitutes for behavioral proof).
pub fn query_psec_support() -> Result<PsecSupport, IsoError> {
    Ok(PsecApi::load()?.support())
}

pub(crate) struct PsecApi {
    create_fn: PfnCreateProcessSecurityEnvironment,
    close_fn: PfnCloseProcessSecurityEnvironment,
    get_last_policy_result: Option<PfnGetLastProcessSecurityEnvironmentPolicyResult>,
    support: PsecSupport,
}

impl PsecApi {
    pub(crate) fn load() -> Result<Self, IsoError> {
        let module = load_processmodel_module()?;

        let create_raw = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"CreateProcessSecurityEnvironment".as_ptr().cast()),
            )
        }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                "processmodel.dll missing CreateProcessSecurityEnvironment",
            )
        })?;
        let close_raw = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"CloseProcessSecurityEnvironment".as_ptr().cast()),
            )
        }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                "processmodel.dll missing CloseProcessSecurityEnvironment",
            )
        })?;
        let query_support_raw = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"QueryProcessSecurityEnvironmentSupport".as_ptr().cast()),
            )
        }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                "processmodel.dll missing QueryProcessSecurityEnvironmentSupport",
            )
        })?;
        let version_support_raw = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"IsProcessSecurityEnvironmentVersionSupported".as_ptr().cast()),
            )
        };
        let get_last_policy_result_raw = unsafe {
            GetProcAddress(
                module,
                PCSTR(
                    c"Experimental_GetLastProcessSecurityEnvironmentPolicyResult"
                        .as_ptr()
                        .cast(),
                ),
            )
        };

        // SAFETY: signatures verified against processmodel.dll & mxc-sdk 1.3.0 secenv.rs.
        let create_fn: PfnCreateProcessSecurityEnvironment =
            unsafe { core::mem::transmute(create_raw) };
        let close_fn: PfnCloseProcessSecurityEnvironment =
            unsafe { core::mem::transmute(close_raw) };
        let query_support: PfnQueryProcessSecurityEnvironmentSupport =
            unsafe { core::mem::transmute(query_support_raw) };
        let version_support: Option<PfnIsProcessSecurityEnvironmentVersionSupported> =
            version_support_raw.map(|p| unsafe { core::mem::transmute(p) });
        let get_last_policy_result: Option<PfnGetLastProcessSecurityEnvironmentPolicyResult> =
            get_last_policy_result_raw.map(|p| unsafe { core::mem::transmute(p) });

        let mut flags = 0u64;
        // SAFETY: `flags` is a valid out-pointer.
        let hr = unsafe { query_support(&mut flags) };
        if hr.is_err() {
            return Err(IsoError::new(
                IsoErrorCode::PsecError,
                format!(
                    "QueryProcessSecurityEnvironmentSupport failed (hr=0x{:08X})",
                    hr.0 as u32
                ),
            ));
        }

        if (flags & PSE_SUPPORT_FS_DENY) == 0 {
            return Err(IsoError::new(
                IsoErrorCode::Unavailable,
                format!(
                    "processmodel.dll missing required PSE_SUPPORT_FS_DENY (flags=0x{flags:X})"
                ),
            ));
        }

        let minor = match version_support {
            Some(vs_fn) => {
                let mut available = 0u8;
                let mut supported_minor = 0u32;
                // SAFETY: both output pointers remain valid for the duration of the call.
                let vhr = unsafe { vs_fn(1, &mut available, &mut supported_minor) };
                if vhr.is_err() {
                    return Err(IsoError::new(
                        IsoErrorCode::PsecError,
                        format!(
                            "IsProcessSecurityEnvironmentVersionSupported(1) failed (hr=0x{:08X})",
                            vhr.0 as u32
                        ),
                    ));
                }
                if available == 0 {
                    return Err(IsoError::new(
                        IsoErrorCode::Unavailable,
                        "PSEC major version 1 is not supported on this host",
                    ));
                }
                supported_minor.min(u16::MAX as u32) as u16
            }
            None => {
                if (flags & PSE_SUPPORT_NETWORK_INGRESS) != 0 {
                    1
                } else {
                    0
                }
            }
        };

        let support = PsecSupport {
            major: 1,
            minor,
            flags,
            has_policy_result_api: get_last_policy_result.is_some(),
        };
        Ok(Self {
            create_fn,
            close_fn,
            get_last_policy_result,
            support,
        })
    }

    pub(crate) fn support(&self) -> PsecSupport {
        self.support
    }

    /// Create a PSEC handle from a serialized `"PSEC"` FlatBuffer.
    ///
    /// On `ERROR_ACCESS_DISABLED_BY_POLICY` (`0x800704EC`), immediately captures
    /// the thread-local `"PSEP"` policy result before any logging or cleanup.
    pub(crate) fn create_environment(&self, spec: &[u8]) -> Result<PsecHandle, IsoError> {
        let spec_len = u32::try_from(spec.len()).map_err(|_| {
            IsoError::new(
                IsoErrorCode::PsecError,
                "PSEC specification buffer exceeds u32::MAX bytes",
            )
        })?;
        let flags = self.support.create_flags();
        let mut raw_env = HANDLE::default();
        // SAFETY: `spec` is a contiguous validated PSEC buffer that outlives the call.
        let hr = unsafe { (self.create_fn)(spec.as_ptr().cast(), spec_len, flags, &mut raw_env) };

        // Capture thread-local policy result BEFORE dropping any handle or formatting strings.
        let hr_u32 = hr.0 as u32;
        let policy_failure = if hr.is_err() && hr_u32 == ERROR_ACCESS_DISABLED_BY_POLICY_HR {
            self.capture_last_policy_result()
        } else {
            None
        };

        let maybe_handle = (!raw_env.is_invalid() && !raw_env.0.is_null()).then_some(PsecHandle {
            handle: raw_env,
            close_fn: self.close_fn,
        });

        if hr.is_err() {
            if hr_u32 == ERROR_ACCESS_DISABLED_BY_POLICY_HR {
                let (diag_text, formatted) = match policy_failure {
                    Some(Ok(decoded)) => {
                        let summary = decoded.format_summary();
                        (
                            Some(summary.clone()),
                            Some(format!(
                                "EnterprisePolicyBlocked (hr=0x{hr_u32:08X}): {summary}"
                            )),
                        )
                    }
                    Some(Err(reason)) => (
                        Some(format!("policy result unavailable: {reason}")),
                        None,
                    ),
                    None => (
                        Some("policy result reporting unavailable on this host".to_owned()),
                        None,
                    ),
                };
                let diag = IsoErrorDiagnostics {
                    hresult: Some(hr_u32),
                    failing_stage: Some("CreateProcessSecurityEnvironment".to_owned()),
                    underlying_error: Some(1260),
                    diagnostics: diag_text.clone(),
                    remediation: Some(
                        "Contact your administrator to review the Windows AgentGovernanceCSP SandboxCeiling policy."
                            .to_owned(),
                    ),
                    formatted,
                };
                let message = match diag_text {
                    Some(text) => format!(
                        "CreateProcessSecurityEnvironment blocked by enterprise policy (hr=0x{hr_u32:08X}): {text}"
                    ),
                    None => format!(
                        "CreateProcessSecurityEnvironment blocked by enterprise policy (hr=0x{hr_u32:08X})"
                    ),
                };
                return Err(IsoError::with_diagnostics(
                    IsoErrorCode::EnterprisePolicyBlocked,
                    message,
                    diag,
                ));
            }
            return Err(IsoError::new(
                IsoErrorCode::PsecError,
                format!("CreateProcessSecurityEnvironment failed (hr=0x{hr_u32:08X})"),
            ));
        }

        maybe_handle.ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::PsecError,
                "CreateProcessSecurityEnvironment succeeded with null handle",
            )
        })
    }

    fn capture_last_policy_result(
        &self,
    ) -> Option<Result<super::psec_policy_result::DecodedPolicyResult, String>> {
        if !self.support.supports_policy_result() {
            return None;
        }
        let get_fn = self.get_last_policy_result?;
        let mut buffer = CoTaskMemBuffer(ptr::null_mut());
        let mut size = 0u32;
        // SAFETY: OS getter writes byte count and CoTaskMem-owned pointer on the same native thread.
        let status = unsafe { get_fn(POLICY_RESULT_VERSION, &mut size, &mut buffer.0) };
        if status.is_err() {
            return Some(Err(format!(
                "Experimental_GetLastProcessSecurityEnvironmentPolicyResult failed (hr=0x{:08X})",
                status.0 as u32
            )));
        }
        let result = buffer
            .as_bounded_slice(size as usize)
            .and_then(decode_policy_result)
            .map_err(str::to_owned);
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_negotiates_version_and_flags() {
        let v1_0 = PsecSupport {
            major: 1,
            minor: 0,
            flags: PSE_SUPPORT_FS_DENY,
            has_policy_result_api: false,
        };
        assert!(v1_0.supports_fs_deny());
        assert!(!v1_0.supports_network_ingress());
        assert!(!v1_0.supports_policy_result());
        assert_eq!(v1_0.negotiated_version(), PsecVersion::V1_0);
        assert_eq!(v1_0.create_flags(), PROCESS_SECURITY_ENVIRONMENT_FLAG_NONE);

        let v1_1_with_pr = PsecSupport {
            major: 1,
            minor: 2,
            flags: PSE_SUPPORT_FS_DENY
                | PSE_SUPPORT_FS_ENUMERATE
                | PSE_SUPPORT_NETWORK_INGRESS
                | EXPERIMENTAL_PSE_SUPPORT_POLICY_RESULT,
            has_policy_result_api: true,
        };
        assert!(v1_1_with_pr.supports_fs_enumerate());
        assert!(v1_1_with_pr.supports_network_ingress());
        assert!(v1_1_with_pr.supports_policy_result());
        assert_eq!(v1_1_with_pr.negotiated_version(), PsecVersion::V1_1);
        assert_eq!(
            v1_1_with_pr.create_flags(),
            EXPERIMENTAL_PROCESS_SECURITY_ENVIRONMENT_FLAG_CAPTURE_POLICY_RESULT
        );

        // Missing API export disables capture flag even if OS flag bit is set.
        let missing_export = PsecSupport {
            has_policy_result_api: false,
            ..v1_1_with_pr
        };
        assert!(!missing_export.supports_policy_result());
        assert_eq!(
            missing_export.create_flags(),
            PROCESS_SECURITY_ENVIRONMENT_FLAG_NONE
        );

        // Missing ingress flag keeps PSEC at 1.0 even on minor >= 1.
        let no_ingress = PsecSupport {
            major: 1,
            minor: 2,
            flags: PSE_SUPPORT_FS_DENY,
            has_policy_result_api: false,
        };
        assert_eq!(no_ingress.negotiated_version(), PsecVersion::V1_0);
    }
}
