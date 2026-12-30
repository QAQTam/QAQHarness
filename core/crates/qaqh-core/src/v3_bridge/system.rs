use std::sync::atomic::Ordering;

use qaqh_protocol::{
    ResourceGauge, ResourceGaugeKind, RpcError, SystemRequest, SystemResponse,
};

use super::RealBackend;
use crate::v3_server::facade::CallContext;

pub(crate) async fn handle(
    backend: &RealBackend,
    context: &CallContext,
    request: SystemRequest,
) -> Result<SystemResponse, RpcError> {
    match request {
        SystemRequest::Health => Ok(SystemResponse::Health {
            uptime_ms: backend.state.uptime_ms(),
            peers: u32::try_from(backend.state.peers.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
        }),
        SystemRequest::Activity => {

            let (_, sessions) = backend.service.activity_snapshot();
            let active_sessions = sessions
                .iter()
                .filter(|session| {
                    !matches!(
                        session.state,
                        qaqh_protocol::ActivityState::Idle
                    )
                })
                .count();
            let running_tool_calls = backend
                .state
                .sessions()
                .iter()
                .map(|session| session.running_tool_calls())
                .sum();
            Ok(SystemResponse::Activity {
                active_sessions: u32::try_from(active_sessions).unwrap_or(u32::MAX),
                running_tool_calls,
            })
        }
        SystemRequest::Version => Ok(SystemResponse::Version {
            build_id: backend.state.config.build_id.clone(),
            protocol_rev: qaqh_protocol::PROTOCOL_REV,
        }),
        SystemRequest::ResourceSnapshot { since_seq } => {
            context.identity.require_owner("System::ResourceSnapshot")?;
            let (_, activities) = backend.service.activity_snapshot();
            let active_sessions = activities
                .iter()
                .filter(|session| !matches!(session.state, qaqh_protocol::ActivityState::Idle))
                .count() as u64;
            let loaded = backend.state.sessions();
            let running_tool_calls: u64 = loaded
                .iter()
                .map(|session| u64::from(session.running_tool_calls()))
                .sum();
            let (blob_entries, blob_bytes) = backend.state.blobs.stats();
            let counts = backend.service.resource_counts();
            let mut gauges = vec![
                ResourceGauge {
                    kind: ResourceGaugeKind::Peers,
                    value: backend.state.peers.load(Ordering::Relaxed),
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::ActiveSessions,
                    value: active_sessions,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::LoadedSessions,
                    value: loaded.len() as u64,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::RunningToolCalls,
                    value: running_tool_calls,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::ShellHandles,
                    value: backend.state.shells.len() as u64,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::BlobEntries,
                    value: blob_entries as u64,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::BlobBytes,
                    value: blob_bytes as u64,
                },
                ResourceGauge {
                    kind: ResourceGaugeKind::ImageCacheEntries,
                    value: counts.image_cache_entries,
                },
            ];
            if let Some(mcp_connections) = counts.mcp_connections {
                gauges.push(ResourceGauge {
                    kind: ResourceGaugeKind::McpConnections,
                    value: mcp_connections,
                });
            }
            Ok(SystemResponse::ResourceSnapshot(
                backend.state.resources.snapshot(since_seq, gauges),
            ))
        }
        SystemRequest::Stop { graceful } => {
            context.identity.require_owner("System::Stop")?;
            Ok(SystemResponse::StopAck {
                accepted: true,
                reason: Some(format!("graceful={graceful}")),
            })
        }
        SystemRequest::StopIfIdle => {
            context.identity.require_owner("System::StopIfIdle")?;
            let busy = backend.service.has_active_work();
            if busy {
                return Ok(SystemResponse::StopAck {
                    accepted: false,
                    reason: Some("有会话仍在运行，拒绝停机".to_string()),
                });
            }
            Ok(SystemResponse::StopAck {
                accepted: true,
                reason: None,
            })
        }
    }
}
