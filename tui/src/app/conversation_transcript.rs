//! 权威 `SessionSnapshot` / `SessionEvent` → TUI transcript 视图的适配层。
//!
//! 本模块只做**投影**：不缓存协议形状、不重排、不补帧。RingingV3 已经是
//! 「开箱即渲染」的：`SessionSnapshot` 一次带齐块、工具调用、未决交互、执行
//! 会话与驱动权；事件流是唯一真相源。所以这里没有 `TimelineEntry` 这类中转
//! 线缆（历史 V2 版本有，随 backend-v3 退役），只剩两条入口：
//!
//! 1. [`apply_snapshot`]：快照整体替换（首屏 / rebaseline / 背景 tab 回归）；
//! 2. [`apply_event`]：单帧增量（`timeline_model::apply_event` 的薄包装 +
//!    交互/活动/目标等 app 级旁路）。
//!
//! 外置正文（`ContentRef::Blob`）不在帧里：调用方先经
//! [`content_ids_from_snapshot`] / [`content_ids_from_event`] 拿到待取回的哈希，
//! 取回后写进 `SessionState::transcript_content` 再重放一次快照/事件即可。

use std::collections::HashSet;

use crate::app::session::SessionState;
use crate::app::timeline_model::ApplyOutcome;
use crate::protocol::{ContentRef, SessionEvent, SessionSnapshot, ToolArtifactView, ToolCallView};

/// 快照整体替换（幂等：同一快照重放只会重建同构模型）。
pub fn apply_snapshot(session: &mut SessionState, snapshot: &SessionSnapshot) {
    let cache = session.transcript_content.clone();
    session.timeline.replace_from_snapshot(snapshot, &cache);
    session.title = snapshot.title.clone();
    session.tool_mode =
        crate::app::session::tool_mode_label(snapshot.tool_mode).to_string();
    session.activity = Some(snapshot.activity);
    session.goal = snapshot.goal.clone();
    session.ready = true;
    session.surfaces = snapshot.surfaces.clone();
    session.rendering_epoch = session.rendering_epoch.saturating_add(1);
}

/// 单帧增量投影。
pub fn apply_event(session: &mut SessionState, event: &SessionEvent) -> ApplyOutcome {
    let cache = session.transcript_content.clone();
    session.timeline.apply_event(event, &cache)
}

/// 快照里所有需要按哈希取回的外置正文。
pub fn content_ids_from_snapshot(snapshot: &SessionSnapshot) -> HashSet<String> {
    let mut ids = HashSet::new();
    for block in &snapshot.tail_blocks {
        collect_content_id(&block.content, &mut ids);
        for attachment in &block.attachments {
            collect_content_id(attachment, &mut ids);
        }
    }
    for call in &snapshot.tool_calls {
        collect_tool_content(call, &mut ids);
    }
    for exec in &snapshot.exec_sessions {
        if let Some(output) = &exec.output {
            collect_content_id(output, &mut ids);
        }
    }
    for turn in &snapshot.turns {
        let _ = turn;
    }
    ids
}

/// 单帧里所有需要按哈希取回的外置正文。
pub fn content_ids_from_event(event: &SessionEvent) -> HashSet<String> {
    let mut ids = HashSet::new();
    match event {
        SessionEvent::TimelineAppended { block, .. } => {
            collect_content_id(&block.content, &mut ids);
            for attachment in &block.attachments {
                collect_content_id(attachment, &mut ids);
            }
        }
        SessionEvent::BlockFinal { content, .. } => collect_content_id(content, &mut ids),
        SessionEvent::ToolCallUpdated { call, .. } => collect_tool_content(call, &mut ids),
        SessionEvent::ExecSessionUpdated { exec, .. } => {
            if let Some(output) = &exec.output {
                collect_content_id(output, &mut ids);
            }
        }
        _ => {}
    }
    ids
}

/// 把取回的正文落到会话缓存（调用方随后重放快照或事件完成归位）。
pub fn apply_hydrated_content(session: &mut SessionState, content_id: &str, text: &str) {
    session
        .transcript_content
        .insert(content_id.to_owned(), text.to_owned());
    session.rendering_epoch = session.rendering_epoch.saturating_add(1);
}

fn collect_tool_content(call: &ToolCallView, ids: &mut HashSet<String>) {
    for reference in [&call.args, &call.output, &call.diff] {
        if let Some(reference) = reference {
            collect_content_id(reference, ids);
        }
    }
    if let Some(view) = &call.view {
        collect_artifact_content(view, ids);
    }
}

fn collect_artifact_content(view: &ToolArtifactView, ids: &mut HashSet<String>) {
    match view {
        ToolArtifactView::FileRead { content, .. }
        | ToolArtifactView::WebDocument { content, .. }
        | ToolArtifactView::External { payload: content, .. }
        | ToolArtifactView::ImageArtifact { image: content, .. } => {
            collect_content_id(content, ids)
        }
        ToolArtifactView::FileMutation { diff, .. } => collect_content_id(diff, ids),
        ToolArtifactView::ExecOutput { output, .. } => collect_content_id(output, ids),
        ToolArtifactView::SearchHits { .. }
        | ToolArtifactView::SubagentOp { .. }
        | ToolArtifactView::TaskBoardOp { .. }
        | ToolArtifactView::WorktreeOp { .. }
        | ToolArtifactView::GoalState { .. }
        | ToolArtifactView::TodoSnapshot { .. }
        | ToolArtifactView::AskCard { .. }
        | ToolArtifactView::SkillListing { .. }
        | ToolArtifactView::SurfaceAck { .. }
        | ToolArtifactView::McpCatalog { .. }
        | ToolArtifactView::ControlAck { .. }
        | ToolArtifactView::ExploreMap { .. } => {}
    }
}

fn collect_content_id(reference: &ContentRef, ids: &mut HashSet<String>) {
    if let ContentRef::Blob { hash, .. } = reference {
        ids.insert(hash.to_hex());
    }
}
/// 翻页结果里所有需要按哈希取回的外置正文。
pub fn content_ids_from_page(page: &crate::protocol::TranscriptPage) -> HashSet<String> {
    let mut ids = HashSet::new();
    for block in &page.blocks {
        collect_content_id(&block.content, &mut ids);
        for attachment in &block.attachments {
            collect_content_id(attachment, &mut ids);
        }
    }
    for call in &page.tool_calls {
        collect_tool_content(call, &mut ids);
    }
    ids
}
