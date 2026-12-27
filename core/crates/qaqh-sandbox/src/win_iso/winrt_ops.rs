//! Sealed pure-Rust WinRT COM client for `Windows.AI.IsolationSession.Preview`.
//!
//! No WinRT types escape this module. All Preview IIDs/vtables are confined
//! here so a future move to the V1 namespace touches only this file (ADR-0090 2A).

#![allow(non_snake_case, non_camel_case_types)]

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, RPC_E_CHANGED_MODE,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoActivateInstance, RoInitialize};
use windows_core::{GUID, HRESULT, HSTRING, IInspectable, IUnknown, Interface};
use windows_future::IAsyncOperation;

use super::{AgentUserInfo, IsoError, IsoErrorCode};

const CLASS_ISO_SESSION_OPS: &str = "Windows.AI.IsolationSession.Preview.IsoSessionOps";
const CLASS_ISO_PROCESS_OPTIONS: &str =
    "Windows.AI.IsolationSession.Preview.IsoSessionProcessOptions";

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IsoSessionFeature(i32);

impl IsoSessionFeature {
    const LOCAL_AGENT_USER: Self = Self(1);
    const APP_SCOPED_REGISTRATION: Self = Self(3);
}

// ---- WinRT interface definitions (from Windows.AI.winmd Preview) ----------

windows_core::imp::define_interface!(
    IIsoSessionError,
    IIsoSessionError_Vtbl,
    0x39e104da_6f4b_5fe8_a63f_f28fd8c3d606
);
#[repr(C)]
pub struct IIsoSessionError_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Code: unsafe extern "system" fn(*mut core::ffi::c_void, *mut HRESULT) -> HRESULT,
    IsError: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    Message: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    Remediation: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionErrorPreview2,
    IIsoSessionErrorPreview2_Vtbl,
    0xd01fc5cc_fdfc_513a_9045_235932a03212
);
#[repr(C)]
pub struct IIsoSessionErrorPreview2_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Diagnostics: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    FailingStage: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    UnderlyingError: unsafe extern "system" fn(*mut core::ffi::c_void, *mut HRESULT) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionErrorPreview3,
    IIsoSessionErrorPreview3_Vtbl,
    0xa81bc040_b534_5786_986e_9530bd12e588
);
#[repr(C)]
pub struct IIsoSessionErrorPreview3_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Format: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionResult,
    IIsoSessionResult_Vtbl,
    0xc0f5de66_c487_571c_87a0_13a0854a7db0
);
impl windows_core::RuntimeType for IIsoSessionResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_interface::<Self>();
}
#[repr(C)]
pub struct IIsoSessionResult_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Error: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct IsoSessionResult(IUnknown);
windows_core::imp::interface_hierarchy!(IsoSessionResult, IUnknown, IInspectable);
impl windows_core::RuntimeName for IsoSessionResult {
    const NAME: &'static str = "Windows.AI.IsolationSession.Preview.IsoSessionResult";
}
impl windows_core::RuntimeType for IsoSessionResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IIsoSessionResult>();
}
unsafe impl Interface for IsoSessionResult {
    type Vtable = IIsoSessionResult_Vtbl;
    const IID: GUID = <IIsoSessionResult as Interface>::IID;
}

windows_core::imp::define_interface!(
    IIsoSessionUserResult,
    IIsoSessionUserResult_Vtbl,
    0x8733fb07_cce2_5483_95a7_0a68cbd7641a
);
impl windows_core::RuntimeType for IIsoSessionUserResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_interface::<Self>();
}
#[repr(C)]
pub struct IIsoSessionUserResult_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    AgentUserName: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    AgentUserSid: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    EphemeralWorkspacePath: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    Error: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct IsoSessionUserResult(IUnknown);
windows_core::imp::interface_hierarchy!(IsoSessionUserResult, IUnknown, IInspectable);
impl windows_core::RuntimeName for IsoSessionUserResult {
    const NAME: &'static str = "Windows.AI.IsolationSession.Preview.IsoSessionUserResult";
}
impl windows_core::RuntimeType for IsoSessionUserResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IIsoSessionUserResult>();
}
unsafe impl Interface for IsoSessionUserResult {
    type Vtable = IIsoSessionUserResult_Vtbl;
    const IID: GUID = <IIsoSessionUserResult as Interface>::IID;
}

windows_core::imp::define_interface!(
    IIsoSessionProcess,
    IIsoSessionProcess_Vtbl,
    0x1cccc074_ce04_527c_8b2f_d367930af570
);
impl windows_core::RuntimeType for IIsoSessionProcess {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_interface::<Self>();
}
#[repr(C)]
pub struct IIsoSessionProcess_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    ErrorHandle: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u64) -> HRESULT,
    ExitCode: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT,
    InputHandle: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u64) -> HRESULT,
    OutputHandle: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u64) -> HRESULT,
    CloseStandardInput: unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT,
    ResizeConsole: unsafe extern "system" fn(*mut core::ffi::c_void, u16, u16) -> HRESULT,
    SendCtrlClose: unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT,
    Terminate: unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT,
    WaitForExit: unsafe extern "system" fn(*mut core::ffi::c_void, u32, *mut i32) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionProcessPreview2,
    IIsoSessionProcessPreview2_Vtbl,
    0xeb6a3efa_736d_5301_a241_6d36eda0905a
);
#[repr(C)]
pub struct IIsoSessionProcessPreview2_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    IsRunning: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    AddExited: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut i64,
    ) -> HRESULT,
    RemoveExited: unsafe extern "system" fn(*mut core::ffi::c_void, i64) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct IsoSessionProcess(IUnknown);
windows_core::imp::interface_hierarchy!(IsoSessionProcess, IUnknown, IInspectable);
impl windows_core::RuntimeName for IsoSessionProcess {
    const NAME: &'static str = "Windows.AI.IsolationSession.Preview.IsoSessionProcess";
}
impl windows_core::RuntimeType for IsoSessionProcess {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IIsoSessionProcess>();
}
unsafe impl Interface for IsoSessionProcess {
    type Vtable = IIsoSessionProcess_Vtbl;
    const IID: GUID = <IIsoSessionProcess as Interface>::IID;
}

windows_core::imp::define_interface!(
    IIsoSessionProcessResult,
    IIsoSessionProcessResult_Vtbl,
    0x30c5f8a5_efb8_5872_b8f9_be625090b9ba
);
impl windows_core::RuntimeType for IIsoSessionProcessResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_interface::<Self>();
}
#[repr(C)]
pub struct IIsoSessionProcessResult_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Error: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    Process: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct IsoSessionProcessResult(IUnknown);
windows_core::imp::interface_hierarchy!(IsoSessionProcessResult, IUnknown, IInspectable);
impl windows_core::RuntimeName for IsoSessionProcessResult {
    const NAME: &'static str = "Windows.AI.IsolationSession.Preview.IsoSessionProcessResult";
}
impl windows_core::RuntimeType for IsoSessionProcessResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IIsoSessionProcessResult>();
}
unsafe impl Interface for IsoSessionProcessResult {
    type Vtable = IIsoSessionProcessResult_Vtbl;
    const IID: GUID = <IIsoSessionProcessResult as Interface>::IID;
}

windows_core::imp::define_interface!(
    IIsoSessionProcessOptions,
    IIsoSessionProcessOptions_Vtbl,
    0x20e0f2f6_3b48_5f60_b97c_e856754ded74
);
#[repr(C)]
pub struct IIsoSessionProcessOptions_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    Environment: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    InteractiveConsole: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    SetInteractiveConsole: unsafe extern "system" fn(*mut core::ffi::c_void, bool) -> HRESULT,
    RedirectStandardError: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    SetRedirectStandardError: unsafe extern "system" fn(*mut core::ffi::c_void, bool) -> HRESULT,
    RedirectStandardInput: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    SetRedirectStandardInput: unsafe extern "system" fn(*mut core::ffi::c_void, bool) -> HRESULT,
    RedirectStandardOutput: unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> HRESULT,
    SetRedirectStandardOutput: unsafe extern "system" fn(*mut core::ffi::c_void, bool) -> HRESULT,
    TimeoutMilliseconds: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> HRESULT,
    SetTimeoutMilliseconds: unsafe extern "system" fn(*mut core::ffi::c_void, u32) -> HRESULT,
    WorkingDirectory: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT,
    SetWorkingDirectory: unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionOps,
    IIsoSessionOps_Vtbl,
    0xabe3e450_1dd6_5c8f_88d1_f5522b785b96
);
#[repr(C)]
pub struct IIsoSessionOps_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    BehaviorVersion: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT,
    AddUserAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    GetFeatureLevel: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        IsoSessionFeature,
        *mut i32,
    ) -> HRESULT,
    RemoveUserAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    RunProcessWithOptionsAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    StartSessionAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    StopSessionAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
}

windows_core::imp::define_interface!(
    IIsoSessionOpsPreview2,
    IIsoSessionOpsPreview2_Vtbl,
    0x2e26214d_02c1_5dc5_9ce7_f9a41cddd5b1
);
#[repr(C)]
pub struct IIsoSessionOpsPreview2_Vtbl {
    base__: windows_core::IInspectable_Vtbl,
    AddUserAsync2: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
}

// ---- Low-level COM helpers ------------------------------------------------

fn ensure_winrt_initialized() -> Result<(), IsoError> {
    // SAFETY: RoInitialize is safe to call repeatedly per thread; RPC_E_CHANGED_MODE
    // indicates the thread already initialized COM as STA, which still supports WinRT activation.
    let res = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    match res {
        Ok(()) => Ok(()),
        Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(()),
        Err(err) => Err(IsoError::new(
            IsoErrorCode::Unavailable,
            format!("RoInitialize failed: {err}"),
        )),
    }
}

fn activate_inspectable(class_name: &str) -> Result<IInspectable, IsoError> {
    ensure_winrt_initialized()?;
    let h = HSTRING::from(class_name);
    // SAFETY: `h` is a valid HSTRING; RoActivateInstance returns an owned IInspectable.
    unsafe { RoActivateInstance(&h) }.map_err(|err| {
        IsoError::new(
            IsoErrorCode::Unavailable,
            format!("RoActivateInstance({class_name}) failed: {err}"),
        )
    })
}

fn check_iso_error(op: &str, err_ptr: *mut core::ffi::c_void) -> Result<(), IsoError> {
    if err_ptr.is_null() {
        return Ok(());
    }
    // SAFETY: `err_ptr` was returned by a WinRT property getter with +1 refcount.
    let err_obj: IIsoSessionError = unsafe { core::mem::transmute(err_ptr) };
    let mut is_err = false;
    // SAFETY: calling IIsoSessionError::IsError through verified vtable.
    let hr = unsafe { (Interface::vtable(&err_obj).IsError)(Interface::as_raw(&err_obj), &mut is_err) };
    if hr.is_err() || !is_err {
        return Ok(());
    }
    let mut code = HRESULT(0);
    let mut msg_raw: *mut core::ffi::c_void = core::ptr::null_mut();
    let mut rem_raw: *mut core::ffi::c_void = core::ptr::null_mut();
    // SAFETY: calling IIsoSessionError::Code / Message / Remediation through verified vtable.
    unsafe {
        let vtbl = Interface::vtable(&err_obj);
        let raw = Interface::as_raw(&err_obj);
        let _ = (vtbl.Code)(raw, &mut code);
        let _ = (vtbl.Message)(raw, &mut msg_raw);
        let _ = (vtbl.Remediation)(raw, &mut rem_raw);
    }
    let message = hstring_from_raw(msg_raw);
    let remediation = non_empty(hstring_from_raw(rem_raw));

    // Runtime QI probe for Preview2/Preview3 diagnostics (available on 26340+, absent on older builds).
    let mut diag = super::IsoErrorDiagnostics {
        hresult: Some(code.0 as u32),
        remediation,
        ..Default::default()
    };
    if let Ok(err2) = err_obj.cast::<IIsoSessionErrorPreview2>() {
        let mut diag_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut stage_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut underlying = HRESULT(0);
        // SAFETY: verified Preview2 vtable slots (Diagnostics, FailingStage, UnderlyingError).
        unsafe {
            let v2 = Interface::vtable(&err2);
            let r2 = Interface::as_raw(&err2);
            let _ = (v2.Diagnostics)(r2, &mut diag_raw);
            let _ = (v2.FailingStage)(r2, &mut stage_raw);
            if (v2.UnderlyingError)(r2, &mut underlying).is_ok() && underlying.0 != 0 {
                diag.underlying_error = Some(underlying.0 as u32);
            }
        }
        diag.diagnostics = non_empty(hstring_from_raw(diag_raw));
        diag.failing_stage = non_empty(hstring_from_raw(stage_raw));
    }
    if let Ok(err3) = err_obj.cast::<IIsoSessionErrorPreview3>() {
        let mut fmt_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        // SAFETY: verified Preview3::Format vtable slot.
        unsafe {
            let _ = (Interface::vtable(&err3).Format)(Interface::as_raw(&err3), &mut fmt_raw);
        }
        diag.formatted = non_empty(hstring_from_raw(fmt_raw));
    }

    let summary = match (&diag.failing_stage, diag.underlying_error, &diag.diagnostics) {
        (Some(stage), Some(under), Some(detail)) => format!(
            "{op} failed (hr=0x{:08X}, stage={stage}, underlying=0x{under:08X}): {message} — {detail}",
            code.0 as u32
        ),
        (Some(stage), _, Some(detail)) => format!(
            "{op} failed (hr=0x{:08X}, stage={stage}): {message} — {detail}",
            code.0 as u32
        ),
        (_, Some(under), Some(detail)) => format!(
            "{op} failed (hr=0x{:08X}, underlying=0x{under:08X}): {message} — {detail}",
            code.0 as u32
        ),
        _ => format!("{op} failed (hr=0x{:08X}): {message}", code.0 as u32),
    };
    Err(IsoError::with_diagnostics(
        IsoErrorCode::WinRtError,
        summary,
        diag,
    ))
}

fn non_empty(s: String) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn hstring_from_raw(raw: *mut core::ffi::c_void) -> String {
    if raw.is_null() {
        return String::new();
    }
    // SAFETY: `raw` is a newly returned WinRT HSTRING handle owned by caller.
    let hs: HSTRING = unsafe { core::mem::transmute(raw) };
    hs.to_string_lossy()
}

fn dup_handle_to_file(raw: u64) -> Result<File, IsoError> {
    if raw == 0 || raw == u64::MAX {
        return Err(IsoError::new(
            IsoErrorCode::ProcessError,
            "IsolationSession process returned an invalid pipe handle",
        ));
    }
    let mut dup = HANDLE::default();
    // SAFETY: duplicates the handle owned by `IsoSessionProcess` into an independent
    // `OwnedHandle` so `File::drop` and `IsoSessionProcess::drop` never double-close.
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            HANDLE(raw as *mut core::ffi::c_void),
            GetCurrentProcess(),
            &mut dup,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .map_err(|err| {
        IsoError::new(
            IsoErrorCode::ProcessError,
            format!("DuplicateHandle for IsoSession pipe failed: {err}"),
        )
    })?;
    // SAFETY: `dup` is a freshly duplicated OS handle solely owned here.
    let owned = unsafe { OwnedHandle::from_raw_handle(dup.0) };
    Ok(File::from(owned))
}

// ---- Public (crate-internal) WinRT client ---------------------------------

pub(crate) struct IsoProcessRequest {
    pub(crate) process_path: String,
    pub(crate) arguments: String,
    pub(crate) working_directory: Option<String>,
    pub(crate) interactive_console: bool,
    pub(crate) redirect_stdin: bool,
    pub(crate) redirect_stdout: bool,
    pub(crate) redirect_stderr: bool,
    pub(crate) timeout_ms: Option<u32>,
}

pub(crate) struct IsoSessionClient {
    ops: IIsoSessionOps,
    ops2: IIsoSessionOpsPreview2,
}

// WinRT agile COM objects (`IsoSessionOps`) are thread-safe across MTA threads.
unsafe impl Send for IsoSessionClient {}
unsafe impl Sync for IsoSessionClient {}

impl IsoSessionClient {
    /// Activate `Windows.AI.IsolationSession.Preview.IsoSessionOps` and verify
    /// this host runs an interactive session with local app-scoped AgentUser support.
    pub(crate) fn connect() -> Result<Self, IsoError> {
        if !crate::mxc::is_interactive_session() {
            return Err(IsoError::new(
                IsoErrorCode::NonInteractiveSession,
                "IsolationSession requires an interactive WTS session (Session 0 is forbidden)",
            ));
        }
        let insp = activate_inspectable(CLASS_ISO_SESSION_OPS)?;
        let ops: IIsoSessionOps = insp.cast().map_err(|err| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                format!("cast IIsoSessionOps failed: {err}"),
            )
        })?;
        let ops2: IIsoSessionOpsPreview2 = insp.cast().map_err(|err| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                format!("cast IIsoSessionOpsPreview2 failed: {err}"),
            )
        })?;

        let local_level = Self::feature_level(&ops, IsoSessionFeature::LOCAL_AGENT_USER)?;
        let app_scoped_level =
            Self::feature_level(&ops, IsoSessionFeature::APP_SCOPED_REGISTRATION)?;
        if local_level <= 0 || app_scoped_level <= 0 {
            return Err(IsoError::new(
                IsoErrorCode::Unavailable,
                format!(
                    "IsolationSession required features unavailable (local={local_level}, app_scoped={app_scoped_level})"
                ),
            ));
        }
        Ok(Self { ops, ops2 })
    }

    fn feature_level(ops: &IIsoSessionOps, feature: IsoSessionFeature) -> Result<i32, IsoError> {
        let mut level = 0i32;
        // SAFETY: verified vtable call on live `IIsoSessionOps`.
        let hr = unsafe {
            (Interface::vtable(ops).GetFeatureLevel)(Interface::as_raw(ops), feature, &mut level)
        };
        hr.ok().map_err(|err| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                format!("GetFeatureLevel({feature:?}) failed: {err}"),
            )
        })?;
        Ok(level)
    }

    pub(crate) fn add_user(&self, app_id: &str) -> Result<AgentUserInfo, IsoError> {
        let h_app = HSTRING::from(app_id);
        let h_empty = HSTRING::new();
        let mut op_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        // SAFETY: verified vtable call on `IIsoSessionOpsPreview2::AddUserAsync2`.
        let hr = unsafe {
            (Interface::vtable(&self.ops2).AddUserAsync2)(
                Interface::as_raw(&self.ops2),
                core::mem::transmute_copy(&h_app),
                core::mem::transmute_copy(&h_empty),
                core::mem::transmute_copy(&h_empty),
                &mut op_raw,
            )
        };
        hr.ok().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("AddUserAsync2 call failed: {err}"))
        })?;
        let op: IAsyncOperation<IsoSessionUserResult> = unsafe { core::mem::transmute(op_raw) };
        let res = op.join().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("AddUserAsync2 join failed: {err}"))
        })?;

        let mut err_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            (Interface::vtable(&res).Error)(Interface::as_raw(&res), &mut err_raw)
                .ok()
                .map_err(|err| {
                    IsoError::new(IsoErrorCode::WinRtError, format!("AddUser Error getter: {err}"))
                })?;
        }
        check_iso_error("AddUserAsync2", err_raw)?;

        let mut name_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut sid_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut eph_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            let vtbl = Interface::vtable(&res);
            let raw = Interface::as_raw(&res);
            let _ = (vtbl.AgentUserName)(raw, &mut name_raw);
            let _ = (vtbl.AgentUserSid)(raw, &mut sid_raw);
            let _ = (vtbl.EphemeralWorkspacePath)(raw, &mut eph_raw);
        }
        let user_name = hstring_from_raw(name_raw);
        let user_sid = hstring_from_raw(sid_raw);
        let ephemeral_workspace = hstring_from_raw(eph_raw);
        if user_name.is_empty() || user_sid.is_empty() {
            return Err(IsoError::new(
                IsoErrorCode::WinRtError,
                "AddUserAsync2 returned empty AgentUserName or AgentUserSid",
            ));
        }
        Ok(AgentUserInfo {
            user_name,
            user_sid,
            ephemeral_workspace: (!ephemeral_workspace.is_empty())
                .then(|| std::path::PathBuf::from(ephemeral_workspace)),
        })
    }

    pub(crate) fn start_session(&self, agent_user_name: &str) -> Result<(), IsoError> {
        let h_user = HSTRING::from(agent_user_name);
        let h_empty = HSTRING::new();
        let mut op_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let hr = unsafe {
            (Interface::vtable(&self.ops).StartSessionAsync)(
                Interface::as_raw(&self.ops),
                core::mem::transmute_copy(&h_user),
                core::mem::transmute_copy(&h_empty),
                &mut op_raw,
            )
        };
        hr.ok().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("StartSessionAsync call failed: {err}"))
        })?;
        let op: IAsyncOperation<IsoSessionResult> = unsafe { core::mem::transmute(op_raw) };
        let res = op.join().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("StartSessionAsync join failed: {err}"))
        })?;
        let mut err_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            let _ = (Interface::vtable(&res).Error)(Interface::as_raw(&res), &mut err_raw);
        }
        check_iso_error("StartSessionAsync", err_raw)
    }

    pub(crate) fn stop_session(&self, agent_user_name: &str) -> Result<(), IsoError> {
        let h_user = HSTRING::from(agent_user_name);
        let mut op_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let hr = unsafe {
            (Interface::vtable(&self.ops).StopSessionAsync)(
                Interface::as_raw(&self.ops),
                core::mem::transmute_copy(&h_user),
                &mut op_raw,
            )
        };
        hr.ok().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("StopSessionAsync call failed: {err}"))
        })?;
        let op: IAsyncOperation<IsoSessionResult> = unsafe { core::mem::transmute(op_raw) };
        let res = op.join().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("StopSessionAsync join failed: {err}"))
        })?;
        let mut err_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            let _ = (Interface::vtable(&res).Error)(Interface::as_raw(&res), &mut err_raw);
        }
        check_iso_error("StopSessionAsync", err_raw)
    }

    pub(crate) fn remove_user(&self, agent_user_name: &str) -> Result<(), IsoError> {
        let h_user = HSTRING::from(agent_user_name);
        let mut op_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let hr = unsafe {
            (Interface::vtable(&self.ops).RemoveUserAsync)(
                Interface::as_raw(&self.ops),
                core::mem::transmute_copy(&h_user),
                &mut op_raw,
            )
        };
        hr.ok().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("RemoveUserAsync call failed: {err}"))
        })?;
        let op: IAsyncOperation<IsoSessionResult> = unsafe { core::mem::transmute(op_raw) };
        let res = op.join().map_err(|err| {
            IsoError::new(IsoErrorCode::WinRtError, format!("RemoveUserAsync join failed: {err}"))
        })?;
        let mut err_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            let _ = (Interface::vtable(&res).Error)(Interface::as_raw(&res), &mut err_raw);
        }
        check_iso_error("RemoveUserAsync", err_raw)
    }

    pub(crate) fn run_process(
        &self,
        agent_user_name: &str,
        req: &IsoProcessRequest,
    ) -> Result<IsoProcessHandle, IsoError> {
        let opts_insp = activate_inspectable(CLASS_ISO_PROCESS_OPTIONS)?;
        let opts: IIsoSessionProcessOptions = opts_insp.cast().map_err(|err| {
            IsoError::new(
                IsoErrorCode::WinRtError,
                format!("cast IIsoSessionProcessOptions failed: {err}"),
            )
        })?;
        unsafe {
            let vtbl = Interface::vtable(&opts);
            let raw = Interface::as_raw(&opts);
            (vtbl.SetInteractiveConsole)(raw, req.interactive_console)
                .ok()
                .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetInteractiveConsole: {e}")))?;
            if !req.interactive_console {
                (vtbl.SetRedirectStandardInput)(raw, req.redirect_stdin)
                    .ok()
                    .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetRedirectStandardInput: {e}")))?;
                (vtbl.SetRedirectStandardOutput)(raw, req.redirect_stdout)
                    .ok()
                    .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetRedirectStandardOutput: {e}")))?;
                (vtbl.SetRedirectStandardError)(raw, req.redirect_stderr)
                    .ok()
                    .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetRedirectStandardError: {e}")))?;
            }
            if let Some(ms) = req.timeout_ms {
                (vtbl.SetTimeoutMilliseconds)(raw, ms)
                    .ok()
                    .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetTimeoutMilliseconds: {e}")))?;
            }
            if let Some(cwd) = req.working_directory.as_deref() {
                let h_cwd = HSTRING::from(cwd);
                (vtbl.SetWorkingDirectory)(raw, core::mem::transmute_copy(&h_cwd))
                    .ok()
                    .map_err(|e| IsoError::new(IsoErrorCode::WinRtError, format!("SetWorkingDirectory: {e}")))?;
            }
        }

        let h_user = HSTRING::from(agent_user_name);
        let h_path = HSTRING::from(&req.process_path);
        let h_args = HSTRING::from(&req.arguments);
        let mut op_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let hr = unsafe {
            (Interface::vtable(&self.ops).RunProcessWithOptionsAsync)(
                Interface::as_raw(&self.ops),
                core::mem::transmute_copy(&h_user),
                core::mem::transmute_copy(&h_path),
                core::mem::transmute_copy(&h_args),
                Interface::as_raw(&opts),
                &mut op_raw,
            )
        };
        hr.ok().map_err(|err| {
            IsoError::new(
                IsoErrorCode::ProcessError,
                format!("RunProcessWithOptionsAsync call failed: {err}"),
            )
        })?;
        let op: IAsyncOperation<IsoSessionProcessResult> = unsafe { core::mem::transmute(op_raw) };
        let res = op.join().map_err(|err| {
            IsoError::new(
                IsoErrorCode::ProcessError,
                format!("RunProcessWithOptionsAsync join failed: {err}"),
            )
        })?;

        let mut err_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut proc_raw: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe {
            let vtbl = Interface::vtable(&res);
            let raw = Interface::as_raw(&res);
            let _ = (vtbl.Error)(raw, &mut err_raw);
            let _ = (vtbl.Process)(raw, &mut proc_raw);
        }
        check_iso_error("RunProcessWithOptionsAsync", err_raw)?;
        if proc_raw.is_null() {
            return Err(IsoError::new(
                IsoErrorCode::ProcessError,
                "RunProcessWithOptionsAsync returned null IsoSessionProcess",
            ));
        }
        let process: IsoSessionProcess = unsafe { core::mem::transmute(proc_raw) };
        Ok(IsoProcessHandle { process })
    }
}

/// Owned handle to a running process inside an `AgentUser` Utility Session.
pub struct IsoProcessHandle {
    process: IsoSessionProcess,
}

unsafe impl Send for IsoProcessHandle {}

impl IsoProcessHandle {
    pub fn resize_console(&self, columns: u16, rows: u16) -> Result<(), IsoError> {
        unsafe {
            (Interface::vtable(&self.process).ResizeConsole)(
                Interface::as_raw(&self.process),
                columns,
                rows,
            )
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("ResizeConsole: {err}")))
    }

    pub fn send_ctrl_close(&self) -> Result<(), IsoError> {
        unsafe { (Interface::vtable(&self.process).SendCtrlClose)(Interface::as_raw(&self.process)) }
            .ok()
            .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("SendCtrlClose: {err}")))
    }

    pub fn terminate(&self) -> Result<(), IsoError> {
        unsafe { (Interface::vtable(&self.process).Terminate)(Interface::as_raw(&self.process)) }
            .ok()
            .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("Terminate: {err}")))
    }

    pub fn close_stdin(&self) -> Result<(), IsoError> {
        unsafe {
            (Interface::vtable(&self.process).CloseStandardInput)(Interface::as_raw(&self.process))
        }
        .ok()
        .map_err(|err| {
            IsoError::new(IsoErrorCode::ProcessError, format!("CloseStandardInput: {err}"))
        })
    }

    /// Wait up to `timeout_ms` for process exit (`0` means infinite in WinRT
    /// `IsoSessionProcess::WaitForExit`).
    ///
    /// Returns `Ok(Some(exit_code))` when exited or `Ok(None)` when the deadline
    /// elapsed. Unlike Win32 `WaitForSingleObject`, `WaitForExit` returns the
    /// child exit code directly and uses `-1` as the timeout sentinel.
    pub fn wait_for_exit(&self, timeout_ms: u32) -> Result<Option<i32>, IsoError> {
        let mut status = 0i32;
        unsafe {
            (Interface::vtable(&self.process).WaitForExit)(
                Interface::as_raw(&self.process),
                timeout_ms,
                &mut status,
            )
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("WaitForExit: {err}")))?;
        classify_wait_result(timeout_ms, status, || self.exit_code())
    }

    pub fn exit_code(&self) -> Result<i32, IsoError> {
        let mut code = -1i32;
        unsafe {
            (Interface::vtable(&self.process).ExitCode)(Interface::as_raw(&self.process), &mut code)
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("ExitCode: {err}")))?;
        Ok(code)
    }

    /// Non-blocking liveness query via `IIsoSessionProcessPreview2::IsRunning`.
    /// Returns `None` on OS builds that do not expose Preview2.
    pub fn is_running(&self) -> Option<bool> {
        let proc2 = self.process.cast::<IIsoSessionProcessPreview2>().ok()?;
        let mut running = false;
        // SAFETY: verified Preview2::IsRunning vtable slot.
        let hr = unsafe {
            (Interface::vtable(&proc2).IsRunning)(Interface::as_raw(&proc2), &mut running)
        };
        if hr.is_ok() { Some(running) } else { None }
    }

    pub fn clone_stdin(&self) -> Result<Box<dyn Write + Send>, IsoError> {
        let mut raw = 0u64;
        unsafe {
            (Interface::vtable(&self.process).InputHandle)(
                Interface::as_raw(&self.process),
                &mut raw,
            )
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("InputHandle: {err}")))?;
        Ok(Box::new(dup_handle_to_file(raw)?))
    }

    pub fn clone_stdout(&self) -> Result<Box<dyn Read + Send>, IsoError> {
        let mut raw = 0u64;
        unsafe {
            (Interface::vtable(&self.process).OutputHandle)(
                Interface::as_raw(&self.process),
                &mut raw,
            )
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("OutputHandle: {err}")))?;
        Ok(Box::new(dup_handle_to_file(raw)?))
    }

    pub fn clone_stderr(&self) -> Result<Box<dyn Read + Send>, IsoError> {
        let mut raw = 0u64;
        unsafe {
            (Interface::vtable(&self.process).ErrorHandle)(
                Interface::as_raw(&self.process),
                &mut raw,
            )
        }
        .ok()
        .map_err(|err| IsoError::new(IsoErrorCode::ProcessError, format!("ErrorHandle: {err}")))?;
        Ok(Box::new(dup_handle_to_file(raw)?))
    }
}

const WAIT_FOR_EXIT_TIMEOUT: i32 = -1;
const STILL_ACTIVE: i32 = 259;

/// Interpret `IIsoSessionProcess::WaitForExit(timeout_ms)` matching
/// Microsoft's `mxc-sdk` `plan_wait` contract:
/// - `timeout_ms == 0` is an infinite wait, so `status` is always the exit code.
/// - Any `status != -1` is the child's exit code (NOT `WAIT_OBJECT_0`).
/// - `status == -1` is disambiguated via `ExitCode()`: `-1` means legitimate
///   exit `-1`, while `STILL_ACTIVE (259)` or any other code means timeout.
fn classify_wait_result(
    timeout_ms: u32,
    status: i32,
    exit_code: impl FnOnce() -> Result<i32, IsoError>,
) -> Result<Option<i32>, IsoError> {
    if timeout_ms == 0 || status != WAIT_FOR_EXIT_TIMEOUT {
        return Ok(Some(status));
    }
    match exit_code()? {
        STILL_ACTIVE => Ok(None),
        WAIT_FOR_EXIT_TIMEOUT => Ok(Some(WAIT_FOR_EXIT_TIMEOUT)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_wait_result_matches_isosession_contract() {
        let never = || -> Result<i32, IsoError> { panic!("exit_code should not be queried") };
        assert_eq!(classify_wait_result(5_000, 0, never).unwrap(), Some(0));
        assert_eq!(classify_wait_result(5_000, 1, never).unwrap(), Some(1));
        assert_eq!(classify_wait_result(5_000, 7, never).unwrap(), Some(7));
        assert_eq!(classify_wait_result(0, -1, never).unwrap(), Some(-1));

        // Real timeout: sentinel -1 with STILL_ACTIVE (259).
        assert_eq!(
            classify_wait_result(5_000, -1, || Ok(STILL_ACTIVE)).unwrap(),
            None
        );
        // Legitimate exit code -1.
        assert_eq!(classify_wait_result(5_000, -1, || Ok(-1)).unwrap(), Some(-1));
        // Deadline elapsed right before process exited.
        assert_eq!(classify_wait_result(5_000, -1, || Ok(0)).unwrap(), None);
    }
}
