//! RingingV3 权威载荷的测试构造器（快照 / 帧 / 块 / 工具视图）。
//!
//! 与已退役的 `v2_fixtures` 的区别：这里**没有**手抄信封。全部走
//! `crate::protocol` 的强类型构造函数——形状随协议改动在编译期暴露，
//! 不存在「fixture 漂移而测试还绿」这条路。

use crate::protocol::{
    ActivityState, BlockId, BlockKind, BlockView, ContentRef, DeliveryClass, FrameMeta,
    SessionEvent, SessionEventFrame, SessionId, SessionSnapshot, ToolCallId, ToolCallStatus,
    ToolCallView, ToolMode, TurnId, TurnSummary, TurnTerminal, UsageInfo,
};

/// 会话 id（固定串便于断言）。
pub fn session_id() -> SessionId {
    SessionId::new("ses-test").expect("session id")
}

/// 回合 id。
pub fn turn_id(raw: &str) -> TurnId {
    TurnId::new(raw).expect("turn id")
}

/// 块 id。
pub fn block_id(raw: &str) -> BlockId {
    BlockId::new(raw).expect("block id")
}

/// 工具调用 id。
pub fn tool_call_id(raw: &str) -> ToolCallId {
    ToolCallId::new(raw).expect("tool call id")
}

/// 空快照骨架（各字段显式给出，新增字段时编译报错而不是静默 None）。
pub fn snapshot() -> SessionSnapshot {
    SessionSnapshot {
        session_id: session_id(),
        title: Some("测试会话".into()),
        workspace_id: None,
        cwd: Some("/tmp".into()),
        archived: false,
        settings_revision: 1,
        model_selection: None,
        activity: ActivityState::Idle,
        timeline_epoch: 1,
        seq: 0,
        turns: Vec::new(),
        tail_blocks: Vec::new(),
        tool_calls: Vec::new(),
        pending_interactions: Vec::new(),
        exec_sessions: Vec::new(),
        subagents: Vec::new(),
        goal: None,
        pinned_compaction: None,
        tool_mode: ToolMode::Standard,
        custom_tools: Vec::new(),
        handoff_from: None,
        created_at_ms: 1_757_800_000_000,
    }
}

/// 内联文本块。
pub fn text_block(block: &str, turn: &str, ord: u64, kind: BlockKind, text: &str) -> BlockView {
    BlockView {
        block_id: block_id(block),
        turn_id: Some(turn_id(turn)),
        ord,
        kind,
        content: ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: 1_757_800_000_000 + ord,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    }
}

/// 用户输入块。
pub fn user_block(block: &str, turn: &str, ord: u64, text: &str) -> BlockView {
    text_block(block, turn, ord, BlockKind::User, text)
}

/// 答案块。
pub fn answer_block(block: &str, turn: &str, ord: u64, text: &str) -> BlockView {
    text_block(block, turn, ord, BlockKind::Answer, text)
}

/// 工具调用块（关联 `tool_call_id`）。
pub fn tool_block(block: &str, turn: &str, ord: u64, call: &str) -> BlockView {
    let mut view = text_block(block, turn, ord, BlockKind::ToolCall, "");
    view.tool_call_id = Some(tool_call_id(call));
    view
}

/// 运行中的工具调用视图。
pub fn tool_view(call: &str, turn: &str, name: &str, status: ToolCallStatus) -> ToolCallView {
    ToolCallView {
        tool_call_id: tool_call_id(call),
        turn_id: Some(turn_id(turn)),
        tool_name: name.to_string(),
        brief: None,
        status,
        started_at_ms: 1_757_800_000_000,
        finished_at_ms: None,
        args: None,
        output: None,
        output_truncated: false,
        diff: None,
        code_delta: None,
        metrics: None,
        exec_session_id: None,
        interaction_id: None,
        effects: Vec::new(),
        view: None,
        failure: None,
    }
}

/// 回合摘要。
pub fn turn_summary(turn: &str, ordinal: u64, terminal: Option<TurnTerminal>) -> TurnSummary {
    TurnSummary {
        turn_id: turn_id(turn),
        input_id: None,
        ordinal,
        phase: None,
        terminal,
        usage: None,
        started_at_ms: 1_757_800_000_000,
    }
}

/// 一帧事件（`seq` 单调、`Reliable` 投递）。
pub fn frame(seq: u64, event: SessionEvent) -> SessionEventFrame {
    SessionEventFrame {
        meta: FrameMeta {
            seq,
            server_ts_ms: 1_757_800_000_000 + seq,
            delivery: event.delivery(),
        },
        event,
    }
}

/// `DeliveryClass` 只是为了让测试能显式比对分级（避免误用 Reliable）。
pub fn delivery_of(event: &SessionEvent) -> DeliveryClass {
    event.delivery()
}

/// 一次 `TurnStarted`。
pub fn turn_started(turn: &str, at_ms: u64) -> SessionEvent {
    SessionEvent::TurnStarted {
        session_id: session_id(),
        turn_id: turn_id(turn),
        input_id: None,
        started_at_ms: at_ms,
    }
}

/// 一次答案增量。
pub fn answer_delta(block: &str, text: &str) -> SessionEvent {
    SessionEvent::AnswerDelta {
        session_id: session_id(),
        block_id: block_id(block),
        text: text.to_string(),
    }
}

/// 一次推理增量。
pub fn reasoning_delta(block: &str, text: &str) -> SessionEvent {
    SessionEvent::ReasoningDelta {
        session_id: session_id(),
        block_id: block_id(block),
        text: text.to_string(),
    }
}

/// 一次块定稿。
pub fn block_final(block: &str, text: &str) -> SessionEvent {
    SessionEvent::BlockFinal {
        session_id: session_id(),
        block_id: block_id(block),
        content: ContentRef::Inline {
            text: text.to_string(),
        },
    }
}

/// 一次回合终态。
pub fn turn_finished(turn: &str, terminal: TurnTerminal) -> SessionEvent {
    SessionEvent::TurnFinished {
        session_id: session_id(),
        turn_id: turn_id(turn),
        terminal,
        usage: UsageInfo::default(),
    }
}