//! V3 session 读面(v4.10 P5-1):owner `snapshot_tailed` / `transcript_page`
//! 直产 `qaqh_ringing_v3` DTO,daemon 只做进程内存事实(residency、活动态、
//! 工具模式、代际簿)的薄覆写;旧 contract→v3 块/交互/工具投影随 P5-1 退役。

use std::sync::Arc;

use qaqh_ringing_v3::{ErrorCode, RpcError, SessionSnapshot, TeamAgentResidency, TranscriptPage};

use super::super::{RealBackend, internal, projection};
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
    // Owner 直产 V3 快照(db::view::load_session_snapshot):尾窗回合边界回退、
    // pending interactions、工具卡、子代理、goal、pinned compaction 全在内;
    // seq 由 owner 以当前事件水位覆写(「先取水位,再读库」纪律)。
    let mut state = owner
        .snapshot_tailed(tail)
        .await
        .map_err(|error| internal(error.to_string()))?;
    // residency 是进程内存事实,DB 投影恒 Unloaded;这里按 registry 现态覆写。
    for subagent in &mut state.subagents {
        let child = subagent.session_id.as_str().to_string();
        let service = backend.service.clone();
        let loaded = RealBackend::blocking(move || {
            service
                .agent_residency_loaded(&child)
                .map_err(|error| error.to_string())
        })
        .await?;
        subagent.residency = if loaded {
            TeamAgentResidency::Loaded
        } else {
            TeamAgentResidency::Unloaded
        };
    }
    runtime.set_activity(state.activity);
    runtime.set_tool_mode(state.tool_mode.clone());
    // 代际权威在 DB(owner 快照自带 timeline_epoch);截断由 projection 直通
    // 同步簿记。快照/翻页同源 DB,不再经本地簿回填。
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
    // db::view::transcript_page 直产 V3 TranscriptPage;代际权威在 DB,
    // epoch 失配一律 StaleCursor Fail-Closed(不允许「尽量拼一下」)。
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
