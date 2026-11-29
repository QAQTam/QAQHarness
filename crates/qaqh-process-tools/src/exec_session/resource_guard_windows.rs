//! D1-2 层 2b（Windows）：Job Object 硬护栏。
//!
//! 复用根 `Cargo.toml` 已冻结的 `windows-sys`（零新外部 crate，不触碰
//! `crates/sbx-win`）：`OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE)` →
//! `CreateJobObjectW` → `SetInformationJobObject(JobObjectExtendedLimitInformation)`
//! 挂 `JobMemoryLimit` + `ProcessMemoryLimit` + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! （daemon 死亡不残留构建进程，与「断联不杀进程」不冲突——该原则保护
//! GPUI↔daemon 断联，非 daemon 本体死亡），以及可选 `JobObjectCpuRateControlInformation`。
//!
//! **诚实登记**：本模块仅 `cfg(windows)` 编译（`windows-latest` CI 矩阵 +
//! Windows 实机验收，见 D1-3 清单项 12）；Linux 上通过交叉 `cargo check
//! --target x86_64-pc-windows-msvc` 验证编译面。

#![cfg(windows)]

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectCpuRateControlInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

/// Job 句柄（RAII：Drop 即 `CloseHandle`；`KILL_ON_JOB_CLOSE` 使 daemon
/// 死亡时内核回收整棵构建子进程树）。
pub struct JobHandle {
    handle: HANDLE,
    memory_limit_bytes: usize,
}

// SAFETY: Win32 Job Object 内核句柄可跨线程传递与同步查询（由 Mutex 串行化，Drop 唯一关闭）。
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}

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
        let memory_limit_bytes = usize::try_from(memory_max_bytes).unwrap_or(usize::MAX);
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                log::warn!("[resource-guard] CreateJobObjectW failed for {exec_session_id}");
                return None;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            limits.JobMemoryLimit = memory_limit_bytes;
            limits.ProcessMemoryLimit = memory_limit_bytes;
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
            if let Some(percent) = cpu_quota_percent {
                // CpuRateControl：CpuRate = percent * 100（100..=10000，对应 1%..=100%）。
                let mut cpu: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
                cpu.ControlFlags =
                    JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
                cpu.Anonymous.CpuRate = u32::from(percent.clamp(1, 100)) * 100;
                let cpu_ok = SetInformationJobObject(
                    job,
                    JobObjectCpuRateControlInformation,
                    &cpu as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                );
                if cpu_ok == 0 {
                    log::warn!(
                        "[resource-guard] SetInformationJobObject(CpuRateControl) failed for {exec_session_id}"
                    );
                }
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
            Some(Self {
                handle: job,
                memory_limit_bytes,
            })
        }
    }

    /// 读取 Job 峰值内存（字节）。
    pub fn peak_memory_bytes(&self) -> Option<u64> {
        let ext = self.query_extended_limits()?;
        Some(ext.PeakJobMemoryUsed as u64)
    }

    /// Job 内存限流命中判定：
    /// - 正常退出（`exit_code == Some(0)`）绝不误判为 OOM；
    /// - 非零/异常终止时，检查 `PeakJobMemoryUsed` / `PeakProcessMemoryUsed` 是否触达限额，
    ///   或退出码命中 Windows 内存耗尽码（`STATUS_NO_MEMORY` / `STATUS_COMMITMENT_LIMIT` 等）。
    pub fn memory_limit_hit(&self, exit_code: Option<i32>) -> bool {
        if exit_code == Some(0) || self.memory_limit_bytes == 0 {
            return false;
        }
        let Some(ext) = self.query_extended_limits() else {
            return false;
        };
        if ext.PeakJobMemoryUsed >= self.memory_limit_bytes
            || ext.PeakProcessMemoryUsed >= self.memory_limit_bytes
        {
            return true;
        }
        const STATUS_NO_MEMORY: i32 = 0xC000_0017_u32 as i32;
        const STATUS_COMMITMENT_LIMIT: i32 = 0xC000_012D_u32 as i32;
        const ERROR_NOT_ENOUGH_MEMORY: i32 = 8;
        const ERROR_COMMITMENT_LIMIT: i32 = 1455;
        matches!(
            exit_code,
            Some(
                STATUS_NO_MEMORY
                    | STATUS_COMMITMENT_LIMIT
                    | ERROR_NOT_ENOUGH_MEMORY
                    | ERROR_COMMITMENT_LIMIT
            )
        )
    }

    fn query_extended_limits(&self) -> Option<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
        unsafe {
            let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let read = QueryInformationJobObject(
                self.handle,
                JobObjectExtendedLimitInformation,
                &mut ext as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            );
            (read != 0).then_some(ext)
        }
    }
}
