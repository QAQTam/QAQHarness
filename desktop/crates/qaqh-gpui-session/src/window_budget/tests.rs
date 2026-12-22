//! `M2` 红灯反证:跟底滑窗、终态输出尾窗释放、全局 blob 字节帽。

use std::collections::{HashMap, HashSet};

use qaqh_protocol::{
    BlockId, BlockKind, BlockView, ContentHash, ContentRef, ExecSessionId, ExecSessionSnapshot,
    ExecSessionStateView, SessionId, ToolCallId, ToolCallStatus, ToolCallView, TurnId, TurnSummary,
};

use super::{
    BudgetView, ENTRIES_HIGH_WATER, FINISHED_EXEC_PREVIEW_MAX_BYTES, MAX_FINISHED_EXEC_SESSIONS,
    MAX_TURNS, retain_live_output_tail,
};
use crate::blob_cache::{MAX_BLOB_CACHE_BYTES, SharedBlobCache};

fn block(ord: u64) -> BlockView {
    BlockView {
        block_id: BlockId::new(format!("blk_{ord:08}")).expect("block id"),
        turn_id: Some(TurnId::new(format!("trn_{:06}", ord / 40)).expect("turn id")),
        ord,
        kind: BlockKind::Answer,
        content: ContentRef::Inline {
            text: format!("chunk {ord}"),
        },
        tool_call_id: None,
        created_at_ms: ord,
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

fn tool_call(index: u64, status: ToolCallStatus) -> ToolCallView {
    ToolCallView {
        tool_call_id: ToolCallId::new(format!("tol_{index:06}")).expect("tool id"),
        turn_id: Some(TurnId::new(format!("trn_{:06}", index / 40)).expect("turn id")),
        tool_name: "exec".to_owned(),
        description: None,
        status,
        started_at_ms: index,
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

fn turn(index: u64) -> TurnSummary {
    TurnSummary {
        turn_id: TurnId::new(format!("trn_{index:06}")).expect("turn id"),
        input_id: None,
        ordinal: index,
        phase: None,
        terminal: None,
        usage: None,
        started_at_ms: index,
    }
}

fn exec_session(index: u64, finished: bool) -> ExecSessionSnapshot {
    ExecSessionSnapshot {
        exec_session_id: ExecSessionId::new(format!("exs_{index:06}")).expect("exec id"),
        command: "cargo test".to_owned(),
        tty: false,
        finished,
        exit_code: finished.then_some(0),
        next_offset: 16 * 1024,
        output: None,
        state: ExecSessionStateView::Running,
        owner_session_id: SessionId::new("ses_m2").expect("session id"),
        origin_turn_id: None,
        origin_call_id: None,
        cwd: None,
        started_at_ms: index,
        finished_at_ms: None,
        output_preview: "x".repeat(16 * 1024),
        preview_start_offset: 0,
        output_complete: true,
        capture_omitted_bytes: 0,
        stream_dropped_bytes: 0,
    }
}

/// 宪法 #12 反证 1:工具进入终态后必须释放输出尾窗(旧实现留 100 条)。
#[test]
fn tool_call_terminal_clears_output_tail() {
    let mut output_tail: Vec<(ToolCallId, String)> = Vec::new();
    for index in 0..100u64 {
        let call = tool_call(index, ToolCallStatus::Running);
        output_tail.push((call.tool_call_id.clone(), "row\n".repeat(512)));
        let finished = tool_call(index, ToolCallStatus::Succeeded);
        retain_live_output_tail(&mut output_tail, &finished);
    }
    assert!(
        output_tail.is_empty(),
        "终态工具仍持有输出尾窗:残留 {} 条",
        output_tail.len()
    );
}

/// 宪法 #12 反证 2:长会话跟底态必须 O(1) 有界(旧实现全线性增长)。
#[test]
fn long_running_session_enforces_o1_sliding_window() {
    let mut entries: Vec<BlockView> = Vec::new();
    let mut turns: Vec<TurnSummary> = Vec::new();
    let mut tools: Vec<ToolCallView> = Vec::new();
    let mut exec_sessions: Vec<ExecSessionSnapshot> = Vec::new();
    let mut expanded_tools: HashSet<ToolCallId> = HashSet::new();
    let mut expanded_thinking: HashSet<BlockId> = HashSet::new();
    let mut toggled_todo_cards: HashSet<ToolCallId> = HashSet::new();
    let mut turn_started_at: HashMap<TurnId, std::time::Instant> = HashMap::new();
    let mut turn_elapsed_ms: HashMap<TurnId, u64> = HashMap::new();
    let mut trace_scroll_handles = HashMap::new();
    let mut trace_started_at = HashMap::new();
    let mut trace_elapsed_ms = HashMap::new();
    let mut expanded_traces: HashSet<String> = HashSet::new();
    let mut collapsed_traces: HashSet<String> = HashSet::new();
    let mut output_tail: Vec<(ToolCallId, String)> = Vec::new();
    let mut streaming = Vec::new();
    let mut arg_stream = Vec::new();
    let mut transcript_before_ord: Option<u64> = None;

    let mut view = BudgetView {
        entries: &mut entries,
        turns: &mut turns,
        tools: &mut tools,
        expanded_tools: &mut expanded_tools,
        expanded_thinking: &mut expanded_thinking,
        toggled_todo_cards: &mut toggled_todo_cards,
        turn_started_at: &mut turn_started_at,
        turn_elapsed_ms: &mut turn_elapsed_ms,
        trace_scroll_handles: &mut trace_scroll_handles,
        trace_started_at: &mut trace_started_at,
        trace_elapsed_ms: &mut trace_elapsed_ms,
        expanded_traces: &mut expanded_traces,
        collapsed_traces: &mut collapsed_traces,
        exec_sessions: &mut exec_sessions,
        output_tail: &mut output_tail,
        streaming: &mut streaming,
        arg_stream: &mut arg_stream,
        transcript_before_ord: &mut transcript_before_ord,
    };

    for index in 0..5_000u64 {
        view.entries.push(block(index));
        if index % 40 == 0 {
            view.turns.push(turn(index / 40));
        }
        view.apply(true);
    }
    for index in 0..2_000u64 {
        view.tools.push(tool_call(index, ToolCallStatus::Succeeded));
        view.apply(true);
    }
    for index in 0..1_000u64 {
        view.exec_sessions.push(exec_session(index, true));
        view.apply(true);
    }

    assert!(
        view.entries.len() <= ENTRIES_HIGH_WATER,
        "entries 无界:{} 条",
        view.entries.len()
    );
    assert!(
        view.turns.len() <= MAX_TURNS,
        "turns 无界:{} 条",
        view.turns.len()
    );
    assert!(
        view.exec_sessions.len() <= MAX_FINISHED_EXEC_SESSIONS,
        "exec_sessions 无界:{} 条",
        view.exec_sessions.len()
    );
    for exec in view.exec_sessions.iter() {
        assert!(
            exec.output_preview.len() <= FINISHED_EXEC_PREVIEW_MAX_BYTES,
            "终态 exec preview 未截尾:{}",
            exec.output_preview.len()
        );
    }
    assert_eq!(
        *view.transcript_before_ord,
        view.entries.first().map(|block| block.ord),
        "翻页游标未跟随滑窗前移"
    );
    assert!(
        view.entries.len() >= super::ENTRIES_TARGET / 2,
        "滑窗裁过头:{} 条",
        view.entries.len()
    );
}

/// 宪法 #12 反证 3:全局单份缓存字节封顶且多会话共享同一 `Arc<[u8]>`。
#[test]
fn shared_blob_cache_enforces_16mib_byte_cap_without_cloning_per_store() {
    let cache = SharedBlobCache::default();
    let stores: Vec<SharedBlobCache> = (0..4).map(|_| cache.clone()).collect();
    let hashes: Vec<ContentHash> = (0..20u32)
        .map(|index| ContentHash::from_bytes([(index as u8).wrapping_add(1); 32]))
        .collect();
    for hash in &hashes {
        cache.put(*hash, vec![0x5a; 2 * 1024 * 1024]);
    }
    assert!(
        cache.resident_bytes() <= MAX_BLOB_CACHE_BYTES,
        "blob 驻留字节超帽:{}",
        cache.resident_bytes()
    );

    let resident: Vec<ContentHash> = hashes
        .iter()
        .copied()
        .filter(|hash| cache.get(hash).is_some())
        .collect();
    assert!(
        resident.len() >= MAX_BLOB_CACHE_BYTES / (2 * 1024 * 1024),
        "字节帽内驻留过少:{} 条",
        resident.len()
    );
    let latest = *resident.last().expect("至少驻留一条最新 blob");
    let a = cache.get(&latest).expect("latest resident");
    let b = stores[3].get(&latest).expect("latest resident via clone");
    assert!(
        std::sync::Arc::ptr_eq(&a, &b),
        "跨会话读取复制了字节(Arc 未共享)"
    );
}

/// 空载纯策略对照:未超水位时不动任何集合。
#[test]
fn budget_view_leaves_small_session_untouched() {
    let mut entries: Vec<BlockView> = (0..10u64).map(block).collect();
    let mut turns: Vec<TurnSummary> = Vec::new();
    let mut tools: Vec<ToolCallView> = Vec::new();
    let mut empty_ids = HashSet::new();
    let mut empty_turns: HashMap<TurnId, std::time::Instant> = HashMap::new();
    let mut empty_ms: HashMap<TurnId, u64> = HashMap::new();
    let mut empty_handles = HashMap::new();
    let mut empty_started = HashMap::new();
    let mut empty_trace_ms = HashMap::new();
    let mut empty_exec: Vec<ExecSessionSnapshot> = Vec::new();
    let mut empty_tail: Vec<(ToolCallId, String)> = Vec::new();
    let mut empty_streaming = Vec::new();
    let mut empty_args = Vec::new();
    let mut before = Some(0u64);
    let mut view = BudgetView {
        entries: &mut entries,
        turns: &mut turns,
        tools: &mut tools,
        expanded_tools: &mut empty_ids,
        expanded_thinking: &mut HashSet::new(),
        toggled_todo_cards: &mut HashSet::new(),
        turn_started_at: &mut empty_turns,
        turn_elapsed_ms: &mut empty_ms,
        trace_scroll_handles: &mut empty_handles,
        trace_started_at: &mut empty_started,
        trace_elapsed_ms: &mut empty_trace_ms,
        expanded_traces: &mut HashSet::new(),
        collapsed_traces: &mut HashSet::new(),
        exec_sessions: &mut empty_exec,
        output_tail: &mut empty_tail,
        streaming: &mut empty_streaming,
        arg_stream: &mut empty_args,
        transcript_before_ord: &mut before,
    };
    assert!(!view.apply(true));
    assert_eq!(view.entries.len(), 10);
    assert_eq!(*view.transcript_before_ord, Some(0));
}

/// 宪法 #12 反证:单条热点 blob 连续命中 10,000 次时,LRU `order` 队列不得无界增长。
#[test]
fn shared_blob_cache_compacts_lru_order_on_repeated_hits() {
    let cache = SharedBlobCache::default();
    let hash = ContentHash::from_bytes([7u8; 32]);
    cache.put(hash, vec![1u8; 256]);
    for _ in 0..10_000 {
        assert!(cache.get(&hash).is_some());
    }
    assert!(
        cache.order_len() <= cache.len() * 4 + 64,
        "blob_cache LRU order 随命中无界增长:len={}",
        cache.order_len()
    );
}
