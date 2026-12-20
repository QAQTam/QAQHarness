
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR, Result};

pub enum Isolation {
    RestrictedToken { token: HANDLE },
    AppContainer { token: HANDLE },
}

pub struct Exit {
    pub code: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

// Note: MSYS2 / Git Bash (msys-2.0.dll) is unsupported under WRITE_RESTRICTED tokens
// because its init writes TokenDefaultDacl and \Sessions\...\BNOLINKS\... (0xC0000022).
struct PseudoConsole {
    handle: HPCON,
    pty_in_w: Option<OwnedHandle>,
    drain_thread: Option<std::thread::JoinHandle<()>>,
}

unsafe impl Send for PseudoConsole {}
unsafe impl Sync for PseudoConsole {}

impl PseudoConsole {
    fn create() -> Result<Self> {
        unsafe {
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: false.into(),
            };
            let mut pty_in_r = HANDLE::default();
            let mut pty_in_w = HANDLE::default();
            CreatePipe(&mut pty_in_r, &mut pty_in_w, Some(&sa), 0)?;
            let mut pty_out_r = HANDLE::default();
            let mut pty_out_w = HANDLE::default();
            if let Err(e) = CreatePipe(&mut pty_out_r, &mut pty_out_w, Some(&sa), 0) {
                let _ = CloseHandle(pty_in_r);
                let _ = CloseHandle(pty_in_w);
                return Err(e);
            }
            let hpc = CreatePseudoConsole(COORD { X: 120, Y: 30 }, pty_in_r, pty_out_w, 0);
            let _ = CloseHandle(pty_in_r);
            let _ = CloseHandle(pty_out_w);
            let handle = match hpc {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(pty_in_w);
                    let _ = CloseHandle(pty_out_r);
                    return Err(ctx(e, "CreatePseudoConsole"));
                }
            };
            let out_r = OwnedHandle::from_raw_handle(pty_out_r.0 as _);
            let in_w = OwnedHandle::from_raw_handle(pty_in_w.0 as _);
            let drain_thread = std::thread::Builder::new()
                .name("sbx-conpty-drain".into())
                .spawn(move || {
                    let mut file = File::from(out_r);
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = file.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                    }
                })
                .ok();
            Ok(Self {
                handle,
                pty_in_w: Some(in_w),
                drain_thread,
            })
        }
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        unsafe {
            ClosePseudoConsole(self.handle);
        }
        drop(self.pty_in_w.take());
        if let Some(t) = self.drain_thread.take() {
            let _ = t.join();
        }
    }
}

pub struct Child {
    pub pid: u32,
    process: HANDLE,
    thread: HANDLE,
    job: HANDLE,
    pty: Option<PseudoConsole>,
    stdin: Option<OwnedHandle>,
    stdout: Option<OwnedHandle>,
    stderr: Option<OwnedHandle>,
    waited: bool,
}

unsafe impl Send for Child {}
unsafe impl Sync for Child {}

impl Child {

    pub fn take_stdio(&mut self) -> Option<(File, File, File)> {
        let stdin = File::from(self.stdin.take()?);
        let stdout = File::from(self.stdout.take()?);
        let stderr = File::from(self.stderr.take()?);
        Some((stdin, stdout, stderr))
    }

    pub fn mark_waited(&mut self) {
        self.waited = true;
    }

    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        unsafe {
            let ev = WaitForSingleObject(self.process, 0);
            if ev == windows::Win32::Foundation::WAIT_OBJECT_0 {
                let mut code = 0u32;
                GetExitCodeProcess(self.process, &mut code)?;
                Ok(Some(code))
            } else {
                Ok(None)
            }
        }
    }

    pub fn wait(mut self) -> io::Result<Exit> {
        self.waited = true;
        drop(self.stdin.take());
        let t_out = self.stdout.take().map(spawn_pipe_reader);
        let t_err = self.stderr.take().map(spawn_pipe_reader);
        unsafe {
            let _ = WaitForSingleObject(self.process, INFINITE);
        }
        let mut code = 0u32;
        unsafe {
            GetExitCodeProcess(self.process, &mut code)?;
        }
        let stdout = t_out.and_then(|t| t.join().ok()).unwrap_or_default();
        let stderr = t_err.and_then(|t| t.join().ok()).unwrap_or_default();
        drop(self.pty.take());
        Ok(Exit {
            code,
            stdout,
            stderr,
        })
    }

    pub fn kill_tree(&mut self) {
        unsafe {
            if !self.job.is_invalid() {
                let _ = CloseHandle(self.job);
                self.job = HANDLE::default();
            }
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            if !self.waited {
                if !self.job.is_invalid() {
                    let _ = CloseHandle(self.job);
                }
                let _ = TerminateProcess(self.process, 1);
            }
            drop(self.pty.take());
            let _ = CloseHandle(self.thread);
            let _ = CloseHandle(self.process);
        }
    }
}

fn spawn_pipe_reader(f: OwnedHandle) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut file = File::from(f);
        let mut buf = Vec::new();
        let _ = file.read_to_end(&mut buf);
        buf
    })
}

fn wide(p: &Path) -> Vec<u16> {
    let mut v: Vec<u16> = p.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

pub fn build_env_block(env: &[(String, String)]) -> Vec<u16> {
    let mut sorted: Vec<&(String, String)> = env.iter().collect();
    sorted.sort_by(|a, b| a.0.to_uppercase().cmp(&b.0.to_uppercase()));
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in sorted {
        block.extend(k.encode_utf16());
        block.push('=' as u16);
        block.extend(v.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

pub fn spawn(
    isolation: &Isolation,
    cmdline: &str,
    cwd: &Path,
    env: &[(String, String)],
    desktop: Option<&str>,
) -> Result<Child> {
    spawn_inner(isolation, cmdline, cwd, env, desktop, false)
}

pub fn spawn_interactive(
    isolation: &Isolation,
    cmdline: &str,
    cwd: &Path,
    env: &[(String, String)],
    desktop: Option<&str>,
) -> Result<Child> {
    spawn_inner(isolation, cmdline, cwd, env, desktop, true)
}

fn spawn_inner(
    isolation: &Isolation,
    cmdline: &str,
    cwd: &Path,
    env: &[(String, String)],
    desktop: Option<&str>,
    keep_stdin: bool,
) -> Result<Child> {
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null())?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;

        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                | JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_GLOBALATOMS,
        };
        SetInformationJobObject(
            job,
            JobObjectBasicUIRestrictions,
            &ui as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )?;

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        let (out_r, out_w) = make_pipe(&sa)?;
        let (err_r, err_w) = make_pipe(&sa)?;
        let (in_r, in_w) = make_stdin_pipe(&sa)?;

        let pty = PseudoConsole::create()?;

        let attr_count = 2u32;
        let mut size = 0usize;

        let _ = InitializeProcThreadAttributeList(None, attr_count, Some(0), &mut size);
        if size == 0 {
            return Err(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(
                    windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.0,
                ),
            ));
        }
        let mut attr_buf = vec![0u8; size];
        let attr = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut core::ffi::c_void);
        InitializeProcThreadAttributeList(Some(attr), attr_count, Some(0), &mut size)?;
        UpdateProcThreadAttribute(
            attr,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(pty.handle.0 as *const core::ffi::c_void),
            std::mem::size_of::<HPCON>(),
            None,
            None,
        )?;
        let inherit_handles: [HANDLE; 3] = [in_r, out_w, err_w];
        UpdateProcThreadAttribute(
            attr,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(inherit_handles.as_ptr() as *const core::ffi::c_void),
            std::mem::size_of::<HANDLE>() * inherit_handles.len(),
            None,
            None,
        )?;
        let env_block = build_env_block(env);
        let mut cmd_w: Vec<u16> = cmdline.encode_utf16().chain([0]).collect();
        let cwd_w = wide(cwd);

        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = in_r;
        si.StartupInfo.hStdOutput = out_w;
        si.StartupInfo.hStdError = err_w;
        si.lpAttributeList = attr;
        let desktop_w: Option<Vec<u16>> = desktop.map(|d| d.encode_utf16().chain([0]).collect());
        if let Some(dw) = &desktop_w {
            si.StartupInfo.lpDesktop = PWSTR(dw.as_ptr() as *mut u16);
        }

        let mut pi = PROCESS_INFORMATION::default();
        let startupinfo_ptr = &mut si as *mut STARTUPINFOEXW
            as *const windows::Win32::System::Threading::STARTUPINFOW;

        let token = match isolation {
            Isolation::RestrictedToken { token } | Isolation::AppContainer { token } => *token,
        };
        let created = CreateProcessAsUserW(
            Some(token),
            PCWSTR::null(),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            Some(env_block.as_ptr() as *const core::ffi::c_void),
            PCWSTR(cwd_w.as_ptr()),
            startupinfo_ptr,
            &mut pi,
        )
        .map_err(|e| ctx(e, "CreateProcessAsUserW"));

        let _ = CloseHandle(out_w);
        let _ = CloseHandle(err_w);
        let _ = CloseHandle(in_r);
        let stdin = if keep_stdin && created.is_ok() {
            Some(OwnedHandle::from_raw_handle(in_w.0 as _))
        } else {
            let _ = CloseHandle(in_w);
            None
        };
        DeleteProcThreadAttributeList(attr);
        created?;

        if let Err(e) = AssignProcessToJobObject(job, pi.hProcess) {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(job);
            return Err(ctx(e, "AssignProcessToJobObject"));
        }
        ResumeThread(pi.hThread);

        Ok(Child {
            pid: pi.dwProcessId,
            process: pi.hProcess,
            thread: pi.hThread,
            job,
            pty: Some(pty),
            stdin,
            stdout: Some(out_r),
            stderr: Some(err_r),
            waited: false,
        })
    }
}

fn ctx(e: windows::core::Error, step: &str) -> windows::core::Error {
    windows::core::Error::new(e.code(), format!("{step}: {e}"))
}

fn make_pipe(sa: &SECURITY_ATTRIBUTES) -> Result<(OwnedHandle, HANDLE)> {
    unsafe {
        let mut r = HANDLE::default();
        let mut w = HANDLE::default();
        CreatePipe(&mut r, &mut w, Some(sa), 0)?;
        SetHandleInformation(r, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))?;
        Ok((OwnedHandle::from_raw_handle(r.0 as _), w))
    }
}

fn make_stdin_pipe(sa: &SECURITY_ATTRIBUTES) -> Result<(HANDLE, HANDLE)> {
    unsafe {
        let mut r = HANDLE::default();
        let mut w = HANDLE::default();
        CreatePipe(&mut r, &mut w, Some(sa), 0)?;
        SetHandleInformation(w, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))?;
        Ok((r, w))
    }
}
