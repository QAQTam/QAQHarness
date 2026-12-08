use super::*;
use crate::config::{ConfigError, PetConfig, PetLayer};

fn state_at(config: PetConfig) -> (PetState, Instant) {
    let now = Instant::now();
    (PetState::new(config, now), now)
}

/// 反证矩阵 #1：Gaming 态收到 TurnStarted 必须先入 Startled，超时后自动转 Working。
#[test]
fn v3_turn_started_interrupts_gaming_into_startled_then_working() {
    let (mut state, mut now) = state_at(PetConfig::default());
    state.pose = Pose::Gaming;
    state.locked_pose = None;

    state.apply(PetEvent::TurnStarted { by_user: true }, now);
    assert_eq!(state.pose, Pose::Startled, "Gaming 被抓包必须先进惊吓态");
    assert!(state.bubble.is_some(), "抓包演出必须带气泡");
    assert_eq!(state.next_frame_delay(now), Some(FRAME_ACTIVE));

    // 惊吓未到期不得提前转 Working。
    now += STARTLED_HOLD / 2;
    state.tick(now);
    assert_eq!(state.pose, Pose::Startled);

    now += STARTLED_HOLD;
    state.tick(now);
    assert_eq!(state.pose, Pose::Working, "惊吓超时必须转入干活态");
    assert!(state.startled_until.is_none());
}

/// 反证矩阵 #2：InteractionRequested → WaitingApproval；HandoffSealed → Handoff 且清掉待审批。
#[test]
fn v3_interaction_requested_and_handoff_sealed_drive_poses() {
    let (mut state, mut now) = state_at(PetConfig::default());
    state.apply(
        PetEvent::InteractionRequested {
            detail: Some("shell".to_string()),
        },
        now,
    );
    assert_eq!(state.pose, Pose::WaitingApproval);
    let bubble = state.bubble.as_ref().expect("待审批必须有提醒气泡");
    assert!(
        bubble.text.contains("shell"),
        "气泡必须带上交互摘要：{}",
        bubble.text
    );

    now += Duration::from_secs(1);
    state.apply(
        PetEvent::HandoffSealed {
            summary: Some("上下文已打包".to_string()),
        },
        now,
    );
    assert_eq!(state.pose, Pose::Handoff);
    assert!(state.handoff_until.is_some());
    assert_eq!(state.mood, Mood::Happy);
    let bubble = state.bubble.as_ref().expect("封箱必须有气泡");
    assert!(bubble.text.contains("封箱"), "{}", bubble.text);

    // 封箱到期回落待机。
    now += HANDOFF_HOLD + Duration::from_millis(1);
    state.tick(now);
    assert_eq!(state.pose, Pose::Idle);
}

/// 反证矩阵 #5：静止待机/打瞌睡必须停掉短周期定时器，杜绝 30fps 空转。
#[test]
fn idle_frame_scheduler_stops_short_timer_when_static() {
    let (mut state, mut now) = state_at(PetConfig::default());
    state.bubble = None;
    state.bounce_started = None;

    state.pose = Pose::Idle;
    let idle = state.next_frame_delay(now).expect("待机保留眨眼长周期唤醒");
    assert!(
        idle >= Duration::from_secs(1),
        "待机唤醒间隔必须够长：{idle:?}"
    );
    assert_ne!(idle, FRAME_ACTIVE);
    assert_ne!(idle, FRAME_CALM);

    state.pose = Pose::Doze;
    assert_eq!(state.next_frame_delay(now), None, "打瞌睡必须彻底停表");

    state.pose = Pose::Working;
    assert_eq!(state.next_frame_delay(now), Some(FRAME_CALM));

    state.pose = Pose::Gaming;
    assert_eq!(state.next_frame_delay(now), Some(FRAME_ACTIVE));

    state.pose = Pose::Idle;
    state.say("咳", 3, now);
    assert_eq!(
        state.next_frame_delay(now),
        Some(FRAME_CALM),
        "有气泡时必须走温和帧"
    );
    now += Duration::from_secs(4);
    state.tick(now);
    assert!(state.bubble.is_none(), "气泡必须按时过期");
}

/// 手动锁定姿态必须压过协议驱动（用户意志优先）。
#[test]
fn locked_pose_overrides_protocol_signals() {
    let (mut state, now) = state_at(PetConfig::default());
    state.apply(PetEvent::SetPose(Some(Pose::Doze)), now);
    state.apply(PetEvent::TurnStarted { by_user: true }, now);
    assert_eq!(state.effective_pose(), Pose::Doze);
    // Picked / Startled 是纯演出态，不允许被锁。
    state.apply(PetEvent::SetPose(Some(Pose::Picked)), now);
    assert_eq!(state.locked_pose, None);
}

/// 回合失败必须给出担心情绪与气泡；成功则开心且回落待机。
#[test]
fn turn_finished_maps_error_to_worry_and_success_to_happy() {
    let (mut state, now) = state_at(PetConfig::default());
    state.apply(PetEvent::TurnStarted { by_user: true }, now);
    state.apply(
        PetEvent::TurnFinished {
            is_error: true,
            summary: Some("上游 500".to_string()),
        },
        now,
    );
    assert_eq!(state.mood, Mood::Worry);
    assert_eq!(state.pose, Pose::Idle);
    assert!(
        state
            .bubble
            .as_ref()
            .is_some_and(|b| b.text.contains("上游 500"))
    );

    state.apply(
        PetEvent::TurnFinished {
            is_error: false,
            summary: None,
        },
        now,
    );
    assert_eq!(state.mood, Mood::Happy);
    assert!(state.happy_until.is_some());
}

/// 配置：往返一致 + 损坏文件必须隔离而不是静默当默认值。
#[test]
fn config_roundtrip_and_corrupt_file_is_quarantined() {
    let dir = std::env::temp_dir().join(format!("qaqh-pet-cfg-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("pet-config.json");

    let mut config = PetConfig::default();
    config.x = Some(42);
    config.y = Some(-7);
    config.scale = 1.25;
    config.layer = PetLayer::Overlay;
    config.save_to(&path).expect("save");
    let loaded = PetConfig::load_from(&path).expect("load").expect("存在");
    assert_eq!(loaded, config);

    std::fs::write(&path, "{ not json").expect("write corrupt");
    let error = PetConfig::load_from(&path).expect_err("损坏配置必须报错");
    assert!(matches!(error, ConfigError::Parse { .. }));

    std::fs::remove_dir_all(&dir).expect("cleanup");
}
