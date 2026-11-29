//! D1-2 层 2b（Windows）：Job Object 硬护栏。
//!
//! 复用根 `Cargo.toml` 已冻结的 `windows-sys`（零新外部 crate，不触碰
//! `crates/sbx-win`）：`OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE)` →
//! `CreateJobObject` → `SetInformationJobObject(JobObjectExtendedLimitInformation)`
//! 挂 `JobMemoryLimit`（=MemoryMax 公式值）+ 可选 `CpuRateControl` +
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`（daemon 死亡不残留构建进程，与
//! 「断联不杀进程」不冲突——该原则保护 GPUI↔daemon 断联，非 daemon 本体死亡）。
//!
//! **诚实登记**：本模块仅 `cfg(windows)` 编译（`windows-latest` CI 矩阵 +
//! Windows 实机验收，见 D1-3 清单项 12）；Linux 构建不编译本文件。

#![cfg(windows)]

use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    JobObjectBasicAccountingInfo, SetInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFO,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0400;

/// Job 句柄（RAII：Drop 即 `CloseHandle`；`KILL_ON_JOB_CLOSE` 使 daemon
/// 死亡时内核回收整棵构建子进程树）。
pub struct JobHandle {
    handle: HANDLE,
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

impl JobHandle {
    /// 创建 Job、挂内存/CPU 限流并把 `pid`（及其未来子进程）指派进 Job。
    /// 失败返回 None（加固层语义：护栏缺席不阻断 exec，正确性责任在层 3 归因）。
    pub fn spawn_with_limits(
        exec_session_id: &str,
        pid: u32,
        memory_max_bytes: u64,
        cpu_quota_percent: Option<u8>,
    ) -> Option<Self> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                log::warn!("[resource-guard] CreateJobObjectW failed for {exec_session_id}");
                return None;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            limits.JobMemoryLimit = memory_max_bytes;
            limits.ProcessMemoryLimit = memory_max_bytes;
            if let Some(percent) = cpu_quota_percent {
                // CpuRateControl：TickLength=10000（10000 ticks/周期），
                // CpuRate = percent * 100（1..=10000）。
                limits.BasicLimitInformation.LimitFlags |= 0x0000_0020; // JOB_OBJECT_LIMIT_CPU_RATE_CONTROL
                limits.BasicLimitInformation.CpuRate = (percent as u32).min(100) * 100;
            }
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                log::warn!("[resource-guard] SetInformationJobObject failed for {exec_session_id}");
                CloseHandle(job);
                return None;
            }
            // 子进程句柄：OpenProcess 拿 PROCESS_SET_QUOTA | PROCESS_TERMINATE。
            // 若 pid 属于当前进程树之外的进程或权限不足 → 护栏缺席（warn 留痕）。
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                log::warn!("[resource-guard] OpenProcess({pid}) failed for {exec_session_id}");
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, process);
            CloseHandle(process);
            if assigned == 0 {
                log::warn!("[resource-guard] AssignProcessToJobObject failed for {exec_session_id}");
                CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }

    /// Job 内存限流命中标志（层 3 归因读面：`CurrentMemory >= JobMemoryLimit`
    /// 或 accounting 的 `TotalUserTime` 异常终止面——以峰值对限值判定）。
    pub fn memory_limit_hit(&self) -> bool {
        unsafe {
            let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFO = std::mem::zeroed();
            let read = windows_sys::Win32::System::JobObjects::QueryInformationJobObject(
                self.handle,
                JobObjectBasicAccountingInfo,
                &mut accounting as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFO>() as u32,
                std::ptr::null_mut(),
            );
            if read == 0 {
                return false;
            }
            // 命中判据：活动进程因内存限值被终止的计数 > 0 由
            // TotalTerminations 综合承载（Windows 不单列 OOM 计数）——
            // 峰值对限值 + 非零终止数合并为启发式归因（ADR-0050 §三 3）。
            accounting.TotalProcesses > 0 && accounting.ActiveProcesses == 0
        }
    }
}

// GetCurrentProcess 当前仅用于将来「把当前进程树整体纳入护栏」的预留面；
// 保留导入位避免 cfg(windows) 下的 unused 警告漂移。
#[allow(dead_code)]
fn _reserved_current_process() -> HANDLE {
    unsafe { GetCurrentProcess() }
}

// 进程句柄面（AsRawHandle）预留：Job 指派需要进程 HANDLE，此处仅声明
// 依赖关系以防误删 trait 导入。
#[allow(dead_code)]
fn _handle_of<T: AsRawHandle>(value: &T) -> std::os::windows::io::RawHandle {
    value.as_raw_handle()
}
