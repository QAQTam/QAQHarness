use qaqh_protocol::{
    ActivityState, BlockKind, BlockView, ContentRef, InteractionView, SessionEvent,
    SessionEventFrame, SessionSnapshot, SubagentSummary, ToolCallStatus, ToolCallView,
};

use crate::content::inline_text;
use crate::state::{
    AppState, Entry, EntryKey, EntryKind, MAX_OUTPUT_TAIL, MAX_TEXT_BYTES, push_bounded,
    truncate_bounded,
};

pub fn is_terminal(status: ToolCallStatus) -> bool {
    matches!(
        status,
        ToolCallStatus::Succeeded
            | ToolCallStatus::Failed
            | ToolCallStatus::Cancelled
            | ToolCallStatus::Indeterminate
    )
}

fn block_entry_kind(kind: BlockKind) -> EntryKind {
    match kind {
        BlockKind::User => EntryKind::User,
        BlockKind::Answer => EntryKind::Answer,
        BlockKind::Reasoning => EntryKind::Reasoning,
        BlockKind::ToolCall => EntryKind::Tool,
        BlockKind::ToolResult => EntryKind::Result,
        BlockKind::System => EntryKind::System,
    }
}

fn block_key(block: &BlockView) -> EntryKey {
    if let Some(call) = &block.tool_call_id {
        return EntryKey::Tool(call.clone());
    }
    EntryKey::Block(block.block_id.clone())
}

fn apply_block(state: &mut AppState, block: &BlockView) {
    let kind = block_entry_kind(block.kind);
    let key = block_key(block);
    let text = inline_text(&block.content);
    let entry = state.timeline.ensure(key, kind);
    if entry.title.is_empty() || (entry.title == "tool" && block.tool_call_id.is_none()) {
        entry.title = block_title(block);
    }
    if !(entry.kind == EntryKind::Tool && text.is_empty()) {
        entry.text = truncate_bounded(&text, MAX_TEXT_BYTES);
    }
    if block.subagent_terminal.is_some() {
        entry.kind = EntryKind::Notice;
    }
    if let Some(model) = &block.model
        && state.model.is_none()
    {
        state.model = Some(model.clone());
    }
}

fn block_title(block: &BlockView) -> String {
    match block.kind {
        BlockKind::User => "you".to_string(),
        BlockKind::Answer => block
            .model
            .clone()
            .unwrap_or_else(|| "assistant".to_string()),
        BlockKind::Reasoning => "thinking".to_string(),
        BlockKind::ToolCall | BlockKind::ToolResult => "tool".to_string(),
        BlockKind::System => "system".to_string(),
    }
}

pub fn apply_snapshot(state: &mut AppState, snapshot: &SessionSnapshot) {
    state.session_id = Some(snapshot.session_id.clone());
    state.title = snapshot.title.clone();
    state.cwd = snapshot.cwd.clone();
    state.activity = snapshot.activity;
    state.model = snapshot
        .model_selection
        .as_ref()
        .map(|selection| format!("{}/{}", selection.provider_id, selection.model_id));
    state.pending = snapshot.pending_interactions.clone();
    state.exec.clear();
    for exec in &snapshot.exec_sessions {
        state.record_exec(exec);
    }
    state.timeline = crate::state::Timeline::default();
    for block in &snapshot.tail_blocks {
        apply_block(state, block);
    }
    for call in &snapshot.tool_calls {
        apply_tool_call(state, call);
    }
    for subagent in &snapshot.subagents {
        apply_subagent(state, subagent);
    }
    state.scroll_from_bottom = 0;
    state.status = format!("{} blocks", state.timeline.len());
}

fn apply_tool_call(state: &mut AppState, call: &ToolCallView) {
    let key = EntryKey::Tool(call.tool_call_id.clone());
    let entry = state
        .timeline
        .push(Entry::new_entry(key, EntryKind::Tool));
    entry.title = call
        .brief
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| call.tool_name.clone(), str::to_string);
    entry.status = Some(call.status);
    entry.finished = is_terminal(call.status);
    entry.failed = matches!(
        call.status,
        ToolCallStatus::Failed | ToolCallStatus::Indeterminate
    );
    if let Some(args) = &call.args {
        let text = inline_text(args);
        entry.text = truncate_bounded(&text, MAX_TEXT_BYTES);
    }
    if entry.finished {
        entry.output_tail.clear();
    } else if let Some(output) = &call.output {
        let text = inline_text(output);
        entry.output_tail = truncate_bounded(&text, MAX_OUTPUT_TAIL);
    }
}

fn apply_subagent(state: &mut AppState, subagent: &SubagentSummary) {
    let key = state.timeline.next_notice_key();
    let entry = state.timeline.push(Entry::new_entry(key, EntryKind::Notice));
    entry.title = "subagent".to_string();
    entry.text = format!(
        "{} {:?}",
        subagent
            .nickname
            .clone()
            .unwrap_or_else(|| subagent.session_id.to_string()),
        subagent.status
    );
}

fn apply_interaction(state: &mut AppState, interaction: &InteractionView) {
    if state
        .pending
        .iter()
        .any(|existing| existing.interaction_id == interaction.interaction_id)
    {
        return;
    }
    state.pending.push(interaction.clone());
    let key = EntryKey::Interaction(interaction.interaction_id.clone());
    let entry = state.timeline.push(Entry::new_entry(key, EntryKind::System));
    entry.title = interaction.title.clone();
    entry.text = truncate_bounded(&interaction.body, MAX_TEXT_BYTES);
}

pub fn apply_event(state: &mut AppState, frame: &SessionEventFrame) {
    state.frame += 1;
    match &frame.event {
        SessionEvent::ActivityChanged { activity, .. } => {
            state.activity = *activity;
            state.busy = !matches!(activity, ActivityState::Idle);
        }
        SessionEvent::TurnStarted { .. } => {
            state.busy = true;
            state.phase = None;
            state.error = None;
        }
        SessionEvent::TurnPhaseChanged { phase, .. } => {
            state.phase = Some(*phase);
        }
        SessionEvent::TurnFinished {
            terminal, usage, ..
        } => {
            state.busy = false;
            state.phase = None;
            state.usage = Some(*usage);
            state.status = format!("turn {terminal:?}");
            state.clear_terminal_exec();
            state.timeline.clear_terminal_output_tails();
        }
        SessionEvent::ContextUsageObserved { usage, .. } => {
            state.usage = Some(*usage);
        }
        SessionEvent::ProviderRetrying {
            attempt,
            max_attempts,
            ..
        } => {
            state.status = format!("provider retry {attempt}/{max_attempts}");
        }
        SessionEvent::AnswerDelta { block_id, text, .. } => {
            let key = EntryKey::Block(block_id.clone());
            let entry = state.timeline.ensure(key, EntryKind::Answer);
            push_bounded(&mut entry.text, text, MAX_TEXT_BYTES);
            entry.finished = false;
        }
        SessionEvent::ReasoningDelta { block_id, text, .. } => {
            let key = EntryKey::Block(block_id.clone());
            let entry = state.timeline.ensure(key, EntryKind::Reasoning);
            push_bounded(&mut entry.text, text, MAX_TEXT_BYTES);
        }
        SessionEvent::BlockFinal {
            block_id, content, ..
        } => {
            let key = EntryKey::Block(block_id.clone());
            let text = inline_text(content);
            let entry = state.timeline.ensure(key, EntryKind::Answer);
            entry.text = truncate_bounded(&text, MAX_TEXT_BYTES);
            entry.finished = true;
        }
        SessionEvent::TimelineAppended { block, .. } => {
            apply_block(state, block);
        }
        SessionEvent::TimelineTruncated {
            removed_turn_ids, ..
        } => {
            let _ = removed_turn_ids;
            state.timeline = crate::state::Timeline::default();
            state.notice("timeline truncated — reloading snapshot");
        }
        SessionEvent::ToolCallUpdated { call, .. } => {
            apply_tool_call(state, call);
        }
        SessionEvent::ToolArgumentsDelta {
            tool_call_id,
            tool_name,
            delta,
            ..
        } => {
            let key = EntryKey::Tool(tool_call_id.clone());
            let entry = state.timeline.ensure(key, EntryKind::Tool);
            if entry.title.is_empty() {
                entry.title = tool_name.clone();
            }
            push_bounded(&mut entry.text, delta, MAX_TEXT_BYTES);
        }
        SessionEvent::ToolOutputDelta {
            tool_call_id, text, ..
        } => {
            let key = EntryKey::Tool(tool_call_id.clone());
            let entry = state.timeline.ensure(key, EntryKind::Tool);
            push_bounded(&mut entry.output_tail, text, MAX_OUTPUT_TAIL);
        }
        SessionEvent::InteractionRequested { interaction, .. } => {
            apply_interaction(state, interaction);
        }
        SessionEvent::InteractionResolved {
            interaction_id, ..
        } => {
            state
                .pending
                .retain(|pending| &pending.interaction_id != interaction_id);
            let key = EntryKey::Interaction(interaction_id.clone());
            if let Some(entry) = state.timeline.entry_mut(&key) {
                entry.finished = true;
            }
        }
        SessionEvent::ExecSessionUpdated { exec, .. } => {
            state.record_exec(exec);
        }
        SessionEvent::ExecOutputDelta {
            exec_session_id,
            text,
            spilled,
            ..
        } => {
            let pane = state.exec.entry(exec_session_id.clone()).or_default();
            push_bounded(&mut pane.preview, text, crate::state::MAX_EXEC_PREVIEW);
            if *spilled {
                pane.status = "spilled".to_string();
            }
        }
        SessionEvent::PinnedCompactionChanged { summary, .. } => {
            if let Some(summary) = summary {
                let text = format!("compacted {} blocks", summary.blocks_compacted);
                state.notice(text);
            }
        }
        SessionEvent::CatalogChanged { .. } => {}
        SessionEvent::SessionMetaChanged { title, .. } => {
            state.title = title.clone();
        }
        SessionEvent::SubagentUpdated { subagent, .. } => {
            apply_subagent(state, subagent);
        }
        SessionEvent::GoalUpdated { goal, .. } => {
            state.status = match goal {
                Some(goal) => format!("goal {goal:?}"),
                None => String::new(),
            };
        }
        SessionEvent::HandoffSealed { summary, .. } => {
            let key = state.timeline.next_notice_key();
            let entry = state.timeline.push(Entry::new_entry(key, EntryKind::Handoff));
            entry.title = "handoff".to_string();
            entry.text = truncate_bounded(&inline_text(summary), MAX_TEXT_BYTES);
        }
        SessionEvent::PromptBlocked { reason, .. } => {
            state.fail(format!("prompt blocked: {reason}"));
        }
        SessionEvent::SessionRemoved { .. } => {
            state.fail("session was removed");
        }
        SessionEvent::ResyncRequired { reason, .. } => {
            state.fail(format!("resync required: {reason:?}"));
        }
    }
}

pub fn content_preview(content: &ContentRef) -> String {
    inline_text(content)
}