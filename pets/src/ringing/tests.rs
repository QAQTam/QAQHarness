//! RingingV3 协议层反证：事件翻译、会话挑选、余额投影（全部无 IO）。

use qaqh_protocol::{
    ActivityState, DsBalanceView, DsWalletView, MemberBackend, SessionEvent, SessionId,
    SessionSummary, ToolMode, TurnId,
};

use super::*;

fn summary(
    id: &str,
    activity: ActivityState,
    updated_at_ms: u64,
    archived: bool,
) -> SessionSummary {
    SessionSummary {
        session_id: SessionId::new(id).expect("会话 id"),
        title: None,
        workspace_id: None,
        cwd: None,
        archived,
        model_selection: None,
        tool_mode: ToolMode::Standard,
        custom_tools: Vec::new(),
        settings_revision: 0,
        handoff_from: None,
        backend: MemberBackend::NativeSession,
        activity,
        created_at_ms: 0,
        updated_at_ms,
        roster: None,
    }
}

/// 待审批会话必须压过更新的运行中会话；归档会话永不被挑中。
#[test]
fn pick_session_prefers_waiting_user_and_skips_archived() {
    let list = vec![
        summary("ses-running", ActivityState::Running, 9_000, false),
        summary("ses-waiting", ActivityState::WaitingUser, 1_000, false),
        summary("ses-archived", ActivityState::WaitingUser, 99_000, true),
        summary("ses-idle", ActivityState::Idle, 9_500, false),
    ];
    let picked = pick_session(&list).expect("必须挑出会话");
    assert_eq!(picked.session_id.as_str(), "ses-waiting");

    let only_idle = vec![
        summary("ses-idle-old", ActivityState::Idle, 10, false),
        summary("ses-idle-new", ActivityState::Idle, 20, false),
    ];
    assert_eq!(
        pick_session(&only_idle)
            .expect("挑出最新")
            .session_id
            .as_str(),
        "ses-idle-new"
    );

    let all_archived = vec![summary("ses-x", ActivityState::Running, 5, true)];
    assert!(
        pick_session(&all_archived).is_none(),
        "全归档时必须返回 None"
    );
    assert!(pick_session(&[]).is_none());
}

/// 余额：充值 + 赠金求和，低于阈值标红；未知币种不得硬编码成人民币。
#[test]
fn balance_from_ds_sums_wallets_and_flags_low_balance() {
    let view = DsBalanceView {
        recharge: vec![DsWalletView {
            currency: "CNY".to_string(),
            balance: "8.50".to_string(),
            token_estimation: None,
        }],
        bonus: vec![DsWalletView {
            currency: "CNY".to_string(),
            balance: "3.00".to_string(),
            token_estimation: None,
        }],
        total_cost: Vec::new(),
        has_usable_balance: true,
    };
    let snapshot = balance_from_ds(&view, 20.0);
    assert!(snapshot.signed_in);
    assert_eq!(snapshot.currency, "CNY");
    assert_eq!(snapshot.recharge_total, "¥8.50");
    assert_eq!(snapshot.bonus_total, "¥3.00");
    assert_eq!(snapshot.total_display, "¥11.50");
    assert!(snapshot.low_balance, "11.50 < 20 必须触发低余额");
    assert_eq!(snapshot.numeric_total, Some(11.5));

    let usd = DsBalanceView {
        recharge: vec![DsWalletView {
            currency: "USD".to_string(),
            balance: "40".to_string(),
            token_estimation: None,
        }],
        bonus: Vec::new(),
        total_cost: Vec::new(),
        has_usable_balance: true,
    };
    let snapshot = balance_from_ds(&usd, 10.0);
    assert_eq!(snapshot.total_display, "$40.00");
    assert!(!snapshot.low_balance);
}

/// 金额解析失败必须整体失败（None），绝不静默当成 0。
#[test]
fn balance_from_ds_rejects_unparsable_amounts() {
    let view = DsBalanceView {
        recharge: vec![DsWalletView {
            currency: "CNY".to_string(),
            balance: "not-a-number".to_string(),
            token_estimation: None,
        }],
        bonus: Vec::new(),
        total_cost: Vec::new(),
        has_usable_balance: false,
    };
    let snapshot = balance_from_ds(&view, 1.0);
    assert_eq!(snapshot.numeric_total, None);
    assert_eq!(snapshot.total_display, "—");
    assert!(!snapshot.low_balance);
}

/// 协议事件到跨平台信号的翻译（红→绿矩阵 #1 / #2 的协议侧入口）。
#[test]
fn translate_activity_and_turn_started_map_to_pet_signals() {
    let session_id = SessionId::new("ses-tr").expect("id");
    let turn_id = TurnId::new("turn-1").expect("turn id");

    let started = SessionEvent::TurnStarted {
        session_id: session_id.clone(),
        turn_id,
        input_id: None,
        started_at_ms: 1,
    };
    assert_eq!(
        translate_event(&started),
        Some(PetEvent::TurnStarted { by_user: false })
    );

    let waiting = SessionEvent::ActivityChanged {
        session_id: session_id.clone(),
        activity: ActivityState::WaitingUser,
        current_turn_id: None,
    };
    assert_eq!(
        translate_event(&waiting),
        Some(PetEvent::Activity {
            waiting_user: true,
            running: false,
            label: "待审批!".to_string(),
        })
    );

    let idle = SessionEvent::ActivityChanged {
        session_id,
        activity: ActivityState::Idle,
        current_turn_id: None,
    };
    assert_eq!(
        translate_event(&idle),
        Some(PetEvent::Activity {
            waiting_user: false,
            running: false,
            label: "待机".to_string(),
        })
    );
}

/// 与桌宠无关的高频增量事件必须被丢弃（绝不拿答案增量去刷 UI）。
#[test]
fn translate_drops_streaming_deltas() {
    let session_id = SessionId::new("ses-drop").expect("id");
    let block_id = qaqh_protocol::BlockId::new("blk-1").expect("块 id");
    let event = SessionEvent::AnswerDelta {
        session_id,
        block_id,
        text: "增量".to_string(),
    };
    assert_eq!(translate_event(&event), None);
}
