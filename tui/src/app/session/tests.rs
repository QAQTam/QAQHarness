use super::*;

#[test]
fn insert_str_keeps_paste_newlines() {
    let mut c = Composer::default();
    c.insert_str("第一行\n第二行\r\n第三行");
    assert_eq!(c.value().lines().count(), 3);
    assert!(c.value().starts_with("第一行\n第二行\n第三行"));
}

// ───────────── 平滑滚动 tween（wheel 视觉偏移收敛） ─────────────

#[test]
fn scroll_to_glides_from_visual_start_toward_target() {
    let mut scroll = ScrollState {
        follow: false,
        offset: 10,
        tween: None,
    };
    // 连续滚动以**视觉值**为起点：再滚 30 行，目标 40，起点仍是 10。
    scroll.scroll_to(40);
    assert!(scroll.tween_active(), "tween 进行中");
    let visual = scroll.visual_offset();
    assert!(
        (10..=40).contains(&visual),
        "视觉偏移必须在起点与目标之间：{visual}"
    );
}

#[test]
fn scroll_tween_converges_and_then_reports_offset() {
    let mut scroll = ScrollState {
        follow: false,
        offset: 5,
        tween: None,
    };
    scroll.scroll_to(25);
    // tween 时长 150ms；睡过窗口后视觉必须精确落到目标。
    std::thread::sleep(std::time::Duration::from_millis(170));
    assert!(!scroll.tween_active());
    assert_eq!(scroll.visual_offset(), 25);
}

/// 直接写 `offset` 的路径（跟随回零、clamp、滚动条等）不经过 tween：
/// 视觉立即等于目标，既有语义与全部既有测试不受影响。
#[test]
fn direct_offset_writes_bypass_the_tween() {
    let mut scroll = ScrollState {
        follow: false,
        offset: 7,
        tween: None,
    };
    assert_eq!(scroll.visual_offset(), 7);
    assert!(!scroll.tween_active());
    // 同值 scroll_to 不产生 tween。
    scroll.scroll_to(7);
    assert!(scroll.tween.is_none());
}

#[test]
fn scroll_to_same_target_is_a_noop() {
    let mut scroll = ScrollState::default();
    scroll.scroll_to(0);
    assert!(scroll.tween.is_none(), "目标与视觉相同不得起 tween");
}

// ───────────── streaming ↔ timeline 收敛（"working 卡死"回归） ─────────────

use crate::app::timeline_model::Turn;
use crate::app::transcript_view::TimelineTurnState;

fn turn(id: &str, state: TimelineTurnState) -> Turn {
    Turn {
        thinking: Default::default(),
        turn_index: None,
        started_at_ms: None,
        turn_id: id.into(),
        user_text: "hi".into(),
        state,
        failure: None,
        // 夹具约定：封口必与终态同时出现（后端 `seal_turn_with_state`
        // 也是 `sealed = true` 与 `state = <终态>` 一同写入）。
        sealed: state != TimelineTurnState::Running,
        offloaded: false,
        rounds: Vec::new(),
    }
}

fn session_with(turns: Vec<Turn>, streaming: Option<(&str, Instant)>) -> SessionState {
    let mut session = SessionState::new("session".into());
    session.timeline.turns = turns;
    session.streaming = streaming.map(|(turn_id, armed_at)| StreamingState {
        turn_id: turn_id.into(),
        phase: StreamPhase::Answering,
        round_num: 0,
        tool_name: None,
        armed_at,
    });
    session
}

#[test]
fn tool_expansion_toggles_only_existing_tool_blocks() {
    use crate::app::timeline_model::{Block, Round, ToolCard};
    use crate::app::transcript_view::{TimelineBlockKind, TimelineBlockState, TimelineToolState};

    let mut s = SessionState::new("session".into());
    let mut turn = turn("t1", TimelineTurnState::Running);
    turn.rounds.push(Round {
        round_num: 0,
        sealed: false,
        is_final: false,
        blocks: vec![Block {
            block_id: "tool".into(),
            block_order: 0,
            kind: TimelineBlockKind::Tool,
            state: TimelineBlockState::Sealed,
            text: String::new(),
            tool: Some(ToolCard {
                exec_session_id: None,
                exit_code: None,
                completed_at_ms: None,
                tool_call_id: "call".into(),
                name: "exec".into(),
                state: TimelineToolState::Succeeded,
                summary: Some("cargo test".into()),
                args_json: None,
                output: Some("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight".into()),
                diff: None,
                progress: String::new(),
                progress_truncated: false,
                progress_bytes_total: 0,
                progress_stream: None,
                metrics: None,
                failure: None,
                permission: None,
                view: None,
                stream_estimate: None,
            }),
            last_fragment: 0,
            rev: 1,
        }],
    });
    s.timeline.turns = vec![turn];

    assert!(s.toggle_tool_expanded("tool"));
    assert!(s.expanded_tools.contains("tool"));
    assert_eq!(s.expanded_tools_revision, 1);
    assert!(s.toggle_tool_expanded("tool"));
    assert!(!s.expanded_tools.contains("tool"));
    assert_eq!(s.expanded_tools_revision, 2);
    assert!(!s.toggle_tool_expanded("missing"));
    assert_eq!(s.expanded_tools_revision, 2, "未知 block 不得改版本");
}

#[test]
fn thinking_expansion_toggles_only_reasoning_blocks() {
    use crate::app::timeline_model::{Block, Round};
    use crate::app::transcript_view::{TimelineBlockKind, TimelineBlockState};

    let mut s = SessionState::new("session".into());
    let mut turn = turn("t1", TimelineTurnState::Completed);
    turn.rounds.push(Round {
        round_num: 0,
        sealed: true,
        is_final: true,
        blocks: vec![Block {
            block_id: "thinking".into(),
            block_order: 0,
            kind: TimelineBlockKind::Reasoning,
            state: TimelineBlockState::Sealed,
            text: "first\nsecond".into(),
            tool: None,
            last_fragment: 0,
            rev: 1,
        }],
    });
    s.timeline.turns = vec![turn];

    assert!(s.toggle_thinking_expanded("thinking"));
    assert!(s.expanded_thinking.contains("thinking"));
    assert_eq!(s.expanded_thinking_revision, 1);
    assert!(s.toggle_thinking_expanded("thinking"));
    assert!(!s.expanded_thinking.contains("thinking"));
    assert!(!s.toggle_thinking_expanded("missing"));
    assert_eq!(s.expanded_thinking_revision, 2);
}

#[test]
fn sealed_turn_clears_streaming_and_downgrades_busy_activity() {
    let now = Instant::now();
    let mut s = session_with(
        vec![turn("t1", TimelineTurnState::Completed)],
        Some(("t1", now - STREAM_GHOST_GRACE * 2)),
    );
    s.activity = Some(ActivityState::Running);
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(s.streaming.is_none(), "sealed turn must clear streaming");
    assert_eq!(
        s.activity,
        Some(ActivityState::Idle),
        "busy activity must be downgraded together with streaming"
    );
}

#[test]
fn sealed_turn_converges_after_late_timeline_rearm() {
    // 旧 bug 的关键序列：TurnCompleted 已收口（streaming=None），但该 turn
    // 的终态条目尚未到达（模型仍 Running）→ 旧实现 (None, true) 会重新武装，
    // 且因 (Some, false) 分支不清理而永久停在 working。
    let now = Instant::now();
    let mut s = session_with(vec![turn("t1", TimelineTurnState::Running)], None);
    s.activity = Some(ActivityState::Running);
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(s.streaming.is_some(), "running turn still arms streaming");

    // TurnSealed 到达：权威终态必须把 UI 收敛回 idle。
    s.timeline.turns = vec![turn("t1", TimelineTurnState::Completed)];
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(
        s.streaming.is_none(),
        "sealed turn must converge back to idle"
    );
    assert_eq!(s.activity, Some(ActivityState::Idle));
}

#[test]
fn ghost_turn_evicted_from_window_clears_after_grace() {
    let now = Instant::now();
    let mut s = session_with(
        vec![turn("t2", TimelineTurnState::Completed)],
        Some(("t1", now - STREAM_GHOST_GRACE - Duration::from_millis(1))),
    );
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(
        s.streaming.is_none(),
        "turn evicted from the tail window must not keep the UI busy"
    );
}

#[test]
fn fresh_arm_survives_timeline_lag() {
    // TurnStarted 早于该回合的 timeline 块物化（尾部窗口滞后）：
    // 宽限期内不得被误判为幽灵。
    let now = Instant::now();
    let mut s = session_with(
        vec![turn("t9", TimelineTurnState::Completed)],
        Some(("t10", now)),
    );
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(
        s.streaming.is_some(),
        "freshly armed streaming must survive window lag"
    );
}

#[test]
fn empty_window_is_not_evidence() {
    let now = Instant::now();
    let mut s = session_with(Vec::new(), Some(("t1", now - STREAM_GHOST_GRACE * 10)));
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(
        s.streaming.is_some(),
        "an empty timeline proves nothing about the turn"
    );
}

#[test]
fn newer_running_turn_repoints_stale_streaming() {
    let now = Instant::now();
    let mut s = session_with(
        vec![turn("t2", TimelineTurnState::Running)],
        Some(("t1", now - STREAM_GHOST_GRACE * 2)),
    );
    sync_streaming_from_timeline_at(&mut s, now);
    assert_eq!(s.streaming.as_ref().map(|s| s.turn_id.as_str()), Some("t2"));
}

/// 回归（长会话 spinner 卡死）：窗口里更旧的 running 幽灵不得把 streaming
/// 重新武装成 `answering`。
///
/// 实测症状：长会话里模型完成最终作答后，输入框上方的思考动画仍在转、
/// 状态栏仍写着 `answering · r0`。链路是 `running_turn_id()` 认了幽灵 →
/// `(None, Some(ghost))` 分支凭空造出一个 `Answering` 的 streaming 状态。
#[test]
fn stale_older_running_ghost_does_not_rearm_streaming() {
    let now = Instant::now();
    let mut s = session_with(
        vec![
            turn("t1", TimelineTurnState::Running),   // 幽灵
            turn("t2", TimelineTurnState::Completed), // 当前回合已完成
        ],
        None,
    );
    sync_streaming_from_timeline_at(&mut s, now);
    assert!(s.streaming.is_none(), "幽灵不得重新武装 streaming");
    assert_eq!(s.activity_label(), "idle", "状态栏不得停在 answering");
}

// ───────────── 权限面板：已响应后不得被补投复活（幽灵面板回归） ─────────────

fn perm(tool_call_id: &str) -> PermissionPanel {
    PermissionPanel {
        tool_call_id: tool_call_id.into(),
        interaction_id: "int_test".into(),
        tool_name: "bash".into(),
        action_summary: None,
        reason: String::new(),
        paths: Vec::new(),
        category: PermissionCategory::Read,
        level: 0,
        risk: PermissionRisk::Medium,
        consequence: String::new(),
        trust_folder: false,
        scroll: 0,
    }
}

#[test]
fn permission_panel_from_request_view_keeps_approval_details() {
    // V3 把审批详情做成结构化字段随交互帧下发：面板构造不再解析任何 JSON
    //（旧 `from_interaction_body(bytes)` 的畸形/缺字段失败路径已退役）。
    let view = PermissionRequestView {
        tool_name: "exec".into(),
        action_summary: Some("run cargo test".into()),
        justification: None,
        reason: "需要执行命令".into(),
        paths: vec!["/tmp/workspace".into()],
        category: "exec".into(),
        level: 3,
        risk: "high".into(),
        consequence: "会运行本地测试".into(),
    };
    let panel = PermissionPanel::from_request_view("int_1", "call_1", &view);
    assert_eq!(panel.tool_call_id, "call_1");
    assert_eq!(panel.tool_name, "exec");
    assert_eq!(panel.action_summary.as_deref(), Some("run cargo test"));
    assert_eq!(panel.reason, "需要执行命令");
    assert_eq!(panel.paths, ["/tmp/workspace"]);
    assert_eq!(panel.category, PermissionCategory::Exec);
    assert_eq!(panel.level, 3);
    assert_eq!(panel.risk, PermissionRisk::High);
    assert_eq!(panel.consequence, "会运行本地测试");
}

/// 回归：同一 tool_call_id 在已响应后不得重新入队。
///
/// 证伪方式：去掉 `restore_permission_from_snapshot` 里的
/// `responded_permissions.contains` 判断——已响应面板会复活。
#[test]
fn responded_permission_is_not_requeued() {
    let mut s = SessionState::new("session".into());
    assert!(s.restore_permission_from_snapshot(perm("c1")));
    s.resolve_permission("c1"); // 用户按 a/d 应答
    assert!(s.active_permission().is_none(), "应答后面板必须下架");

    assert!(
        !s.restore_permission_from_snapshot(perm("c1")),
        "已响应的 tool_call_id 不得重新入队"
    );
    assert!(s.active_permission().is_none(), "幽灵面板不许出现");
    assert_ne!(s.activity_label(), "permission");

    // 别的 tool_call 不受影响（集合是按 id 判定的，不是一刀切丢弃）。
    assert!(s.restore_permission_from_snapshot(perm("c2")));
    assert_eq!(
        s.active_permission().map(|p| p.tool_call_id.as_str()),
        Some("c2")
    );
}

/// 回归：真实事故序列——权限请求 → 工具已开始（面板下架）→ 权限请求补投到。
#[test]
fn late_permission_after_tool_started_does_not_resurrect_panel() {
    let mut s = SessionState::new("session".into());
    assert!(s.restore_permission_from_snapshot(perm("c1")));
    // ToolStarted / ToolFinished 走的就是 resolve_permission。
    s.resolve_permission("c1");
    assert!(
        !s.restore_permission_from_snapshot(perm("c1")),
        "补投必须被丢弃，否则它会挤掉真正该处理的 ask"
    );
    assert!(s.active_permission().is_none());
}

/// 反方向：没被解决过的同 id 重放只保留一个面板，且不改变队首优先级。
#[test]
fn same_tool_call_redelivery_keeps_existing_panel() {
    let mut s = SessionState::new("session".into());
    let mut original = perm("c1");
    original.reason = "原始理由".into();
    assert!(s.restore_permission_from_snapshot(original));
    let mut updated = perm("c1");
    updated.reason = "新的理由".into();
    assert!(!s.restore_permission_from_snapshot(updated));
    assert_eq!(
        s.pending_permissions.len(),
        1,
        "同一 tool_call 只留一个面板"
    );
    assert_eq!(
        s.active_permission().map(|p| p.reason.as_str()),
        Some("原始理由")
    );
}

/// 历史必须有界（否则长会话里 `responded_permissions` 无界增长）。
///
/// 这里直接读私有字段（同模块单测），不额外暴露只为测试存在的 API。
#[test]
fn responded_history_is_bounded() {
    let mut hist = RespondedPermissions::default();
    let total = RespondedPermissions::CAP + 32;
    for i in 0..total {
        hist.insert(&format!("c{i}"));
    }
    assert_eq!(hist.seen.len(), RespondedPermissions::CAP, "容量必须封顶");
    assert!(
        hist.contains(&format!("c{}", total - 1)),
        "最新的 id 必须记住"
    );
    assert!(!hist.contains("c0"), "最旧的 id 被淘汰");
    let oldest_survivor = format!("c{}", total - RespondedPermissions::CAP);

    // 重复 insert 必须幂等：既不增长，也**不淘汰别的 id**。
    // （只断言 `seen.len()` 是恒真的——`seen` 是 HashSet，重复插入本就不会变大；
    // 判别力在顺序表上：把已存在的 id 当新条目 push 会挤掉最旧的幸存者。）
    hist.insert(&format!("c{}", total - 1));
    assert_eq!(hist.order.len(), RespondedPermissions::CAP, "顺序表不堆积");
    assert!(
        hist.contains(&oldest_survivor),
        "重复 insert 不得淘汰别的 id（{oldest_survivor} 被挤掉了）"
    );
}

/// 建议项 1（PR #20 二轮）：晚到的 bootstrap 快照「只补不换」。
///
/// 证伪方式：允许重复 body 覆盖已有面板——「已有面板不覆盖」与
/// 「详情不得被降级」两条断言同时变红。
#[test]
fn late_snapshot_never_downgrades_live_panels() {
    let mut s = SessionState::new("session".into());
    let mut live = perm("c1");
    live.reason = "需要写文件".into();
    live.risk = PermissionRisk::High;
    assert!(s.restore_permission_from_snapshot(live));
    assert!(s.restore_permission_from_snapshot(perm("c2")));

    // 快照晚到：只带 c1，且只有「（恢复中）」占位详情。
    let mut snapshot = perm("c1");
    snapshot.tool_name = "（恢复中）".into();
    snapshot.reason = String::new();
    assert!(
        !s.restore_permission_from_snapshot(snapshot),
        "已有面板不得被快照覆盖"
    );
    assert_eq!(s.pending_permissions.len(), 2, "快照里没有的条目不得被挤掉");
    assert_eq!(
        s.active_permission().map(|p| p.tool_call_id.as_str()),
        Some("c1"),
        "优先级（队首）不变"
    );
    assert_eq!(
        s.active_permission().map(|p| p.reason.as_str()),
        Some("需要写文件"),
        "详情不得被「（恢复中）」占位符降级"
    );
    assert_eq!(
        s.active_permission().map(|p| p.risk),
        Some(PermissionRisk::High)
    );

    // 快照里有、内存里没有的：补上（恢复语义仍然成立）。
    assert!(s.restore_permission_from_snapshot(perm("c9")));
    assert!(s.pending_permissions.iter().any(|p| p.tool_call_id == "c9"));
    // 已解决的 id 不被快照复活。
    s.resolve_permission("c9");
    assert!(!s.restore_permission_from_snapshot(perm("c9")));
}
