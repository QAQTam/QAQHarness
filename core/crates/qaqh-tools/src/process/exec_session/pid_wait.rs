use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::os::fd::{FromRawFd, OwnedFd};

const FALLBACK_POLL: Duration = Duration::from_millis(100);
const IDLE_PIDFD_WAIT: Duration = Duration::from_secs(2);
const STOP_ESCALATION_WAIT: Duration = Duration::from_millis(200);

pub(crate) struct PidWatcher {
    #[cfg(target_os = "linux")]
    pidfd: Option<OwnedFd>,
}

impl PidWatcher {
    #[allow(unsafe_code)]
    pub(crate) fn open(pid: Option<u32>) -> Self {
        #[cfg(target_os = "linux")]
        {
            let pidfd = pid.and_then(|p| {
                let raw_pid = i32::try_from(p).ok()?;
                let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw_pid, 0u32) };
                if fd >= 0 {
                    Some(unsafe { OwnedFd::from_raw_fd(fd as i32) })
                } else {
                    None
                }
            });
            Self { pidfd }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            Self {}
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn wait(&self, deadline: Option<Instant>, stop_pending: bool) {
        let now = Instant::now();
        let cap = if stop_pending {
            STOP_ESCALATION_WAIT
        } else {
            IDLE_PIDFD_WAIT
        };
        let timeout = match deadline {
            Some(at) => at.saturating_duration_since(now).min(cap),
            None => cap,
        };

        #[cfg(target_os = "linux")]
        if let Some(fd) = &self.pidfd {
            use std::os::fd::AsRawFd;
            let ms = i32::try_from(timeout.as_millis().clamp(1, 2000)).unwrap_or(2000);
            let mut pfd = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc >= 0 {
                return;
            }
        }

        // ALLOW-POLL: non-Linux or pidfd-unavailable child-exit fallback wait
        std::thread::sleep(timeout.min(FALLBACK_POLL));
    }
}
