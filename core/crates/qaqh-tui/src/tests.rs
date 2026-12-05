use std::sync::Arc;

use qaqh_protocol::{
    ActivityState, BlockId, BlockKind, BlockView, ContentRef, DeliveryClass, FrameMeta, SessionEvent,
    SessionEventFrame, SessionId, ToolCallId, ToolCallStatus, ToolCallView, TurnId, TurnPhase,
    TurnTerminal, UsageInfo,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::port::LinkMode;
use crate::state::{AppState, MAX_ENTRIES};
use crate::theme::{ColorSupport, Theme};

fn session() -> SessionId {
    SessionId::new("SES-TUITEST").expect("session id")
}

fn frame(seq: u64, event: SessionEvent) -> SessionEventFrame {
    SessionEventFrame {
        meta: FrameMeta {
            seq,
            server_ts_ms: seq,
            delivery: DeliveryClass::Reliable,
        },
        event,
    }
}

fn block(ord: u64, kind: BlockKind, text: &str) -> BlockView {
    BlockView {
        block_id: BlockId::new(format!("BLK-{ord}")).expect("block id"),
        turn_id: Some(TurnId::new("TRN-1").expect("turn id")),
        ord,
        kind,
        content: ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: ord,
        actor: None,
        purpose: None,
        model: Some("mock/model".to_string()),
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    }
}

fn tool_call(status: ToolCallStatus, output: &str) -> ToolCallView {
    ToolCallView {
        tool_call_id: ToolCallId::new("TOOL-1").expect("tool id"),
        turn_id: Some(TurnId::new("TRN-1").expect("turn id")),
        tool_name: "exec_command".to_string(),
        brief: None,
        status,
        started_at_ms: 1,
        finished_at_ms: if matches!(
            status,
            ToolCallStatus::Succeeded | ToolCallStatus::Failed | ToolCallStatus::Cancelled
        ) {
            Some(2)
        } else {
            None
        },
        args: Some(ContentRef::Inline {
            text: "{\"cmd\":\"ls\"}".to_string(),
        }),
        output: Some(ContentRef::Inline {
            text: output.to_string(),
        }),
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

#[test]
fn sliding_window_caps_at_500_entries_and_clears_terminal_output_tails() {
    let mut state = AppState::new(LinkMode::InProcess);
    for index in 0..5000u64 {
        let event = SessionEvent::TimelineAppended {
            session_id: session(),
            block: Box::new(block(index, BlockKind::Answer, "中文流式输出")),
        };
        crate::reducer::apply_event(&mut state, &frame(index + 1, event));
    }
    assert_eq!(state.timeline.len(), MAX_ENTRIES);
    assert_eq!(state.timeline.appended_total, 5000);
    assert_eq!(state.timeline.evicted_total, 5000 - MAX_ENTRIES as u64);

    for index in 0..100u64 {
        let event = SessionEvent::ToolCallUpdated {
            session_id: session(),
            call: Box::new(tool_call(ToolCallStatus::Succeeded, "tail bytes")),
        };
        crate::reducer::apply_event(&mut state, &frame(6000 + index, event));
    }
    assert!(state.timeline.len() <= MAX_ENTRIES);
    assert!(
        state.output_tails_empty(),
        "terminal tool updates must clear output tails"
    );
}

#[test]
fn streaming_deltas_append_incrementally_without_rescanning_history() {
    let mut state = AppState::new(LinkMode::InProcess);
    let block_id = BlockId::new("BLK-9").expect("block id");
    for (index, chunk) in ["你", "好", "，", "世界"].iter().enumerate() {
        let event = SessionEvent::AnswerDelta {
            session_id: session(),
            block_id: block_id.clone(),
            text: (*chunk).to_string(),
        };
        crate::reducer::apply_event(&mut state, &frame(index as u64 + 1, event));
    }
    assert_eq!(state.timeline.len(), 1);
    let key = crate::state::EntryKey::Block(block_id);
    let entry = state.timeline.get(&key).expect("streamed entry");
    assert_eq!(entry.text, "你好，世界");
}

#[test]
fn turn_lifecycle_updates_busy_and_usage() {
    let mut state = AppState::new(LinkMode::InProcess);
    crate::reducer::apply_event(
        &mut state,
        &frame(
            1,
            SessionEvent::TurnStarted {
                session_id: session(),
                turn_id: TurnId::new("TRN-1").expect("turn id"),
                input_id: None,
                started_at_ms: 1,
            },
        ),
    );
    assert!(state.busy);
    crate::reducer::apply_event(
        &mut state,
        &frame(
            2,
            SessionEvent::TurnPhaseChanged {
                session_id: session(),
                turn_id: TurnId::new("TRN-1").expect("turn id"),
                phase: TurnPhase::WaitingUser,
            },
        ),
    );
    assert_eq!(state.phase, Some(TurnPhase::WaitingUser));
    crate::reducer::apply_event(
        &mut state,
        &frame(
            3,
            SessionEvent::TurnFinished {
                session_id: session(),
                turn_id: TurnId::new("TRN-1").expect("turn id"),
                terminal: TurnTerminal::Completed,
                usage: UsageInfo {
                    input_tokens: 11,
                    output_tokens: 7,
                    cached_input_tokens: None,
                    reasoning_tokens: None,
                },
            },
        ),
    );
    assert!(!state.busy);
    assert_eq!(state.usage.expect("usage recorded").output_tokens, 7);
    assert_eq!(state.activity, ActivityState::Idle);
}

#[test]
fn chinese_wide_glyphs_render_within_terminal_width() {
    let mut state = AppState::new(LinkMode::InProcess);
    let text = "中文宽字符渲染必须严格落在可视宽度内，不得溢出边缘，且不得把宽字符劈成两半";
    crate::reducer::apply_event(
        &mut state,
        &frame(
            1,
            SessionEvent::TimelineAppended {
                session_id: session(),
                block: Box::new(block(1, BlockKind::Answer, text)),
            },
        ),
    );
    let theme = Theme::dark(ColorSupport::TrueColor);
    let lines = crate::widgets::timeline::timeline_lines(&state, 60, 20, &theme);
    assert!(!lines.is_empty(), "timeline must render the appended block");
    for line in &lines {
        assert!(
            line.width() <= 60,
            "rendered line exceeds width 60: {:?} ({} cols)",
            line.to_string(),
            line.width()
        );
    }
    let joined: String = lines.iter().map(|line| line.to_string()).collect();
    assert!(joined.contains('中'), "wide glyphs must survive wrapping");
    assert!(joined.contains("◆"), "answer header must be present");

    let backend = TestBackend::new(60, 20);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| crate::widgets::draw(frame, &state, &theme))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let mut screen = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            screen.push_str(buffer[(x, y)].symbol());
        }
    }
    assert!(screen.contains('中'), "wide glyphs must reach the terminal buffer");
}

#[test]
fn tool_failure_card_is_marked_failed_and_result_tail_is_bounded() {
    let mut state = AppState::new(LinkMode::InProcess);
    crate::reducer::apply_event(
        &mut state,
        &frame(
            1,
            SessionEvent::ToolCallUpdated {
                session_id: session(),
                call: Box::new(tool_call(ToolCallStatus::Running, "")),
            },
        ),
    );
    let long = "x".repeat(crate::state::MAX_OUTPUT_TAIL * 3);
    crate::reducer::apply_event(
        &mut state,
        &frame(
            2,
            SessionEvent::ToolOutputDelta {
                session_id: session(),
                tool_call_id: ToolCallId::new("TOOL-1").expect("tool id"),
                text: long,
            },
        ),
    );
    let key = crate::state::EntryKey::Tool(ToolCallId::new("TOOL-1").expect("tool id"));
    let entry = state.timeline.get(&key).expect("tool entry");
    assert!(entry.output_tail.len() <= crate::state::MAX_OUTPUT_TAIL);

    crate::reducer::apply_event(
        &mut state,
        &frame(
            3,
            SessionEvent::ToolCallUpdated {
                session_id: session(),
                call: Box::new(tool_call(ToolCallStatus::Failed, "boom")),
            },
        ),
    );
    let entry = state.timeline.get(&key).expect("tool entry");
    assert!(entry.failed);
    assert!(entry.finished);
    assert!(entry.output_tail.is_empty());
}

#[test]
fn paste_guard_strips_control_bytes_and_normalizes_newlines() {
    let (clean, truncated) = crate::paste_guard::sanitize("a\u{0}b\r\nc\rd");
    assert_eq!(clean, "ab\nc\nd");
    assert!(!truncated);
    let oversized = "z".repeat(crate::paste_guard::MAX_PASTE_BYTES + 10);
    let (clipped, truncated) = crate::paste_guard::sanitize(&oversized);
    assert!(truncated);
    assert!(clipped.len() <= crate::paste_guard::MAX_PASTE_BYTES);
}

#[test]
fn composer_edits_track_multibyte_cursor() {
    let mut composer = crate::state::Composer::default();
    composer.insert_str("你好");
    assert_eq!(composer.cursor, 2);
    composer.backspace();
    assert_eq!(composer.buffer, "你");
    composer.insert('!');
    assert_eq!(composer.buffer, "你!");
    composer.move_home();
    composer.insert('>');
    assert_eq!(composer.buffer, ">你!");
}

#[test]
fn snapshot_rehydration_matches_streamed_entries() {
    let mut state = AppState::new(LinkMode::Attached);
    let mut snapshot = qaqh_protocol::SessionSnapshot {
        session_id: session(),
        title: Some("hello".to_string()),
        workspace_id: None,
        cwd: Some("/tmp".to_string()),
        archived: false,
        settings_revision: 1,
        model_selection: None,
        activity: ActivityState::Idle,
        timeline_epoch: 1,
        seq: 42,
        turns: Vec::new(),
        tail_blocks: vec![
            block(1, BlockKind::User, "问题"),
            block(2, BlockKind::Answer, "回答"),
        ],
        tool_calls: Vec::new(),
        pending_interactions: Vec::new(),
        exec_sessions: Vec::new(),
        subagents: Vec::new(),
        goal: None,
        pinned_compaction: None,
        tool_mode: qaqh_protocol::ToolMode::Standard,
        custom_tools: Vec::new(),
        handoff_from: None,
        created_at_ms: 0,
    };
    snapshot.title = Some("hello".to_string());
    crate::reducer::apply_snapshot(&mut state, &snapshot);
    assert_eq!(state.title.as_deref(), Some("hello"));
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(state.mode, LinkMode::Attached);
}

#[test]
fn link_mode_labels_are_stable_for_status_bar() {
    assert_eq!(LinkMode::InProcess.label(), "in-process");
    assert_eq!(LinkMode::Attached.label(), "attached");
    let _: Arc<str> = Arc::from("noop");
}

#[test]
fn tool_output_delta_and_timeline_append_preserve_tool_name() {
    let mut state = AppState::new(LinkMode::InProcess);
    let call_id = ToolCallId::new("TOOL-PRESERVE").expect("tool id");
    crate::reducer::apply_event(
        &mut state,
        &frame(
            1,
            SessionEvent::ToolCallUpdated {
                session_id: session(),
                call: Box::new(ToolCallView {
                    tool_call_id: call_id.clone(),
                    ..tool_call(ToolCallStatus::Running, "")
                }),
            },
        ),
    );
    crate::reducer::apply_event(
        &mut state,
        &frame(
            2,
            SessionEvent::ToolOutputDelta {
                session_id: session(),
                tool_call_id: call_id.clone(),
                text: "line 1\n".to_string(),
            },
        ),
    );
    let mut appended = block(10, BlockKind::ToolResult, "done");
    appended.tool_call_id = Some(call_id.clone());
    crate::reducer::apply_event(
        &mut state,
        &frame(
            3,
            SessionEvent::TimelineAppended {
                session_id: session(),
                block: Box::new(appended),
            },
        ),
    );
    let key = crate::state::EntryKey::Tool(call_id);
    let entry = state.timeline.get(&key).expect("tool entry");
    assert_eq!(entry.title, "exec_command");
    assert_eq!(entry.output_tail, "line 1\n");
}

#[test]
fn keymap_distinguishes_ask_typing_from_permission_approval() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use qaqh_protocol::InteractionKind;
    use crate::keymap::{Action, resolve};

    for ch in ['y', 'a', 'n'] {
        let key = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
        assert_eq!(resolve(key, Some(InteractionKind::Ask)), Action::Insert(ch));
    }
    assert_eq!(
        resolve(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), Some(InteractionKind::Ask)),
        Action::AcceptAsk
    );
    assert_eq!(
        resolve(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE), Some(InteractionKind::Permission)),
        Action::ApproveOnce
    );
    assert_eq!(
        resolve(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), Some(InteractionKind::Permission)),
        Action::ApproveSession
    );
    assert_eq!(
        resolve(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE), Some(InteractionKind::Permission)),
        Action::Reject
    );
    assert_eq!(
        resolve(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT), None),
        Action::Newline
    );
}

#[test]
fn composer_multiline_and_cjk_cursor_stay_below_top_border() {
    let mut composer = crate::state::Composer::default();
    composer.insert_str("你好");
    composer.insert('\n');
    composer.insert_str("世界");
    let theme = Theme::dark(ColorSupport::TrueColor);
    let lines = crate::widgets::composer::composer_lines(&composer, 24, 3, &theme);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].to_string(), "› 你好");
    assert_eq!(lines[1].to_string(), "  世界");

    let area = ratatui::layout::Rect::new(0, 10, 24, 3);
    let (x, y) = crate::widgets::composer::cursor_position(&composer, area);
    assert_eq!(y, 12);
    assert_eq!(x, 6);
}

#[test]
fn reasoning_block_final_preserves_reasoning_kind() {
    let mut state = AppState::new(LinkMode::InProcess);
    let block_id = BlockId::new("BLK-THINK").expect("block id");
    crate::reducer::apply_event(
        &mut state,
        &frame(
            1,
            SessionEvent::ReasoningDelta {
                session_id: session(),
                block_id: block_id.clone(),
                text: "step 1".to_string(),
            },
        ),
    );
    crate::reducer::apply_event(
        &mut state,
        &frame(
            2,
            SessionEvent::BlockFinal {
                session_id: session(),
                block_id: block_id.clone(),
                content: ContentRef::Inline {
                    text: "step 1\nstep 2".to_string(),
                },
            },
        ),
    );
    let entry = state
        .timeline
        .get(&crate::state::EntryKey::Block(block_id))
        .expect("reasoning entry");
    assert_eq!(entry.kind, crate::state::EntryKind::Reasoning);
    assert_eq!(entry.text, "step 1\nstep 2");
    assert!(entry.finished);
}