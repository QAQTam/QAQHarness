
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use qaqh_protocol::{
    ActivityState, BlockId, ContentRef, ExecSessionId, InteractionId, SessionId, ToolCallId,
    ToolMode, TurnId, TurnTerminal, UsageInfo,
};
use qaqh_protocol::{
    BlockKind, BlockView, CompactionSummary, ErrorCode, ExecSessionSnapshot, InteractionView,
    RpcError, SessionEvent, SessionSnapshot, SessionSummary, ToolCallView, TranscriptPage,
    TurnSummary,
};

use super::bus::{DeltaLedger, EventBus};
use super::error::rpc;
use super::identity::{ConnectionIdentity, DeviceKey};
use super::lock;
use super::now_ms;
use super::state::ServerConfig;

#[derive(Debug, Default)]
pub(crate) struct SessionMetrics {

    pub(crate) turns_started: AtomicU64,

    pub(crate) turns_finished: AtomicU64,

    pub(crate) exec_sessions: AtomicU64,
}

struct Timeline {
    epoch: u64,
    next_ord: u64,
    blocks: VecDeque<BlockView>,
    turns: Vec<TurnSummary>,
    tool_calls: BTreeMap<String, ToolCallView>,
    pending_interactions: BTreeMap<String, InteractionView>,
    exec_sessions: BTreeMap<String, ExecSessionSnapshot>,
    pinned_compaction: Option<CompactionSummary>,
}

pub(crate) struct SessionRuntime {
    pub(crate) id: SessionId,
    pub(crate) bus: EventBus,
    pub(crate) ledger: DeltaLedger,
    pub(crate) metrics: SessionMetrics,
    title: Mutex<Option<String>>,
    activity: Mutex<ActivityState>,

    attached: Mutex<BTreeMap<DeviceKey, BTreeSet<String>>>,

    allowed: Mutex<BTreeSet<DeviceKey>>,
    timeline: Mutex<Timeline>,
    tool_mode: Mutex<ToolMode>,
    created_at_ms: u64,
    updated_at_ms: AtomicU64,
    tool_calls_running: AtomicU32,

    current_turn: Mutex<Option<u64>>,
    max_blocks: usize,
}

impl SessionRuntime {
    pub(crate) fn new(id: SessionId, owner: &DeviceKey, config: &ServerConfig) -> Self {
        let mut allowed = BTreeSet::new();
        allowed.insert(owner.clone());
        Self {
            id,
            bus: EventBus::new(config.ring_capacity, config.subscriber_queue),
            ledger: DeltaLedger::default(),
            metrics: SessionMetrics::default(),
            title: Mutex::new(None),
            activity: Mutex::new(ActivityState::Idle),
            attached: Mutex::new(BTreeMap::new()),
            allowed: Mutex::new(allowed),
            timeline: Mutex::new(Timeline {
                epoch: 1,
                next_ord: 0,
                blocks: VecDeque::new(),
                turns: Vec::new(),
                tool_calls: BTreeMap::new(),
                pending_interactions: BTreeMap::new(),
                exec_sessions: BTreeMap::new(),
                pinned_compaction: None,
            }),
            tool_mode: Mutex::new(ToolMode::Standard),
            created_at_ms: now_ms(),
            updated_at_ms: AtomicU64::new(now_ms()),
            tool_calls_running: AtomicU32::new(0),
            current_turn: Mutex::new(None),
            max_blocks: config.max_timeline_blocks,
        }
    }

    pub(crate) fn emit(&self, event: SessionEvent) -> u64 {
        self.ledger.record(&event);
        self.updated_at_ms.store(now_ms(), Ordering::Relaxed);
        self.bus.publish(event)
    }

    pub(crate) fn running_tool_calls(&self) -> u32 {
        self.tool_calls_running.load(Ordering::Relaxed)
    }

    pub(crate) fn begin_tool_call(&self) {
        self.tool_calls_running.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn end_tool_call(&self) {
        self.tool_calls_running.fetch_sub(1, Ordering::Relaxed);
    }

    pub(crate) fn epoch(&self) -> u64 {
        lock(&self.timeline).epoch
    }

    pub(crate) fn rename(&self, title: impl Into<String>) {
        *lock(&self.title) = Some(title.into());
        self.updated_at_ms.store(now_ms(), Ordering::Relaxed);
    }

    pub(crate) fn activity(&self) -> ActivityState {
        *lock(&self.activity)
    }

    pub(crate) fn set_activity(&self, activity: ActivityState) {
        *lock(&self.activity) = activity;
    }

    pub(crate) fn try_begin_turn(&self) -> Result<(), RpcError> {
        let mut activity = lock(&self.activity);
        if *activity != ActivityState::Idle {
            return Err(rpc(ErrorCode::Conflict, "上一回合尚未收口，拒绝并发投递"));
        }
        *activity = ActivityState::Running;
        Ok(())
    }

    pub(crate) fn tool_mode(&self) -> ToolMode {
        *lock(&self.tool_mode)
    }

    pub(crate) fn set_tool_mode(&self, mode: ToolMode) {
        *lock(&self.tool_mode) = mode;
    }

    pub(crate) fn allow_device(&self, device: &DeviceKey) {
        lock(&self.allowed).insert(device.clone());
    }

    pub(crate) fn can_access(&self, device: &DeviceKey) -> bool {
        lock(&self.allowed).contains(device)
    }

    pub(crate) fn attach(&self, identity: &ConnectionIdentity) {
        lock(&self.attached)
            .entry(identity.device.clone())
            .or_default()
            .insert(identity.client_instance_id.clone());
    }

    pub(crate) fn detach(&self, device: &DeviceKey, instance: &str) {
        let mut attached = lock(&self.attached);
        if let Some(instances) = attached.get_mut(device) {
            instances.remove(instance);
            if instances.is_empty() {
                attached.remove(device);
            }
        }
    }

    pub(crate) fn attached(&self) -> BTreeMap<DeviceKey, BTreeSet<String>> {
        lock(&self.attached).clone()
    }

    pub(crate) fn evict_device(&self, device: &DeviceKey) {
        lock(&self.allowed).remove(device);
        lock(&self.attached).remove(device);
    }

    pub(crate) fn append_block(
        &self,
        kind: BlockKind,
        content: ContentRef,
        tool_call_id: Option<ToolCallId>,
    ) -> BlockView {
        let mut timeline = lock(&self.timeline);
        timeline.next_ord += 1;
        let ord = timeline.next_ord;
        let block_id = skeleton_block_id(ord);
        let block = BlockView {
            block_id,
            turn_id: None,
            ord,
            kind,
            content,
            tool_call_id,
            created_at_ms: now_ms(),
            actor: None,
            purpose: None,
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        };
        timeline.blocks.push_back(block.clone());
        while timeline.blocks.len() > self.max_blocks {
            timeline.blocks.pop_front();
        }
        self.updated_at_ms.store(now_ms(), Ordering::Relaxed);
        block
    }

    pub(crate) fn upsert_tool_call(&self, view: ToolCallView) {
        lock(&self.timeline)
            .tool_calls
            .insert(view.tool_call_id.as_str().to_string(), view);
    }

    pub(crate) fn upsert_exec_session(&self, exec: ExecSessionSnapshot) {
        lock(&self.timeline)
            .exec_sessions
            .insert(exec.exec_session_id.as_str().to_string(), exec);
    }

    pub(crate) fn resolve_interaction(&self, interaction_id: &InteractionId) {
        lock(&self.timeline)
            .pending_interactions
            .remove(interaction_id.as_str());
    }

    pub(crate) fn current_turn(&self) -> Option<u64> {
        *lock(&self.current_turn)
    }

    pub(crate) fn start_turn(&self, terminal: Option<TurnTerminal>) -> TurnSummary {
        let mut timeline = lock(&self.timeline);
        let ordinal = timeline.turns.len() as u64 + 1;
        let summary = TurnSummary {
            turn_id: skeleton_turn_id(ordinal),
            input_id: None,
            ordinal,
            phase: terminal.is_none().then_some(qaqh_protocol::TurnPhase::Running),
            terminal,
            usage: None,
            started_at_ms: now_ms(),
        };
        timeline.turns.push(summary.clone());
        self.metrics.turns_started.fetch_add(1, Ordering::Relaxed);
        *lock(&self.current_turn) = Some(ordinal);
        summary
    }

    pub(crate) fn finish_turn(&self, ordinal: u64, terminal: TurnTerminal) {
        let mut current = lock(&self.current_turn);
        if *current == Some(ordinal) {
            *current = None;
        }
        drop(current);
        let mut timeline = lock(&self.timeline);
        if let Some(turn) = timeline
            .turns
            .iter_mut()
            .find(|turn| turn.ordinal == ordinal)
            && turn.terminal.is_none()
        {
            turn.phase = None;
            turn.terminal = Some(terminal);
            self.metrics.turns_finished.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub(crate) fn compact(&self, summary: CompactionSummary) {
        let mut timeline = lock(&self.timeline);
        timeline.epoch += 1;
        timeline.pinned_compaction = Some(summary);
    }

    pub(crate) fn snapshot(&self, tail_blocks: u32, tail_turns: u32) -> SessionSnapshot {
        let mut timeline = lock(&self.timeline);
        let slices = timeline.blocks.make_contiguous();
        let take = (tail_blocks as usize).min(slices.len());
        let tail_blocks_view: Vec<BlockView> = slices[slices.len() - take..].to_vec();
        let mut tool_calls = Vec::new();
        for block in &tail_blocks_view {
            if let Some(id) = &block.tool_call_id
                && let Some(view) = timeline.tool_calls.get(id.as_str())
                && !tool_calls
                    .iter()
                    .any(|existing: &ToolCallView| &existing.tool_call_id == id)
            {
                tool_calls.push(view.clone());
            }
        }
        let turn_limit = tail_turns.clamp(1, 256) as usize;
        let turns: Vec<TurnSummary> = timeline
            .turns
            .iter()
            .rev()
            .take(turn_limit)
            .rev()
            .cloned()
            .collect();
        let pending_interactions = timeline.pending_interactions.values().cloned().collect();
        let exec_sessions = timeline.exec_sessions.values().cloned().collect();
        SessionSnapshot {
            session_id: self.id.clone(),
            title: lock(&self.title).clone(),
            workspace_id: None,
            cwd: None,
            archived: false,
            settings_revision: 0,
            model_selection: None,
            activity: *lock(&self.activity),
            timeline_epoch: timeline.epoch,
            seq: self.bus.last_seq(),
            turns,
            tail_blocks: tail_blocks_view,
            tool_calls,
            pending_interactions,
            exec_sessions,
            subagents: Vec::new(),
            goal: None,
            pinned_compaction: timeline.pinned_compaction.clone(),
            tool_mode: *lock(&self.tool_mode),
            custom_tools: Vec::new(),
            handoff_from: None,
            created_at_ms: self.created_at_ms,
            surfaces: Vec::new(),
            backend: qaqh_protocol::MemberBackend::NativeSession,
            acp_options: None,
        }
    }

    pub(crate) fn page(
        &self,
        before_ord: u64,
        limit: u32,
        timeline_epoch: u64,
    ) -> Result<TranscriptPage, RpcError> {
        let mut timeline = lock(&self.timeline);
        if timeline_epoch != timeline.epoch {
            return Err(rpc(
                ErrorCode::StaleCursor,
                format!(
                    "时间线代际已从 {timeline_epoch} 变为 {}，必须重取快照",
                    timeline.epoch
                ),
            ));
        }
        let limit = limit.clamp(1, 500) as usize;
        let slice = timeline.blocks.make_contiguous();
        let end = if before_ord == 0 {
            slice.len()
        } else {
            slice.partition_point(|block| block.ord < before_ord)
        };
        let start = end.saturating_sub(limit);
        let blocks: Vec<BlockView> = slice[start..end].to_vec();
        let next_before_ord = if start > 0 {
            Some(slice[start].ord)
        } else {
            None
        };
        let mut tool_calls = Vec::new();
        for block in &blocks {
            if let Some(id) = &block.tool_call_id
                && let Some(view) = timeline.tool_calls.get(id.as_str())
                && !tool_calls
                    .iter()
                    .any(|existing: &ToolCallView| &existing.tool_call_id == id)
            {
                tool_calls.push(view.clone());
            }
        }
        Ok(TranscriptPage {
            blocks,
            tool_calls,
            next_before_ord,
            timeline_epoch: timeline.epoch,
        })
    }

    pub(crate) fn summary(&self) -> SessionSummary {
        SessionSummary {
            session_id: self.id.clone(),
            title: lock(&self.title).clone(),
            workspace_id: None,
            cwd: None,
            archived: false,
            model_selection: None,
            tool_mode: *lock(&self.tool_mode),
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from: None,
            backend: qaqh_protocol::MemberBackend::NativeSession,
            activity: *lock(&self.activity),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms.load(Ordering::Relaxed),
            roster: None,
        }
    }
}

pub(crate) fn skeleton_turn_id(ordinal: u64) -> TurnId {
    TurnId::new(format!("turn-{ordinal:04}")).expect("turn id 形状固定")
}

pub(crate) fn skeleton_block_id(ordinal: u64) -> BlockId {
    BlockId::new(format!("block-{ordinal:04}")).expect("block id 形状固定")
}

pub(crate) fn skeleton_exec_id(ordinal: u64) -> ExecSessionId {
    ExecSessionId::new(format!("execs_{ordinal:04}")).expect("exec id 形状固定")
}

pub(crate) fn empty_usage() -> UsageInfo {
    UsageInfo::default()
}
