#![allow(clippy::undocumented_unsafe_blocks)]

uniffi::setup_scaffolding!();

mod error;

use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::Duration;

use qaqh_protocol::{
    ControlRequest, ControlResponse, SessionRequest, SessionResponse, SystemRequest,
    SystemResponse,
};
use qaqharness_core::runtime::local::LocalClient;
use qaqharness_core::runtime::{BootOptions, CoreRuntime};

pub use error::CoreError;

const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_MAX_ATTACHMENT_BYTES: u64 = 16 * 1024 * 1024;

static LOGGER_INIT: Once = Once::new();

#[derive(uniffi::Record, Debug, Clone)]
pub struct HostHealth {
    pub uptime_ms: u64,
    pub peers: u32,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct MobileSessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub updated_at_ms: u64,
}

#[derive(uniffi::Object)]
pub struct MobileHost {
    rt: tokio::runtime::Runtime,
    core: Arc<CoreRuntime>,
    local: LocalClient,
}

fn init_platform_logger() {
    LOGGER_INIT.call_once(|| {
        #[cfg(target_os = "android")]
        {
            android_logger::init_once(
                android_logger::Config::default()
                    .with_max_level(log::LevelFilter::Info)
                    .with_tag("qaqh-core"),
            );
        }
    });
}

#[uniffi::export]
impl MobileHost {
    /// Boot an embedded headless QAQ-Harness core rooted at Android's private `data_root`.
    #[uniffi::constructor]
    pub fn boot(data_root: String, os_user: String) -> Result<Arc<Self>, CoreError> {
        init_platform_logger();
        let trimmed_root = data_root.trim();
        if trimmed_root.is_empty() {
            return Err(CoreError::InvalidArgument {
                message: "data_root must not be empty".to_string(),
            });
        }
        let trimmed_user = os_user.trim();
        if trimmed_user.is_empty() {
            return Err(CoreError::InvalidArgument {
                message: "os_user must not be empty".to_string(),
            });
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("qaqh-mobile")
            .enable_all()
            .build()
            .map_err(|error| CoreError::Runtime {
                message: format!("build tokio runtime: {error}"),
            })?;

        let mut options = BootOptions::embedded();
        options.data_root = Some(PathBuf::from(trimmed_root));
        options.os_user = Some(trimmed_user.to_string());

        let core = rt
            .block_on(CoreRuntime::boot(options))
            .map_err(|message| CoreError::BootFailed { message })?;
        let local = LocalClient::new(Arc::clone(&core), "android-local");

        Ok(Arc::new(Self { rt, core, local }))
    }

    pub fn data_root(&self) -> String {
        self.core.data_root().to_string_lossy().into_owned()
    }

    pub fn health(&self) -> Result<HostHealth, CoreError> {
        let resp = self.call_v3(ControlRequest::System(SystemRequest::Health))?;
        match resp {
            ControlResponse::System(SystemResponse::Health { uptime_ms, peers }) => {
                Ok(HostHealth { uptime_ms, peers })
            }
            other => Err(CoreError::Runtime {
                message: format!("unexpected health response: {other:?}"),
            }),
        }
    }

    pub fn list_sessions(&self, include_archived: bool) -> Result<Vec<MobileSessionSummary>, CoreError> {
        let resp = self.call_v3(ControlRequest::Session(SessionRequest::List {
            include_archived,
        }))?;
        match resp {
            ControlResponse::Session(SessionResponse::Sessions(items)) => Ok(items
                .into_iter()
                .map(|s| MobileSessionSummary {
                    id: s.session_id.as_str().to_string(),
                    title: s.title,
                    cwd: s.cwd,
                    updated_at_ms: s.updated_at_ms,
                })
                .collect()),
            other => Err(CoreError::Runtime {
                message: format!("unexpected session list response: {other:?}"),
            }),
        }
    }

    /// Zero-copy read of an Android SAF `ParcelFileDescriptor.detachFd()` without copying to disk.
    /// Ownership of `fd` is transferred to Rust and closed on return.
    pub fn read_attachment_fd(&self, fd: i32, max_bytes: u64) -> Result<Vec<u8>, CoreError> {
        if fd < 0 {
            return Err(CoreError::InvalidArgument {
                message: format!("invalid file descriptor: {fd}"),
            });
        }
        let cap = if max_bytes == 0 {
            DEFAULT_MAX_ATTACHMENT_BYTES
        } else {
            max_bytes
        };
        read_raw_fd_bounded(fd, cap)
    }

    pub fn shutdown(&self) {
        let _ = self.core.shutdown_token().send(true);
    }
}

impl MobileHost {
    fn call_v3(&self, request: ControlRequest) -> Result<ControlResponse, CoreError> {
        self.rt.block_on(async {
            tokio::time::timeout(CALL_TIMEOUT, self.local.call(request))
                .await
                .map_err(|_| CoreError::Runtime {
                    message: "in-process V3 call timed out".to_string(),
                })?
                .map_err(CoreError::from)
        })
    }
}

#[cfg(unix)]
fn read_raw_fd_bounded(fd: i32, max_bytes: u64) -> Result<Vec<u8>, CoreError> {
    use std::io::Read as _;
    use std::os::fd::FromRawFd as _;

    // SAFETY: Caller (Android ContentResolver.openFileDescriptor().detachFd()) transfers
    // exclusive ownership of a valid, open file descriptor to Rust.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut limited = file.take(max_bytes.saturating_add(1));
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|error| CoreError::Io {
            message: format!("read fd {fd}: {error}"),
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(CoreError::InvalidArgument {
            message: format!("attachment exceeds max_bytes ({max_bytes})"),
        });
    }
    Ok(buf)
}

#[cfg(not(unix))]
fn read_raw_fd_bounded(_fd: i32, _max_bytes: u64) -> Result<Vec<u8>, CoreError> {
    Err(CoreError::Runtime {
        message: "raw fd attachment reading is only supported on Unix/Android".to_string(),
    })
}
