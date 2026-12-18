
use std::sync::Arc;

use qaqh_protocol::{ErrorCode, RpcError, SessionSnapshot, TeamAgentResidency, TranscriptPage};

use super::super::{RealBackend, internal};
use super::rpc;
use crate::v3_server::session_runtime::SessionRuntime;

pub(super) async fn snapshot(
    backend: &RealBackend,
    runtime: &Arc<SessionRuntime>,
    tail_blocks: u32,
    _tail_turns: u32,
) -> Result<SessionSnapshot, RpcError> {
    let id = runtime.id.clone();
    let service = backend.service.clone();
    let raw = id.as_str().to_string();
    let tail = tail_blocks.clamp(1, 500);
    let owner = service.owners().get_or_create(&raw);

    let mut state = owner
        .snapshot_tailed(tail)
        .await
        .map_err(|error| internal(error.to_string()))?;

    for subagent in &mut state.subagents {
        let loaded = backend
            .service
            .agent_residency_loaded(subagent.session_id.as_str())
            .map_err(|error| internal(error.to_string()))?;
        subagent.residency = if loaded {
            TeamAgentResidency::Loaded
        } else {
            TeamAgentResidency::Unloaded
        };
    }
    runtime.set_activity(state.activity);
    runtime.set_tool_mode(state.tool_mode.clone());
    #[cfg(feature = "desktop")]
    backend.acp_clients.fill_snapshot_options(&mut state);

    Ok(state)
}

pub(super) async fn page(
    backend: &RealBackend,
    runtime: &Arc<SessionRuntime>,
    before_ord: u64,
    limit: u32,
    timeline_epoch: u64,
) -> Result<TranscriptPage, RpcError> {
    let service = backend.service.clone();
    let raw = runtime.id.as_str().to_string();
    let limit = limit.clamp(1, 500);
    let owner = service.owners().get_or_create(&raw);

    owner
        .transcript_page(before_ord, limit, timeline_epoch)
        .await
        .map_err(|error| match &error {
            qaqh_session::db::DbError::StaleCursor { .. } => rpc(
                ErrorCode::StaleCursor,
                "时间线代际已变化，必须重取快照",
            ),
            other => internal(other.to_string()),
        })
}
