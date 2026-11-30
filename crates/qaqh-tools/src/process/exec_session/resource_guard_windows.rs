// os 级直调（libc / Job Object / 控制台事件）在本文件是必要手段：crate 根级
// lint 为 deny(unsafe_code)，此处精确放开到本文件。
#![allow(unsafe_code)]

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

pub struct JobHandle {
    handle: HANDLE,
    memory_limit_bytes: usize,
}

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

    pub fn peak_memory_bytes(&self) -> Option<u64> {
        let ext = self.query_extended_limits()?;
        Some(ext.PeakJobMemoryUsed as u64)
    }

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
