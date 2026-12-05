#![allow(clippy::undocumented_unsafe_blocks)]

uniffi::setup_scaffolding!();

mod error;
mod types;

use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::Duration;

use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest, CommandResponse, ConfigRequest, ConfigResponse,
    ContentRef, ControlRequest, ControlResponse, InputId, InteractionId, JsonText, ModelSelection,
    ModelSelectionOptions, SessionId, SessionRequest, SessionResponse, SystemRequest,
    SystemResponse,
};
use qaqharness_core::runtime::local::LocalClient;
use qaqharness_core::runtime::{BootOptions, CoreRuntime};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

pub use error::CoreError;
pub use types::{
    HostHealth, MobileAskAnswer, MobileBlockView, MobileEventListener, MobileInteractionView,
    MobilePermissionScope, MobileSessionEvent, MobileSessionSnapshot, MobileSessionSummary,
    MobileSubscription, MobileToolCallView, ProviderCatalogSnapshot, SubscriptionAttached,
};

const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_MAX_ATTACHMENT_BYTES: u64 = 16 * 1024 * 1024;

static LOGGER_INIT: Once = Once::new();

#[derive(uniffi::Object)]
pub struct MobileHost {
    rt: tokio::runtime::Runtime,
    core: Arc<CoreRuntime>,
    local: LocalClient,
    virtual_workspace: PathBuf,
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
            std::panic::set_hook(Box::new(|info| {
                log::error!("[RUST PANIC] {info}");
            }));
        }
    });
}

fn parse_session_id(raw: &str) -> Result<SessionId, CoreError> {
    SessionId::new(raw.to_string()).map_err(|error| CoreError::InvalidArgument {
        detail: format!("invalid session_id: {error}"),
    })
}

fn parse_interaction_id(raw: &str) -> Result<InteractionId, CoreError> {
    InteractionId::new(raw.to_string()).map_err(|error| CoreError::InvalidArgument {
        detail: format!("invalid interaction_id: {error}"),
    })
}

fn parse_input_id(raw: &str) -> Result<InputId, CoreError> {
    InputId::new(raw.to_string()).map_err(|error| CoreError::InvalidArgument {
        detail: format!("invalid input_id: {error}"),
    })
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
                detail: "data_root must not be empty".to_string(),
            });
        }
        let trimmed_user = os_user.trim();
        if trimmed_user.is_empty() {
            return Err(CoreError::InvalidArgument {
                detail: "os_user must not be empty".to_string(),
            });
        }

        let virtual_workspace = PathBuf::from(trimmed_root).join("virtual_workspace");
        std::fs::create_dir_all(&virtual_workspace).map_err(|error| CoreError::Io {
            detail: format!("create virtual workspace: {error}"),
        })?;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("qaqh-mobile")
            .enable_all()
            .build()
            .map_err(|error| CoreError::Runtime {
                detail: format!("build tokio runtime: {error}"),
            })?;

        let mut options = BootOptions::embedded();
        options.data_root = Some(PathBuf::from(trimmed_root));
        options.os_user = Some(trimmed_user.to_string());

        let core = rt
            .block_on(CoreRuntime::boot(options))
            .map_err(|message| CoreError::BootFailed { detail: message })?;
        let local = LocalClient::new(Arc::clone(&core), "android-local");

        Ok(Arc::new(Self {
            rt,
            core,
            local,
            virtual_workspace,
        }))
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
                detail: format!("unexpected health response: {other:?}"),
            }),
        }
    }

    pub fn list_sessions(
        &self,
        include_archived: bool,
    ) -> Result<Vec<MobileSessionSummary>, CoreError> {
        let resp = self.call_v3(ControlRequest::Session(SessionRequest::List {
            include_archived,
        }))?;
        match resp {
            ControlResponse::Session(SessionResponse::Sessions(items)) => {
                Ok(items.into_iter().map(Into::into).collect())
            }
            other => Err(CoreError::Runtime {
                detail: format!("unexpected session list response: {other:?}"),
            }),
        }
    }

    pub fn create_session(&self, title: Option<String>) -> Result<MobileSessionSummary, CoreError> {
        let cwd = Some(self.virtual_workspace.to_string_lossy().into_owned());
        let resp = self.call_v3(ControlRequest::Session(SessionRequest::Create {
            title,
            cwd,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            handoff_from: None,
        }))?;
        match resp {
            ControlResponse::Session(SessionResponse::Created(summary)) => Ok(summary.into()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected create session response: {other:?}"),
            }),
        }
    }

    pub fn rename_session(
        &self,
        session_id: String,
        title: String,
    ) -> Result<MobileSessionSummary, CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let resp = self.call_v3(ControlRequest::Session(SessionRequest::Rename {
            session_id,
            title,
        }))?;
        match resp {
            ControlResponse::Session(SessionResponse::Summary(summary)) => Ok(summary.into()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected rename session response: {other:?}"),
            }),
        }
    }

    pub fn archive_session(&self, session_id: String) -> Result<MobileSessionSummary, CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let resp = self.call_v3(ControlRequest::Session(SessionRequest::Archive {
            session_id,
        }))?;
        match resp {
            ControlResponse::Session(SessionResponse::Summary(summary)) => Ok(summary.into()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected archive session response: {other:?}"),
            }),
        }
    }

    pub fn session_snapshot(
        &self,
        session_id: String,
        tail_blocks: u32,
        tail_turns: u32,
    ) -> Result<MobileSessionSnapshot, CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let resp = self.rt.block_on(async {
            tokio::time::timeout(
                CALL_TIMEOUT,
                self.local
                    .session_snapshot(&session_id, tail_blocks, tail_turns),
            )
            .await
            .map_err(|_| CoreError::Runtime {
                detail: "in-process session_snapshot timed out".to_string(),
            })?
            .map_err(CoreError::from)
        })?;
        match resp {
            SessionResponse::Snapshot(snapshot) => Ok((*snapshot).into()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected snapshot response: {other:?}"),
            }),
        }
    }

    pub fn send_prompt(
        &self,
        session_id: String,
        input_id: String,
        text: String,
        inline_attachments: Vec<String>,
    ) -> Result<String, CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let input_id = parse_input_id(&input_id)?;
        let attachments = inline_attachments
            .into_iter()
            .map(|text| ContentRef::Inline { text })
            .collect();
        let resp = self.call_v3(ControlRequest::Command(CommandRequest::SendPrompt {
            session_id,
            input_id,
            text,
            attachments,
            images: Vec::new(),
        }))?;
        match resp {
            ControlResponse::Command(CommandResponse::Accepted { input_id }) => {
                Ok(input_id.as_str().to_string())
            }
            other => Err(CoreError::Runtime {
                detail: format!("unexpected send_prompt response: {other:?}"),
            }),
        }
    }

    pub fn cancel_turn(&self, session_id: String) -> Result<(), CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let resp = self.call_v3(ControlRequest::Command(CommandRequest::CancelTurn {
            session_id,
        }))?;
        match resp {
            ControlResponse::Command(CommandResponse::CancelAccepted) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected cancel_turn response: {other:?}"),
            }),
        }
    }

    pub fn approve_interaction(
        &self,
        session_id: String,
        interaction_id: String,
        scope: MobilePermissionScope,
    ) -> Result<(), CoreError> {
        self.respond_interaction(
            session_id,
            interaction_id,
            CommandInteractionResolution::Approve {
                scope: scope.into(),
            },
        )
    }

    pub fn reject_interaction(
        &self,
        session_id: String,
        interaction_id: String,
        reason: String,
    ) -> Result<(), CoreError> {
        self.respond_interaction(
            session_id,
            interaction_id,
            CommandInteractionResolution::Reject { text: reason },
        )
    }

    pub fn answer_interaction(
        &self,
        session_id: String,
        interaction_id: String,
        answers: Vec<MobileAskAnswer>,
    ) -> Result<(), CoreError> {
        self.respond_interaction(
            session_id,
            interaction_id,
            CommandInteractionResolution::Answer {
                answers: answers.into_iter().map(Into::into).collect(),
            },
        )
    }

    pub fn subscribe_session(
        &self,
        session_id: String,
        since_seq: u64,
        listener: Box<dyn MobileEventListener>,
    ) -> Result<Arc<MobileSubscription>, CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let subscription = self.rt.block_on(async {
            tokio::time::timeout(CALL_TIMEOUT, self.local.subscribe(&session_id, since_seq))
                .await
                .map_err(|_| CoreError::Runtime {
                    detail: "in-process subscribe timed out".to_string(),
                })?
                .map_err(CoreError::from)
        })?;

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let listener: Arc<dyn MobileEventListener> = Arc::from(listener);

        self.rt.spawn(async move {
            let mut sub = subscription;
            listener.on_attached(SubscriptionAttached {
                attach_seq: sub.attach_seq,
                timeline_epoch: sub.timeline_epoch,
                gap: sub.gap,
            });
            for frame in sub.replay.drain(..) {
                if *cancel_rx.borrow() {
                    listener.on_closed("cancelled".to_string());
                    return;
                }
                listener.on_event(types::project_event_frame(&frame));
            }
            loop {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => {
                        if changed.is_err() || *cancel_rx.borrow() {
                            listener.on_closed("cancelled".to_string());
                            break;
                        }
                    }
                    recv = sub.live.recv() => {
                        match recv {
                            Ok(frame) => listener.on_event(types::project_event_frame(&frame)),
                            Err(RecvError::Lagged(skipped)) => {
                                listener.on_closed(format!("lagged:{skipped}"));
                                break;
                            }
                            Err(RecvError::Closed) => {
                                listener.on_closed("stream_closed".to_string());
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Arc::new(MobileSubscription::new(cancel_tx)))
    }

    pub fn list_providers(&self) -> Result<ProviderCatalogSnapshot, CoreError> {
        let resp = self.call_v3(ControlRequest::Config(ConfigRequest::ListProviders))?;
        match resp {
            ControlResponse::Config(ConfigResponse::Providers { raw, revision }) => {
                Ok(ProviderCatalogSnapshot {
                    raw_json: raw.as_str().to_string(),
                    revision,
                })
            }
            other => Err(CoreError::Runtime {
                detail: format!("unexpected list_providers response: {other:?}"),
            }),
        }
    }

    pub fn upsert_provider(
        &self,
        provider_json: String,
        expected_revision: u64,
    ) -> Result<(), CoreError> {
        let provider = JsonText::new(provider_json);
        let resp = self.call_v3(ControlRequest::Config(ConfigRequest::UpsertProvider {
            provider,
            expected_revision,
        }))?;
        match resp {
            ControlResponse::Config(_) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected upsert_provider response: {other:?}"),
            }),
        }
    }

    pub fn delete_provider(
        &self,
        provider_id: String,
        expected_revision: u64,
    ) -> Result<(), CoreError> {
        let resp = self.call_v3(ControlRequest::Config(ConfigRequest::DeleteProvider {
            provider_id,
            expected_revision,
        }))?;
        match resp {
            ControlResponse::Config(_) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected delete_provider response: {other:?}"),
            }),
        }
    }

    pub fn upsert_provider_model(
        &self,
        provider_id: String,
        model_json: String,
        expected_revision: u64,
    ) -> Result<(), CoreError> {
        let model = JsonText::new(model_json);
        let resp = self.call_v3(ControlRequest::Config(ConfigRequest::UpsertProviderModel {
            provider_id,
            model,
            expected_revision,
        }))?;
        match resp {
            ControlResponse::Config(_) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected upsert_provider_model response: {other:?}"),
            }),
        }
    }

    pub fn set_default_model(
        &self,
        provider_id: String,
        model_id: String,
        expected_revision: u64,
    ) -> Result<(), CoreError> {
        let selection = ModelSelection {
            provider_id,
            model_id,
            options: ModelSelectionOptions::default(),
        };
        let resp = self.call_v3(ControlRequest::Config(ConfigRequest::SetDefaultModel {
            selection,
            expected_revision,
        }))?;
        match resp {
            ControlResponse::Config(_) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected set_default_model response: {other:?}"),
            }),
        }
    }

    /// Zero-copy read of an Android SAF `ParcelFileDescriptor.detachFd()` without copying to disk.
    /// Ownership of `fd` is transferred to Rust and closed on return.
    pub fn read_attachment_fd(&self, fd: i32, max_bytes: u64) -> Result<Vec<u8>, CoreError> {
        if fd < 0 {
            return Err(CoreError::InvalidArgument {
                detail: format!("invalid file descriptor: {fd}"),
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
    fn respond_interaction(
        &self,
        session_id: String,
        interaction_id: String,
        resolution: CommandInteractionResolution,
    ) -> Result<(), CoreError> {
        let session_id = parse_session_id(&session_id)?;
        let interaction_id = parse_interaction_id(&interaction_id)?;
        let resp = self.call_v3(ControlRequest::Command(
            CommandRequest::RespondInteraction {
                session_id,
                interaction_id,
                resolution,
            },
        ))?;
        match resp {
            ControlResponse::Command(CommandResponse::InteractionAccepted) => Ok(()),
            other => Err(CoreError::Runtime {
                detail: format!("unexpected respond_interaction response: {other:?}"),
            }),
        }
    }

    fn call_v3(&self, request: ControlRequest) -> Result<ControlResponse, CoreError> {
        self.rt.block_on(async {
            tokio::time::timeout(CALL_TIMEOUT, self.local.call(request))
                .await
                .map_err(|_| CoreError::Runtime {
                    detail: "in-process V3 call timed out".to_string(),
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
            detail: format!("read fd {fd}: {error}"),
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(CoreError::InvalidArgument {
            detail: format!("attachment exceeds max_bytes ({max_bytes})"),
        });
    }
    Ok(buf)
}

#[cfg(not(unix))]
fn read_raw_fd_bounded(_fd: i32, _max_bytes: u64) -> Result<Vec<u8>, CoreError> {
    Err(CoreError::Runtime {
        detail: "raw fd attachment reading is only supported on Unix/Android".to_string(),
    })
}
