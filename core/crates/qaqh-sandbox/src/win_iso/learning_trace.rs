//! Windows PSEC Learning Mode (`deny-and-record`) kernel denial tracer
//! sealed inside `qaqh-sandbox/src/win_iso/`.
//!
//! Uses `processmodel.dll` Learning Mode trace exports (`StartLearningModeTraceWithOptions`,
//! `StopLearningModeTrace`, `CloseLearningModeTrace`) paired with PSEC v1
//! `"learningModeLogging"` (strict `Mode=Normal` enforcement — accesses remain denied
//! while kernel object/WFP denials are captured into a per-caller sealed `.etl`).
//! Decodes the sealed `.etl` in-process via Win32 ETW (`OpenTraceW` / `ProcessTrace`)
//! and TDH (`TdhGetProperty`), with zero external subprocesses and deterministic
//! temp-file cleanup.

use std::collections::HashSet;
use std::ffi::{OsStr, c_void};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use qaqh_config_schema::policy::NetworkPolicy;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, GetLastError, HANDLE, HMODULE,
};
use windows::Win32::System::Diagnostics::Etw::{
    CloseTrace, EVENT_RECORD, EVENT_TRACE_LOGFILEW, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESSTRACE_HANDLE, PROPERTY_DATA_DESCRIPTOR, ProcessTrace, TdhGetProperty,
    TdhGetPropertySize,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows_core::{BOOL, GUID, HRESULT, PCSTR, PCWSTR, PWSTR};

use super::psec_fb::encode_psec_v1_with_learning_log;
use super::{IsoError, IsoErrorCode};

const TRACE_SOURCE_ACCESS: i32 = 0x1;
const TRACE_SOURCE_NETWORK: i32 = 0x2;
const PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT: usize = 35 | 0x0002_0000;
const INVALID_PROCESSTRACE_HANDLE: u64 = u64::MAX;
const MAX_UNIQUE_DENIALS: usize = 64;
const MAX_PROCESSED_EVENTS: usize = 100_000;

/// Microsoft-Windows-Kernel-General provider (`EventID = 14`).
const KERNEL_GENERAL_PROVIDER: GUID = GUID::from_u128(0xa68ca8b7_004f_d7b6_a698_07e2de0f1f5d);
/// Microsoft-Windows-Privacy-Auditing learning-mode provider (`EventID = 4907`).
const PRIVACY_AUDITING_PROVIDER: GUID = GUID::from_u128(0x811a1ddb_2e69_5f25_adc0_4b186170e760);
/// OS-managed Learning Mode WFP network decision provider (`EventID = 1`).
const NETWORK_DECISION_PROVIDER: GUID = GUID::from_u128(0x301ec03d_2951_5efb_6d99_59c64628bbfc);

const KERNEL_ACCESS_CHECK_EVENT_ID: u16 = 14;
const PRIVACY_ACCESS_CHECK_EVENT_ID: u16 = 4907;
const NETWORK_DECISION_EVENT_ID: u16 = 1;

type PfnIsSourceOptionSupported = unsafe extern "system" fn(i32) -> BOOL;
type PfnStartTraceWithOptions = unsafe extern "system" fn(HANDLE, i32, *mut HANDLE) -> HRESULT;
type PfnStartTraceLegacy = unsafe extern "system" fn(HANDLE, *mut HANDLE) -> HRESULT;
type PfnStopTrace = unsafe extern "system" fn(HANDLE, PCWSTR) -> HRESULT;
type PfnCloseTrace = unsafe extern "system" fn(HANDLE);
type PfnCreatePsec = unsafe extern "system" fn(*const c_void, u32, u32, *mut HANDLE) -> HRESULT;
type PfnClosePsec = unsafe extern "system" fn(HANDLE);

/// Runtime capability snapshot for PSEC Learning Mode tracing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LearningModeSupport {
    pub access: bool,
    pub network: bool,
    pub with_options: bool,
}

impl LearningModeSupport {
    pub fn is_available(self) -> bool {
        self.access || self.network
    }
}

/// One deduplicated filesystem/registry/object denial captured from kernel ETW.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileDenialEvent {
    pub mode: String,
    pub process_name: String,
    pub object_type: String,
    pub path: String,
    pub access_mask: u32,
}

/// One deduplicated WFP network denial captured from the OS Learning Mode trace.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NetworkDenialEvent {
    pub application: String,
    pub protocol: u16,
    pub remote_address: String,
    pub remote_port: u16,
    pub is_loopback: bool,
    pub reason: u16,
    pub normal_decision: u8,
    pub effective_decision: u8,
}

/// Structured kernel denial report produced by [`PsecLearningTrace::stop_and_analyze`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxDenialReport {
    pub file_denials: Vec<FileDenialEvent>,
    pub network_denials: Vec<NetworkDenialEvent>,
    pub total_events_seen: usize,
    pub truncated: bool,
}

impl SandboxDenialReport {
    pub fn is_empty(&self) -> bool {
        self.file_denials.is_empty() && self.network_denials.is_empty()
    }

    /// Format a compact, human- and model-readable diagnostic summary of kernel denials.
    pub fn format_summary(&self) -> String {
        if self.is_empty() {
            return "no kernel denials captured".to_owned();
        }
        let mut out = String::new();
        for ev in &self.file_denials {
            let _ = writeln!(
                out,
                "[file-deny mode={} proc={} type={} mask=0x{:X}] {}",
                ev.mode, ev.process_name, ev.object_type, ev.access_mask, ev.path
            );
        }
        for ev in &self.network_denials {
            let proto = match ev.protocol {
                6 => "TCP",
                17 => "UDP",
                _ => "IP",
            };
            let _ = writeln!(
                out,
                "[net-deny app={} {} {}:{} loopback={} reason={}]",
                ev.application,
                proto,
                ev.remote_address,
                ev.remote_port,
                ev.is_loopback,
                ev.reason
            );
        }
        if self.truncated {
            let _ = writeln!(out, "(denial list truncated at {MAX_UNIQUE_DENIALS} entries)");
        }
        out.trim_end().to_owned()
    }
}

/// Result of running a diagnostic command under strict PSEC `learningModeLogging`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsecDiagnosticRun {
    pub exit_code: i32,
    pub report: SandboxDenialReport,
}

struct LoadedTraceApi {
    _module: HMODULE,
    start_with_options: Option<PfnStartTraceWithOptions>,
    start_legacy: Option<PfnStartTraceLegacy>,
    stop: PfnStopTrace,
    close: PfnCloseTrace,
    support: LearningModeSupport,
}

fn load_processmodel_module() -> Result<HMODULE, IsoError> {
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

fn load_trace_api() -> Result<LoadedTraceApi, IsoError> {
    let module = load_processmodel_module()?;
    let stop_raw = unsafe { GetProcAddress(module, PCSTR(c"StopLearningModeTrace".as_ptr().cast())) }
        .ok_or_else(|| {
            IsoError::new(
                IsoErrorCode::Unavailable,
                "processmodel.dll missing StopLearningModeTrace",
            )
        })?;
    let close_raw =
        unsafe { GetProcAddress(module, PCSTR(c"CloseLearningModeTrace".as_ptr().cast())) }
            .ok_or_else(|| {
                IsoError::new(
                    IsoErrorCode::Unavailable,
                    "processmodel.dll missing CloseLearningModeTrace",
                )
            })?;
    let start_opt_raw = unsafe {
        GetProcAddress(
            module,
            PCSTR(c"StartLearningModeTraceWithOptions".as_ptr().cast()),
        )
    };
    let start_legacy_raw =
        unsafe { GetProcAddress(module, PCSTR(c"StartLearningModeTrace".as_ptr().cast())) };
    let is_opt_raw = unsafe {
        GetProcAddress(
            module,
            PCSTR(c"IsLearningModeTraceSourceOptionSupported".as_ptr().cast()),
        )
    };

    if start_opt_raw.is_none() && start_legacy_raw.is_none() {
        return Err(IsoError::new(
            IsoErrorCode::Unavailable,
            "processmodel.dll missing StartLearningModeTrace exports",
        ));
    }

    // SAFETY: function signatures verified against processmodel.dll & mxc-sdk learning_mode_windows.
    let stop: PfnStopTrace = unsafe { core::mem::transmute(stop_raw) };
    let close: PfnCloseTrace = unsafe { core::mem::transmute(close_raw) };
    let start_with_options: Option<PfnStartTraceWithOptions> =
        start_opt_raw.map(|p| unsafe { core::mem::transmute(p) });
    let start_legacy: Option<PfnStartTraceLegacy> =
        start_legacy_raw.map(|p| unsafe { core::mem::transmute(p) });
    let is_opt_fn: Option<PfnIsSourceOptionSupported> =
        is_opt_raw.map(|p| unsafe { core::mem::transmute(p) });

    let support = if let (Some(_), Some(query_fn)) = (start_with_options, is_opt_fn) {
        let access = unsafe { query_fn(TRACE_SOURCE_ACCESS) }.as_bool();
        let network = unsafe { query_fn(TRACE_SOURCE_NETWORK) }.as_bool();
        LearningModeSupport {
            access,
            network,
            with_options: true,
        }
    } else {
        LearningModeSupport {
            access: start_legacy.is_some(),
            network: false,
            with_options: false,
        }
    };

    Ok(LoadedTraceApi {
        _module: module,
        start_with_options,
        start_legacy,
        stop,
        close,
        support,
    })
}

/// Probe runtime availability of PSEC Learning Mode tracing (`ACCESS` & `NETWORK`).
pub fn query_learning_mode_support() -> LearningModeSupport {
    load_trace_api()
        .map(|api| api.support)
        .unwrap_or_default()
}

/// RAII handle for an active PSEC Learning Mode kernel trace.
pub struct PsecLearningTrace {
    handle: HANDLE,
    stop: PfnStopTrace,
    close: PfnCloseTrace,
}

impl PsecLearningTrace {
    /// Start a Learning Mode trace bound to an active PSEC handle.
    pub(crate) fn start(psec_handle: HANDLE) -> Result<Self, IsoError> {
        let api = load_trace_api()?;
        let mut trace = HANDLE::default();
        let hr = if let Some(start_opt) = api.start_with_options {
            let mut mask = 0i32;
            if api.support.access {
                mask |= TRACE_SOURCE_ACCESS;
            }
            if api.support.network {
                mask |= TRACE_SOURCE_NETWORK;
            }
            if mask == 0 {
                return Err(IsoError::new(
                    IsoErrorCode::Unavailable,
                    "Learning Mode trace sources are not supported on this host",
                ));
            }
            unsafe { start_opt(psec_handle, mask, &mut trace) }
        } else if let Some(start_legacy) = api.start_legacy {
            unsafe { start_legacy(psec_handle, &mut trace) }
        } else {
            return Err(IsoError::new(
                IsoErrorCode::Unavailable,
                "no Learning Mode trace start export available",
            ));
        };

        if hr.is_err() || trace.is_invalid() {
            return Err(IsoError::new(
                IsoErrorCode::PsecError,
                format!("StartLearningModeTrace failed (hr=0x{:08X})", hr.0 as u32),
            ));
        }
        Ok(Self {
            handle: trace,
            stop: api.stop,
            close: api.close,
        })
    }

    /// Stop the trace, seal to an ephemeral `.etl`, decode denials in-process
    /// via ETW/TDH, and delete the `.etl` before returning.
    pub(crate) fn stop_and_analyze(mut self) -> Result<SandboxDenialReport, IsoError> {
        static TRACE_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TRACE_SEQ.fetch_add(1, Ordering::Relaxed);
        let etl_path = std::env::temp_dir().join(format!(
            "qaqh-psec-lm-{}-{seq}.etl",
            std::process::id()
        ));

        struct TempFileGuard(PathBuf);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _etl_guard = TempFileGuard(etl_path.clone());

        let wide: Vec<u16> = etl_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let hr = unsafe { (self.stop)(self.handle, PCWSTR(wide.as_ptr())) };
        unsafe { (self.close)(self.handle) };
        self.handle = HANDLE::default();

        if hr.is_err() {
            return Err(IsoError::new(
                IsoErrorCode::PsecError,
                format!("StopLearningModeTrace failed (hr=0x{:08X})", hr.0 as u32),
            ));
        }
        decode_etl_denials(&etl_path)
    }
}

impl Drop for PsecLearningTrace {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe { (self.close)(self.handle) };
            self.handle = HANDLE::default();
        }
    }
}

/// Execute a command under a strict PSEC v1.0 `learningModeLogging` sandbox
/// (`Mode=Normal`, accesses remain denied) and return both the exit code and
/// decoded kernel file/network denial events.
pub fn run_psec_diagnostic_command(
    readwrite: &[String],
    readonly: &[String],
    denied: &[String],
    network: NetworkPolicy,
    command_line: &str,
    cwd: &Path,
    timeout_ms: u32,
) -> Result<PsecDiagnosticRun, IsoError> {
    let module = load_processmodel_module()?;
    let create_raw = unsafe {
        GetProcAddress(
            module,
            PCSTR(c"CreateProcessSecurityEnvironment".as_ptr().cast()),
        )
    }
    .ok_or_else(|| {
        IsoError::new(
            IsoErrorCode::PsecError,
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
            IsoErrorCode::PsecError,
            "processmodel.dll missing CloseProcessSecurityEnvironment",
        )
    })?;
    let create_fn: PfnCreatePsec = unsafe { core::mem::transmute(create_raw) };
    let close_fn: PfnClosePsec = unsafe { core::mem::transmute(close_raw) };

    let fb = encode_psec_v1_with_learning_log(readwrite, readonly, denied, network, true);
    let mut raw_env = HANDLE::default();
    let hr = unsafe { create_fn(fb.as_ptr().cast(), fb.len() as u32, 0, &mut raw_env) };
    if hr.is_err() || raw_env.is_invalid() {
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!(
                "CreateProcessSecurityEnvironment(learningModeLogging) failed (hr=0x{:08X})",
                hr.0 as u32
            ),
        ));
    }

    struct PsecGuard(HANDLE, PfnClosePsec);
    impl Drop for PsecGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe { (self.1)(self.0) };
            }
        }
    }
    let env_guard = PsecGuard(raw_env, close_fn);
    let trace = PsecLearningTrace::start(env_guard.0)?;

    let mut attr_bytes = 0usize;
    let sized = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut attr_bytes) };
    let size_err = unsafe { GetLastError() };
    if sized.is_ok() || size_err != ERROR_INSUFFICIENT_BUFFER || attr_bytes == 0 {
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!(
                "InitializeProcThreadAttributeList(size) failed: win32={}",
                size_err.0
            ),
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
    struct AttrGuard(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for AttrGuard {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.0) };
        }
    }
    let _attr_guard = AttrGuard(attr_list);

    let env_slot = Box::new(env_guard.0);
    unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT,
            Some((&raw const *env_slot).cast()),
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

    let mut cmd_wide: Vec<u16> = OsStr::new(command_line)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let cwd_wide: Vec<u16> = cwd
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let si = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: core::mem::size_of::<STARTUPINFOEXW>() as u32,
            ..Default::default()
        },
        lpAttributeList: attr_list,
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            None,
            PCWSTR(cwd_wide.as_ptr()),
            &si.StartupInfo,
            &mut pi,
        )
    }
    .map_err(|err| {
        IsoError::new(
            IsoErrorCode::PsecError,
            format!("CreateProcessW(PSEC diagnostic) failed: {err}"),
        )
    })?;

    let wait_res = unsafe { WaitForSingleObject(pi.hProcess, timeout_ms) };
    if wait_res.0 != 0 {
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = WaitForSingleObject(pi.hProcess, 1_500);
        }
    }
    let mut exit_code = 1u32;
    unsafe {
        let _ = GetExitCodeProcess(pi.hProcess, &mut exit_code);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }

    let report = trace.stop_and_analyze()?;
    Ok(PsecDiagnosticRun {
        exit_code: exit_code as i32,
        report,
    })
}

// ---- In-process ETW + TDH sealed-ETL decoder ------------------------------

struct DecodeAccumulator {
    report: SandboxDenialReport,
    seen_files: HashSet<(String, String, String, u32)>,
    seen_net: HashSet<(String, u16, String, u16, u16)>,
}

impl DecodeAccumulator {
    fn new() -> Self {
        Self {
            report: SandboxDenialReport::default(),
            seen_files: HashSet::new(),
            seen_net: HashSet::new(),
        }
    }

    fn total_unique(&self) -> usize {
        self.report.file_denials.len() + self.report.network_denials.len()
    }
}

fn decode_etl_denials(etl_path: &Path) -> Result<SandboxDenialReport, IsoError> {
    let mut path_wide: Vec<u16> = etl_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut acc = DecodeAccumulator::new();

    // SAFETY: EVENT_TRACE_LOGFILEW is a plain Win32 C struct zero-initialized before
    // setting LogFileName, ProcessTraceMode, EventRecordCallback, and Context.
    let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { core::mem::zeroed() };
    logfile.LogFileName = PWSTR(path_wide.as_mut_ptr());
    logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.Anonymous2.EventRecordCallback = Some(etw_record_callback);
    logfile.Context = (&raw mut acc).cast();

    let handle: PROCESSTRACE_HANDLE = unsafe { OpenTraceW(&mut logfile) };
    if handle.Value == INVALID_PROCESSTRACE_HANDLE {
        let err = unsafe { GetLastError() };
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!("OpenTraceW({}) failed: win32={}", etl_path.display(), err.0),
        ));
    }

    let status = unsafe { ProcessTrace(&[handle], None, None) };
    unsafe {
        let _ = CloseTrace(handle);
    }
    if status != ERROR_SUCCESS {
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!("ProcessTrace failed: win32={}", status.0),
        ));
    }
    Ok(acc.report)
}

unsafe extern "system" fn etw_record_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let rec = unsafe { &*record };
    if rec.UserContext.is_null() {
        return;
    }
    let acc = unsafe { &mut *rec.UserContext.cast::<DecodeAccumulator>() };
    if acc.report.total_events_seen >= MAX_PROCESSED_EVENTS {
        return;
    }
    acc.report.total_events_seen += 1;

    let provider = rec.EventHeader.ProviderId;
    let event_id = rec.EventHeader.EventDescriptor.Id;

    if (provider == KERNEL_GENERAL_PROVIDER && event_id == KERNEL_ACCESS_CHECK_EVENT_ID)
        || (provider == PRIVACY_AUDITING_PROVIDER && event_id == PRIVACY_ACCESS_CHECK_EVENT_ID)
    {
        extract_access_check_denial(rec, acc);
    } else if provider == NETWORK_DECISION_PROVIDER && event_id == NETWORK_DECISION_EVENT_ID {
        extract_network_denial(rec, acc);
    }
}

fn extract_access_check_denial(rec: &EVENT_RECORD, acc: &mut DecodeAccumulator) {
    let object_type = read_tdh_wstring(rec, "ObjectType").unwrap_or_default();
    let raw_name = read_tdh_wstring(rec, "ObjectName").unwrap_or_default();
    if object_type.is_empty() || raw_name.is_empty() {
        return;
    }
    // Keep File and Key denials; ignore unnamed/ephemeral kernel handles.
    if !object_type.eq_ignore_ascii_case("File") && !object_type.eq_ignore_ascii_case("Key") {
        return;
    }
    let mode = read_tdh_wstring(rec, "Mode").unwrap_or_else(|| "Normal".to_owned());
    let proc_raw = read_tdh_wstring(rec, "ProcessName").unwrap_or_default();
    let process_name = basename_from_nt_path(&proc_raw);
    let path = normalize_nt_object_path(&raw_name);
    let access_mask = read_tdh_u32(rec, "AccessMask").unwrap_or(0);

    let key = (
        process_name.clone(),
        object_type.clone(),
        path.to_ascii_lowercase(),
        access_mask,
    );
    if !acc.seen_files.insert(key) {
        return;
    }
    if acc.total_unique() >= MAX_UNIQUE_DENIALS {
        acc.report.truncated = true;
        return;
    }
    acc.report.file_denials.push(FileDenialEvent {
        mode,
        process_name,
        object_type,
        path,
        access_mask,
    });
}

fn extract_network_denial(rec: &EVENT_RECORD, acc: &mut DecodeAccumulator) {
    let normal_decision = read_tdh_u32(rec, "NormalDecision").unwrap_or(0) as u8;
    let effective_decision = read_tdh_u32(rec, "EffectiveDecision").unwrap_or(0) as u8;
    let app_raw = read_tdh_wstring(rec, "ApplicationId").unwrap_or_default();
    let application = basename_from_nt_path(&app_raw);
    let protocol = read_tdh_u32(rec, "Protocol").unwrap_or(0) as u16;
    let remote_address = read_tdh_ip_or_wstring(rec, "RemoteAddress").unwrap_or_default();
    let remote_port = read_tdh_u32(rec, "RemotePort").unwrap_or(0) as u16;
    let is_loopback = read_tdh_u32(rec, "IsLoopback").unwrap_or(0) != 0;
    let reason = read_tdh_u32(rec, "Reason").unwrap_or(0) as u16;

    if remote_address.is_empty() && remote_port == 0 {
        return;
    }
    let key = (
        application.clone(),
        protocol,
        remote_address.clone(),
        remote_port,
        reason,
    );
    if !acc.seen_net.insert(key) {
        return;
    }
    if acc.total_unique() >= MAX_UNIQUE_DENIALS {
        acc.report.truncated = true;
        return;
    }
    acc.report.network_denials.push(NetworkDenialEvent {
        application,
        protocol,
        remote_address,
        remote_port,
        is_loopback,
        reason,
        normal_decision,
        effective_decision,
    });
}

fn read_tdh_raw(rec: &EVENT_RECORD, name: &str) -> Option<Vec<u8>> {
    let wide: Vec<u16> = OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let desc = [PROPERTY_DATA_DESCRIPTOR {
        PropertyName: wide.as_ptr() as u64,
        ArrayIndex: u32::MAX,
        Reserved: 0,
    }];
    let mut size = 0u32;
    let sz_status = unsafe { TdhGetPropertySize(rec, None, &desc, &mut size) };
    if sz_status != ERROR_SUCCESS.0 || size == 0 || size > 65_536 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let get_status = unsafe { TdhGetProperty(rec, None, &desc, &mut buf) };
    if get_status != ERROR_SUCCESS.0 {
        return None;
    }
    Some(buf)
}

fn read_tdh_wstring(rec: &EVENT_RECORD, name: &str) -> Option<String> {
    let bytes = read_tdh_raw(rec, name)?;
    decode_utf16_bytes(&bytes)
}

fn read_tdh_u32(rec: &EVENT_RECORD, name: &str) -> Option<u32> {
    let bytes = read_tdh_raw(rec, name)?;
    match bytes.len() {
        1 => Some(u32::from(bytes[0])),
        2 => Some(u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))),
        4 => Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        8 => Some(u64::from_le_bytes(bytes[0..8].try_into().ok()?) as u32),
        _ => None,
    }
}

fn read_tdh_ip_or_wstring(rec: &EVENT_RECORD, name: &str) -> Option<String> {
    let bytes = read_tdh_raw(rec, name)?;
    decode_ip_or_utf16(&bytes)
}

fn decode_ip_or_utf16(bytes: &[u8]) -> Option<String> {
    // Prefer NUL-terminated UTF-16 text when it parses as an IP address: e.g.
    // "1.1.1.1\0" is exactly 16 bytes in UTF-16LE and must not be mistaken for a raw IPv6 address.
    if let Some(text) = decode_utf16_bytes(bytes)
        && text.parse::<std::net::IpAddr>().is_ok()
    {
        return Some(text);
    }
    match bytes.len() {
        4 => Some(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string()),
        16 => {
            let arr: [u8; 16] = bytes.try_into().ok()?;
            Some(Ipv6Addr::from(arr).to_string())
        }
        _ => decode_utf16_bytes(bytes),
    }
}

fn decode_utf16_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || bytes.len() % 2 != 0 {
        return None;
    }
    let u16s: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&ch| ch != 0)
        .collect();
    let s = String::from_utf16_lossy(&u16s).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn normalize_nt_object_path(raw: &str) -> String {
    raw.strip_prefix(r"\??\").unwrap_or(raw).to_owned()
}

fn basename_from_nt_path(raw: &str) -> String {
    raw.rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_16_byte_utf16_ipv4_without_misinterpreting_as_ipv6() {
        let utf16_1111: Vec<u8> = "1.1.1.1\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(utf16_1111.len(), 16);
        assert_eq!(decode_ip_or_utf16(&utf16_1111).as_deref(), Some("1.1.1.1"));

        let raw_v4 = [127u8, 0, 0, 1];
        assert_eq!(decode_ip_or_utf16(&raw_v4).as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn normalizes_nt_paths_and_formats_summary() {
        assert_eq!(
            normalize_nt_object_path(r"\??\D:\QAQHarness\AGENTS.md"),
            r"D:\QAQHarness\AGENTS.md"
        );
        assert_eq!(
            basename_from_nt_path(r"\Device\HarddiskVolume2\Windows\System32\curl.exe"),
            "curl.exe"
        );

        let report = SandboxDenialReport {
            file_denials: vec![FileDenialEvent {
                mode: "Normal".into(),
                process_name: "cmd.exe".into(),
                object_type: "File".into(),
                path: r"C:\secret\canary.txt".into(),
                access_mask: 0x10_0001,
            }],
            network_denials: vec![NetworkDenialEvent {
                application: "curl.exe".into(),
                protocol: 6,
                remote_address: "1.1.1.1".into(),
                remote_port: 443,
                is_loopback: false,
                reason: 100,
                normal_decision: 1,
                effective_decision: 1,
            }],
            total_events_seen: 12,
            truncated: false,
        };
        let text = report.format_summary();
        assert!(text.contains(r"C:\secret\canary.txt"));
        assert!(text.contains("1.1.1.1:443"));
        assert!(text.contains("TCP"));
        assert!(text.contains("reason=100"));
    }
}
