
#![allow(clippy::undocumented_unsafe_blocks)]

uniffi::setup_scaffolding!();

mod error;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

pub use error::CoreError;

use qaqh_client::types::{CommandOptions, ConversationSendMessage};
use qaqh_client::v2_stream::V2StreamStatus;
use qaqh_client::{
    Client, ClientError, ClientHandlers, ClientOptions, QueryRequest, RemoteEndpoint,
    sanitize_session_list,
};
use qaqh_ringing::{CommandTarget, RingingCommand, RingingV2ApprovalRespondRequest};

const CALL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(uniffi::Record, Debug, Clone)]
pub struct PairResult {
    pub device_id: String,
    pub device_token: String,
    pub scope: String,
    pub daemon_version: String,
    pub protocol_version: u32,
}

#[derive(uniffi::Record, Debug, Clone)]
pub struct LeaseState {
    pub client_instance_id: String,
    pub client_session_id: String,
    pub server_epoch: String,
    pub lease_ttl_ms: u64,
    pub renew_interval_ms: u64,
}

#[derive(uniffi::Enum, Debug, Clone)]
pub enum StreamStatus {
    Connecting,
    Open {
        server_epoch: String,
        cursor: Option<String>,
    },
    Reconnecting {
        retry_ms: u64,
        reason: Option<String>,
    },
    Closed {
        reason: String,
    },
}

impl From<V2StreamStatus> for StreamStatus {
    fn from(status: V2StreamStatus) -> Self {
        match status {
            V2StreamStatus::Connecting => Self::Connecting,
            V2StreamStatus::Open {
                server_epoch,
                cursor,
            } => Self::Open {
                server_epoch,
                cursor,
            },
            V2StreamStatus::Reconnecting {
                retry_ms,
                reason,
                last_cursor: _,
            } => Self::Reconnecting {
                retry_ms,
                reason: reason.map(|r| match r {
                    qaqh_client::ReconnectReason::Lagged { skipped } => format!("lagged:{skipped}"),
                    qaqh_client::ReconnectReason::StreamTerminated { code } => {
                        format!("stream_terminated:{code}")
                    }
                }),
            },
            V2StreamStatus::Closed { reason } => Self::Closed { reason },
        }
    }
}

#[uniffi::export(callback_interface)]
pub trait CoreHandlers: Send + Sync {

    fn on_event(&self, session_id: String, seq: u64, event_json: String);

    fn on_reset(&self, session_id: String, reason: String);

    fn on_status(&self, session_id: String, status: StreamStatus);

    fn on_liveness(&self);
}

#[cfg(target_os = "android")]
fn init_android_logger() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("qaqh-core"),
    );
}

#[cfg(not(target_os = "android"))]
fn init_android_logger() {}

async fn with_timeout<T>(
    future: impl Future<Output = Result<T, ClientError>>,
) -> Result<T, CoreError> {
    match tokio::time::timeout(CALL_TIMEOUT, future).await {
        Ok(result) => result.map_err(CoreError::from),
        Err(_) => Err(CoreError::Transport {
            detail: format!("request timed out after {}s", CALL_TIMEOUT.as_secs()),
        }),
    }
}

fn to_json_string<T: serde::Serialize>(value: &T) -> Result<String, CoreError> {
    serde_json::to_string(value).map_err(|error| CoreError::Protocol {
        detail: format!("serialize: {error}"),
    })
}

fn parse_json(raw: &str) -> Result<Value, CoreError> {
    serde_json::from_str(raw).map_err(|error| CoreError::Protocol {
        detail: format!("invalid json: {error}"),
    })
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn pair_device(
    base_url: String,
    pairing_token: String,
    device_name: String,
    platform: String,
    tls_fp: Option<String>,
) -> Result<PairResult, CoreError> {
    init_android_logger();
    let response = qaqh_client::pair_remote(
        &base_url,
        &pairing_token,
        &device_name,
        &platform,
        tls_fp.as_deref(),
    )
    .await?;
    Ok(PairResult {
        device_id: response.device_id,
        device_token: response.device_token,
        scope: response.scope,
        daemon_version: response.daemon_version,
        protocol_version: response.protocol_version,
    })
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn connect_client(
    base_url: String,
    device_token: String,
    tls_fp: Option<String>,
    handlers: Box<dyn CoreHandlers>,
) -> Result<Arc<QaqhClient>, CoreError> {
    init_android_logger();

    let handlers: Arc<dyn CoreHandlers> = handlers.into();
    let bridge = ClientHandlers {
        on_v2_event: {
            let handlers = Arc::clone(&handlers);
            Arc::new(move |seed, frame| {
                let event_json =
                    serde_json::to_string(&frame.event).unwrap_or_else(|_| "{}".to_string());
                handlers.on_event(seed, frame.seq, event_json);
            })
        },
        on_v2_reset: {
            let handlers = Arc::clone(&handlers);
            Arc::new(move |seed, reset| handlers.on_reset(seed, reset.reason))
        },
        on_v2_status: {
            let handlers = Arc::clone(&handlers);
            Arc::new(move |seed, status| handlers.on_status(seed, status.into()))
        },
        on_liveness: {
            let handlers = Arc::clone(&handlers);
            Arc::new(move || handlers.on_liveness())
        },
    };
    let client = Client::connect_async(ClientOptions {
        handlers: bridge,
        launch_daemon_if_missing: false,
        remote: Some(RemoteEndpoint {
            base_url,
            token: device_token,
            tls_fp,
        }),
        ..ClientOptions::default()
    })
    .await?;
    Ok(Arc::new(QaqhClient { inner: client }))
}

#[derive(uniffi::Object)]
pub struct QaqhClient {
    inner: Client,
}

impl Drop for QaqhClient {

    fn drop(&mut self) {
        self.inner.close();
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl QaqhClient {

    pub async fn lease_state(&self) -> Option<LeaseState> {
        let state = self.inner.v2_session_state().await?;
        Some(LeaseState {
            client_instance_id: state.client_instance_id,
            client_session_id: state.client_session_id,
            server_epoch: state.server_epoch,
            lease_ttl_ms: state.lease_ttl_ms,
            renew_interval_ms: state.renew_interval_ms,
        })
    }

    pub async fn attach(&self, session_id: String) -> Result<String, CoreError> {
        let ack = with_timeout(self.inner.attach(&session_id)).await?;
        to_json_string(&ack)
    }

    pub async fn activate_stream(&self, session_id: String) -> Result<(), CoreError> {
        self.inner.activate_stream(&session_id).await;
        Ok(())
    }

    pub async fn deactivate_stream(&self, session_id: String) -> Result<(), CoreError> {
        self.inner.deactivate_stream(&session_id).await;
        Ok(())
    }

    pub async fn bootstrap_json(&self, session_id: String) -> Result<String, CoreError> {

        let bootstrap = with_timeout(self.inner.bootstrap(&session_id, None)).await?;
        to_json_string(&bootstrap)
    }

    pub async fn session_list_json(&self) -> Result<String, CoreError> {
        let mut value = with_timeout(self.inner.query(QueryRequest::SessionList)).await?;
        value = sanitize_session_list(value);
        Ok(value.to_string())
    }

    pub async fn session_activity_json(&self) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::SessionActivity))
                .await?
                .to_string(),
        )
    }

    pub async fn workspace_list_json(&self) -> Result<String, CoreError> {
        Ok(with_timeout(self.inner.query(QueryRequest::WorkspaceList))
            .await?
            .to_string())
    }

    pub async fn config_load_json(&self) -> Result<String, CoreError> {
        Ok(with_timeout(self.inner.query(QueryRequest::ConfigLoad))
            .await?
            .to_string())
    }

    pub async fn skills_list_tools_json(&self) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::SkillsListTools))
                .await?
                .to_string(),
        )
    }

    pub async fn skills_catalog_json(&self, cwd: Option<String>) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::SkillsCatalog { cwd }))
                .await?
                .to_string(),
        )
    }

    pub async fn fs_list_json(&self, path: String) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::FsList { path }))
                .await?
                .to_string(),
        )
    }

    pub async fn fs_read_json(&self, path: String, max_bytes: u64) -> Result<String, CoreError> {
        Ok(with_timeout(self.inner.query(QueryRequest::FsRead {
            path,
            max_bytes: Some(max_bytes),
        }))
        .await?
        .to_string())
    }

    pub async fn session_dashboard_json(&self, session_id: String) -> Result<String, CoreError> {
        Ok(with_timeout(
            self.inner
                .query(QueryRequest::SessionDashboard { session_id }),
        )
        .await?
        .to_string())
    }

    pub async fn todo_status_json(&self, session_id: String) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::TodoStatus { session_id }))
                .await?
                .to_string(),
        )
    }

    pub async fn session_meta_json(&self, session_id: String) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::SessionMeta { session_id }))
                .await?
                .to_string(),
        )
    }

    pub async fn plan_read_json(&self, session_id: String) -> Result<String, CoreError> {
        Ok(
            with_timeout(self.inner.query(QueryRequest::PlanRead { session_id }))
                .await?
                .to_string(),
        )
    }

    pub async fn send_command_json(
        &self,
        session_id: Option<String>,
        command_json: String,
    ) -> Result<String, CoreError> {
        let command: RingingCommand =
            serde_json::from_value(parse_json(&command_json)?).map_err(|error| {
                CoreError::Protocol {
                    detail: format!("unknown command shape: {error}"),
                }
            })?;
        let target = match session_id {
            Some(id) => CommandTarget::Session { session_id: id },
            None => CommandTarget::Global,
        };
        let ack = with_timeout(
            self.inner
                .send_command(target, command, CommandOptions::default()),
        )
        .await?;
        to_json_string(&ack)
    }

    pub async fn respond_tool_permission(
        &self,
        session_id: String,
        tool_call_id: String,
        approved: bool,
    ) -> Result<String, CoreError> {
        self.send_command_json(
            Some(session_id),
            to_json_string(&RingingCommand::ToolPermissionRespond {
                tool_call_id,
                approved,
                trust_folder: false,
                scope: None,
            })?,
        )
        .await
    }

    pub async fn respond_ask(
        &self,
        session_id: String,
        interaction_id: String,
        answers_json: String,
    ) -> Result<String, CoreError> {
        let answers = serde_json::from_value(parse_json(&answers_json)?).map_err(|error| {
            CoreError::Protocol {
                detail: format!("invalid answers: {error}"),
            }
        })?;
        self.send_command_json(
            Some(session_id),
            to_json_string(&RingingCommand::InteractionAskRespond {
                interaction_id,
                answers,
            })?,
        )
        .await
    }

    pub async fn send_message(
        &self,
        session_id: String,
        text: String,
    ) -> Result<String, CoreError> {
        self.send_command_json(
            Some(session_id),
            to_json_string(&RingingCommand::ConversationSendMessage(
                ConversationSendMessage {
                    text,
                    images: Vec::new(),
                    attachments: None,
                    message_id: None,
                    input_purpose: Default::default(),
                    as_system: false,
                    inter_agent: None,
                    subagent_terminal: None,
                    widget_context: None,
                },
            ))?,
        )
        .await
    }

    pub async fn cancel_turn(
        &self,
        session_id: String,
        turn_id: Option<String>,
    ) -> Result<String, CoreError> {
        self.send_command_json(
            Some(session_id),
            to_json_string(&RingingCommand::ConversationCancel { turn_id })?,
        )
        .await
    }

    pub async fn device_challenges_json(&self, session_id: String) -> Result<String, CoreError> {
        let challenges = with_timeout(self.inner.device_challenges(&session_id)).await?;
        to_json_string(&challenges)
    }

    pub async fn respond_device_approval(
        &self,
        session_id: String,
        challenge_id: String,
        decision: String,
        payload_json: Option<String>,
    ) -> Result<String, CoreError> {
        let payload = match payload_json {
            Some(raw) => parse_json(&raw)?,
            None => Value::Null,
        };
        let ack = with_timeout(self.inner.respond_device_approval(
            &session_id,
            RingingV2ApprovalRespondRequest {
                challenge_id,
                decision,
                payload,
            },
        ))
        .await?;
        to_json_string(&ack)
    }

    pub async fn service_json(
        &self,
        method: String,
        params_json: Option<String>,
    ) -> Result<String, CoreError> {
        let params = match params_json {
            Some(raw) => parse_json(&raw)?,
            None => Value::Null,
        };
        let value = with_timeout(self.inner.service_call(&method, params)).await?;
        Ok(value.to_string())
    }

    pub async fn download_content(&self, content_ref: String) -> Result<Vec<u8>, CoreError> {
        let reference = parse_json(&content_ref).and_then(|value| {
            serde_json::from_value(value).map_err(|error| CoreError::Protocol {
                detail: format!("invalid ContentRef: {error}"),
            })
        })?;
        with_timeout(self.inner.download_content(&reference)).await
    }

    pub async fn upload_content(
        &self,
        session_id: String,
        media_type: String,
        data: Vec<u8>,
    ) -> Result<String, CoreError> {
        let reference =
            with_timeout(self.inner.upload_content(&session_id, &media_type, data)).await?;
        to_json_string(&reference)
    }

    pub fn shutdown(&self) {
        self.inner.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_permission_command_json_roundtrips() {
        let raw = r#"{"type":"tool.permission.respond","tool_call_id":"call_01","approved":true}"#;
        let command: RingingCommand = serde_json::from_value(parse_json(raw).unwrap()).unwrap();
        assert!(matches!(
            command,
            RingingCommand::ToolPermissionRespond { approved: true, .. }
        ));
    }

    #[test]
    fn unknown_command_shape_is_rejected() {
        let raw = r#"{"type":"no.such.command"}"#;
        let parsed = parse_json(raw).unwrap();
        assert!(serde_json::from_value::<RingingCommand>(parsed).is_err());
    }

    #[test]
    fn stream_status_maps_all_variants() {
        assert!(matches!(
            StreamStatus::from(V2StreamStatus::Connecting),
            StreamStatus::Connecting
        ));
        assert!(matches!(
            StreamStatus::from(V2StreamStatus::Open {
                server_epoch: "ep".into(),
                cursor: Some("ep:0".into()),
            }),
            StreamStatus::Open { cursor: Some(c), .. } if c == "ep:0"
        ));
        assert!(matches!(
            StreamStatus::from(V2StreamStatus::Reconnecting {
                retry_ms: 1000,
                reason: Some(qaqh_client::ReconnectReason::StreamTerminated {
                    code: "resync".into()
                }),
                last_cursor: None,
            }),
            StreamStatus::Reconnecting { retry_ms: 1000, reason: Some(r), .. }
                if r == "stream_terminated:resync"
        ));
        assert!(matches!(
            StreamStatus::from(V2StreamStatus::Closed { reason: "x".into() }),
            StreamStatus::Closed { .. }
        ));
    }

    #[test]
    fn client_error_maps_to_judgable_variants() {
        let api = CoreError::from(ClientError::Api {
            status: 403,
            code: "lease_required".into(),
            message: "m".into(),
        });
        assert!(
            matches!(api, CoreError::Api { code, status: 403, .. } if code == "lease_required")
        );
        let http = CoreError::from(ClientError::Http {
            status: 401,
            path: "/p".into(),
        });
        assert!(matches!(http, CoreError::Http { status: 401, .. }));
    }

    #[tokio::test]
    async fn connect_rejects_bad_base_url_before_network() {
        let result = connect_client(
            "ftp://not-http".into(),
            "token".into(),
            None,
            Box::new(TestHandlers),
        )
        .await;
        assert!(matches!(result, Err(CoreError::Discovery { .. })));
    }

    #[tokio::test]
    async fn pair_device_rejects_bad_base_url_before_network() {
        let result = pair_device(
            "nope".into(),
            "t".into(),
            "d".into(),
            "android".into(),
            None,
        )
        .await;
        assert!(matches!(result, Err(CoreError::Discovery { .. })));
    }

    struct TestHandlers;
    impl CoreHandlers for TestHandlers {
        fn on_event(&self, _session_id: String, _seq: u64, _event_json: String) {}
        fn on_reset(&self, _session_id: String, _reason: String) {}
        fn on_status(&self, _session_id: String, _status: StreamStatus) {}
        fn on_liveness(&self) {}
    }
}
