
use std::sync::Arc;

use qaqh_protocol::{
    ResourceGauge, ResourceGaugeKind, RpcError, SystemRequest, SystemResponse,
};

use super::super::state::ServerState;
use super::CallContext;

pub(crate) struct SkeletonSystem {
    state: Arc<ServerState>,
}

impl SkeletonSystem {

    pub(crate) fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    pub(crate) async fn handle(
        &self,
        context: &CallContext,
        request: SystemRequest,
    ) -> Result<SystemResponse, RpcError> {
        match request {
            SystemRequest::Health => Ok(SystemResponse::Health {
                uptime_ms: self.state.uptime_ms(),
                peers: u32::try_from(self.state.peers.load(std::sync::atomic::Ordering::Relaxed))
                    .unwrap_or(u32::MAX),
            }),
            SystemRequest::Activity => {
                let sessions = self.state.sessions();
                let running_tool_calls: u32 = sessions
                    .iter()
                    .map(|session| session.running_tool_calls())
                    .sum();
                Ok(SystemResponse::Activity {
                    active_sessions: u32::try_from(sessions.len()).unwrap_or(u32::MAX),
                    running_tool_calls,
                })
            }
            SystemRequest::Version => Ok(SystemResponse::Version {
                build_id: self.state.config.build_id.clone(),
                protocol_rev: qaqh_protocol::PROTOCOL_REV,
            }),
            SystemRequest::ResourceSnapshot { since_seq } => {
                context.identity.require_owner("System::ResourceSnapshot")?;
                let sessions = self.state.sessions();
                let running_tool_calls: u64 = sessions
                    .iter()
                    .map(|session| u64::from(session.running_tool_calls()))
                    .sum();
                let active_sessions: u64 = sessions
                    .iter()
                    .filter(|session| session.activity() != qaqh_protocol::ActivityState::Idle)
                    .count() as u64;
                let (blob_entries, blob_bytes) = self.state.blobs.stats();
                let gauges = vec![
                    ResourceGauge {
                        kind: ResourceGaugeKind::Peers,
                        value: self.state.peers.load(std::sync::atomic::Ordering::Relaxed),
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::ActiveSessions,
                        value: active_sessions,
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::LoadedSessions,
                        value: sessions.len() as u64,
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::RunningToolCalls,
                        value: running_tool_calls,
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::ShellHandles,
                        value: self.state.shells.len() as u64,
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::BlobEntries,
                        value: blob_entries as u64,
                    },
                    ResourceGauge {
                        kind: ResourceGaugeKind::BlobBytes,
                        value: blob_bytes as u64,
                    },
                ];
                Ok(SystemResponse::ResourceSnapshot(
                    self.state.resources.snapshot(since_seq, gauges),
                ))
            }
            SystemRequest::Stop { graceful } => {

                context.identity.require_owner("System::Stop")?;
                let accepted = self.state.request_shutdown(graceful);
                Ok(SystemResponse::StopAck {
                    accepted,
                    reason: None,
                })
            }
            SystemRequest::StopIfIdle => {
                context.identity.require_owner("System::StopIfIdle")?;
                let busy = self
                    .state
                    .sessions()
                    .iter()
                    .any(|session| session.activity() != qaqh_protocol::ActivityState::Idle);
                if busy {
                    return Ok(SystemResponse::StopAck {
                        accepted: false,
                        reason: Some("有会话仍在运行，拒绝停机".to_string()),
                    });
                }
                self.state.request_shutdown(true);
                Ok(SystemResponse::StopAck {
                    accepted: true,
                    reason: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod smoke {
    use super::super::{SkeletonBackend, SystemFacade};
    use super::*;
    use crate::v3_server::facade::test_support;
    use qaqh_protocol::SystemResponse;

    #[tokio::test]
    async fn health_reports_real_uptime_and_version_reports_build_id() {
        let rig = test_support::rig();
        let context = test_support::owner_context(&rig);
        let backend: &SkeletonBackend = &rig.backend;
        let health = backend
            .handle_system(&context, SystemRequest::Health)
            .await
            .expect("Health 必须可用");
        match health {
            SystemResponse::Health { peers, .. } => assert_eq!(peers, 0),
            other => panic!("Health 回执形状不符：{other:?}"),
        }
        let version = backend
            .handle_system(&context, SystemRequest::Version)
            .await
            .expect("Version 必须可用");
        match version {
            SystemResponse::Version { build_id, .. } => {
                assert_eq!(build_id, rig.state.config.build_id)
            }
            other => panic!("Version 回执形状不符：{other:?}"),
        }
    }

    #[tokio::test]
    async fn stop_requires_owner_scope() {
        let rig = test_support::rig();
        let device = test_support::device_context(&rig);
        let error = rig
            .backend
            .handle_system(&device, SystemRequest::Stop { graceful: true })
            .await
            .expect_err("已配对设备无权停机");
        assert_eq!(error.code, qaqh_protocol::ErrorCode::PermissionDenied);
        assert!(!rig.state.shutdown_requested());
    }

    #[tokio::test]
    async fn resource_snapshot_is_owner_only_read_only_and_reports_exact_blob_gauges() {
        let rig = test_support::rig();
        let owner = test_support::owner_context(&rig);
        let device = test_support::device_context(&rig);
        let backend: &SkeletonBackend = &rig.backend;

        let req = SystemRequest::ResourceSnapshot { since_seq: None };
        assert!(!req.is_mutating());

        let err = backend
            .handle_system(&device, req.clone())
            .await
            .expect_err("paired device must not read internal resource snapshot");
        assert_eq!(err.code, qaqh_protocol::ErrorCode::PermissionDenied);

        let payload = vec![0xAB; 128];
        let _ = rig.state.blobs.put(payload);

        let reply = backend
            .handle_system(&owner, req)
            .await
            .expect("owner must read resource snapshot");
        match reply {
            SystemResponse::ResourceSnapshot(snap) => {
                assert_eq!(snap.latest_seq, 1);
                assert!(snap.gauges.iter().any(|g| {
                    g.kind == ResourceGaugeKind::BlobEntries && g.value == 1
                }));
                assert!(snap.gauges.iter().any(|g| {
                    g.kind == ResourceGaugeKind::BlobBytes && g.value == 128
                }));
            }
            other => panic!("unexpected ResourceSnapshot reply: {other:?}"),
        }
    }
}
