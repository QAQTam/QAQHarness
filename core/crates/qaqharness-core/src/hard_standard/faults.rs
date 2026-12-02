use qaqh_protocol::{
    ClientCredential, ClientHello, ClientKind, HandshakeRejectReason, PROTOCOL_FINGERPRINT,
    PROTOCOL_REV, ServerHello, StreamKind,
};
use qaqh_transport::{read_frame, write_frame};

use super::{Harness, MockProvider, ScriptedReply, drain_prompt_turn, tool_args_delta};

fn tool_call_stop() -> Vec<String> {
    vec![
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n".to_string(),
        "data: [DONE]\n\n".to_string(),
    ]
}

fn local_os_user() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .expect("local OS user identity")
}

#[test]
fn hs04_sqlite_rejects_legacy_n_minus_1_and_future_schema_fail_closed() {
    use qaqh_session::db::schema::SCHEMA_VERSION;
    use qaqh_session::db::{Db, DbError};

    let dir = tempfile::tempdir().expect("tempdir");
    for version in [13_u32, SCHEMA_VERSION - 1, 999] {
        let path = dir.path().join(format!("schema-{version}.db"));
        {
            let conn = rusqlite::Connection::open(&path).expect("seed sqlite file");
            conn.execute_batch(
                "CREATE TABLE schema_version (version INTEGER NOT NULL);
                 CREATE TABLE probe (id INTEGER PRIMARY KEY);",
            )
                .expect("seed table");
            conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [version])
                .expect("seed schema_version row");
            conn.pragma_update(None, "user_version", version)
                .expect("seed user_version");
        }
        match Db::open(&path) {
            Ok(_) => panic!("user_version={version} 必须被 Fail-Closed 拒绝打开"),
            Err(DbError::UnsupportedSchema { found, expected }) => {
                assert_eq!(found, version, "拒绝包必须回显真实发现版本");
                assert_eq!(expected, SCHEMA_VERSION, "拒绝包必须回显期望版本");
            }
            Err(other) => {
                panic!("user_version={version} 的拒绝必须是 UnsupportedSchema，实际 {other:?}")
            }
        }
        let conn = rusqlite::Connection::open(&path).expect("reopen seeded sqlite file");
        let after: u32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| row.get(0))
            .expect("read schema_version");
        assert_eq!(
            after, version,
            "拒绝打开绝不允许静默迁移或清空覆盖旧库（schema_version={version}）"
        );
    }
    assert!(
        Db::open(dir.path().join("fresh.db")).is_ok(),
        "空库仍必须正常初始化到 SCHEMA_VERSION={SCHEMA_VERSION}"
    );
}

#[tokio::test]
async fn hs04_handshake_rejects_protocol_rev_and_fingerprint_mismatch() {
    let harness = Harness::start().await;

    let hello = |instance: &str| {
        ClientHello::new(
            instance,
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: local_os_user(),
            },
        )
    };

    for drift in [-1_i64, 1_i64] {
        let mut forged = hello("hs04-rev");
        forged.protocol_rev = PROTOCOL_REV.wrapping_add_signed(drift as i32);
        let (_connection, mut transport) = harness.connect_raw().await;
        write_frame(&mut transport, &StreamKind::Control)
            .await
            .expect("claim control stream");
        write_frame(&mut transport, &forged)
            .await
            .expect("write forged hello");
        let reply: ServerHello = read_frame(&mut transport).await.expect("handshake reply frame");
        match reply {
            ServerHello::Rejected(reject) => assert_eq!(
                reject.reason,
                HandshakeRejectReason::RevMismatch {
                    client: forged.protocol_rev,
                    server: PROTOCOL_REV,
                },
                "rev 漂移必须被明确拒握并回显双方版本"
            ),
            ServerHello::Accepted { .. } => panic!("rev={} 的握手必须被拒绝", forged.protocol_rev),
        }
    }

    let mut forged = hello("hs04-fingerprint");
    forged.protocol_fingerprint[0] ^= 0xFF;
    let (_connection, mut transport) = harness.connect_raw().await;
    write_frame(&mut transport, &StreamKind::Control)
        .await
        .expect("claim control stream");
    write_frame(&mut transport, &forged)
        .await
        .expect("write forged hello");
    let reply: ServerHello = read_frame(&mut transport).await.expect("handshake reply frame");
    match reply {
        ServerHello::Rejected(reject) => {
            assert_eq!(
                reject.reason,
                HandshakeRejectReason::FingerprintMismatch {
                    client: forged.protocol_fingerprint,
                    server: PROTOCOL_FINGERPRINT,
                },
                "指纹篡改必须被明确拒握并回显双方指纹"
            );
            assert_eq!(reject.server_rev, PROTOCOL_REV);
            assert_eq!(reject.server_fingerprint, PROTOCOL_FINGERPRINT);
        }
        ServerHello::Accepted { .. } => panic!("指纹篡改的握手必须被拒绝"),
    }

    let mut accepted = hello("hs04-legit");
    accepted.protocol_rev = PROTOCOL_REV;
    accepted.protocol_fingerprint = PROTOCOL_FINGERPRINT;
    let (_connection, mut transport) = harness.connect_raw().await;
    write_frame(&mut transport, &StreamKind::Control)
        .await
        .expect("claim control stream");
    write_frame(&mut transport, &accepted)
        .await
        .expect("write legit hello");
    let reply: ServerHello = read_frame(&mut transport).await.expect("handshake reply frame");
    assert!(
        matches!(reply, ServerHello::Accepted { protocol_rev, .. } if protocol_rev == PROTOCOL_REV),
        "正版握手必须被接受（反证防「一律拒绝」的假绿）"
    );

    harness.shutdown().await;
}
#[tokio::test]
async fn hs04_disconnect_keeps_inflight_exec_alive_and_reconnect_replays_idempotently() {
    use qaqh_protocol::{
        CommandRequest, CommandResponse, ControlRequest, ControlResponse, InputId, SessionEvent,
        SessionId, SessionRequest, SessionResponse, TurnTerminal,
    };
    use std::time::Duration;

    const ANSWER: &str = "断联期间这一轮仍在跑完，重连后必须无缝补齐。";
    const COMMAND_ID: &str = "hs04-cmd-disconnect";

    let mut frames: Vec<String> = ANSWER
        .chars()
        .collect::<Vec<char>>()
        .chunks(3)
        .map(|slice| ScriptedReply::text(&slice.iter().collect::<String>()))
        .collect();
    frames.extend(ScriptedReply::chat_stop());

    let provider = MockProvider::start(vec![ScriptedReply::sse(frames, Duration::from_millis(150))]).await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    let session_raw = "01JHS04DISCONNECT000000";
    harness.insert_session(session_raw, "hs04 disconnect");
    let session_id = SessionId::new(session_raw).expect("session id");

    let request = ControlRequest::Command(CommandRequest::SendPrompt {
        session_id: session_id.clone(),
        input_id: InputId::new("hs04-in-disconnect").expect("input id"),
        text: "写一段长回答".to_string(),
        attachments: Vec::new(),
        images: Vec::new(),
    });

    let client = harness.connect_client("hs04-a", "hs04-client-a").await;
    let mut events = client.attach_session(&session_id, 0).await.expect("attach");
    let accepted = client
        .call_idempotent(COMMAND_ID, request.clone())
        .await
        .expect("SendPrompt accepted");
    assert!(matches!(
        accepted,
        ControlResponse::Command(CommandResponse::Accepted { .. })
    ));

    let mut last_seq = 0;
    let mut deltas = 0;
    let mut consumed = String::new();
    while deltas < 2 {
        let frame = tokio::time::timeout(Duration::from_secs(10), events.next_frame())
            .await
            .expect("在飞增量必须及时到达")
            .expect("session event frame");
        last_seq = frame.meta.seq;
        if let SessionEvent::AnswerDelta { text, .. } = &frame.event {
            consumed.push_str(text);
            deltas += 1;
        }
    }
    drop(events);
    drop(client);

    tokio::time::sleep(Duration::from_millis(2_500)).await;

    let client = harness.connect_client("hs04-b", "hs04-client-b").await;
    let snapshot = match client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 50,
            tail_turns: 20,
        }))
        .await
        .expect("snapshot after reconnect")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snap)) => snap,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    let answers: Vec<String> = snapshot
        .tail_blocks
        .iter()
        .filter(|block| block.kind == qaqh_protocol::BlockKind::Answer)
        .filter_map(|block| match &block.content {
            qaqh_protocol::ContentRef::Inline { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        vec![ANSWER.to_string()],
        "断联不得杀掉在飞回合：重连后整轮回答必须已完整落库"
    );

    let mut replay = client
        .attach_session(&session_id, last_seq)
        .await
        .expect("re-attach with since_seq");
    assert!(
        replay.attach().seq >= last_seq,
        "重连水位 {} 不得低于断联前已见 {}",
        replay.attach().seq,
        last_seq
    );
    let mut previous_seq = last_seq;
    let mut replay_text = String::new();
    let mut finished = false;
    while !finished {
        let frame = tokio::time::timeout(Duration::from_secs(20), replay.next_frame())
            .await
            .expect("断联期间的帧必须按 since_seq 补齐")
            .expect("replay frame");
        assert!(
            frame.meta.seq > previous_seq,
            "重连回放 seq 必须严格递增（上一帧 {previous_seq}，本帧 {}）",
            frame.meta.seq
        );
        previous_seq = frame.meta.seq;
        match frame.event {
            SessionEvent::AnswerDelta { text, .. } => replay_text.push_str(&text),
            SessionEvent::TurnFinished { terminal, .. } => {
                assert_eq!(terminal, TurnTerminal::Completed);
                finished = true;
            }
            _ => {}
        }
    }
    assert!(
        !consumed.is_empty(),
        "断联前必须已经收到真实增量（否则回放断言失去意义）"
    );
    assert_eq!(
        format!("{consumed}{replay_text}"),
        ANSWER,
        "断联前已消费增量 + 按 since_seq 补齐的增量必须逐字拼出完整回答"
    );

    let replayed = client
        .call_idempotent(COMMAND_ID, request)
        .await
        .expect("同 command_id 重放必须命中幂等回执");
    assert!(matches!(
        replayed,
        ControlResponse::Command(CommandResponse::Accepted { .. })
    ));
    assert_eq!(
        provider.request_count(),
        1,
        "重复提交相同 command_id 绝不允许二次执行副作用"
    );

    harness.shutdown().await;
}
#[tokio::test]
async fn hs04_security_and_runtime_faults_fail_closed_without_zombie_running() {
    use qaqh_protocol::{
        CommandInteractionResolution, CommandRequest, CommandResponse, ControlRequest,
        ControlResponse, InteractionId, SessionEvent, SessionId, SessionRequest, SessionResponse,
        ToolCallStatus, TurnTerminal,
    };
    use std::time::Duration;

    let escape = "../../hs04-escape.txt";
    let write_call: Vec<String> = vec![
        ScriptedReply::tool_call(0, "call-hs04-write", "write", "{\"path\":"),
        tool_args_delta(0, &format!("\"{escape}\",\"content\":\"PWNED\"}}")),
    ]
    .into_iter()
    .chain(tool_call_stop())
    .collect();
    let after_deny: Vec<String> = vec![ScriptedReply::text("拒绝后仍然收口。")]
        .into_iter()
        .chain(ScriptedReply::chat_stop())
        .collect();
    let mut broken_stream = vec![
        ScriptedReply::text("只发一半就被掐断"),
        ScriptedReply::text("这一片永远发不出去"),
    ];

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(write_call, Duration::from_millis(1)),
        ScriptedReply::sse(after_deny, Duration::from_millis(1)),
        ScriptedReply {
            frames: std::mem::take(&mut broken_stream),
            gap: Duration::from_millis(1),
            abort_after: Some(0),
        },
    ])
    .await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    let session_raw = "01JHS04SECURITYFAULT0000";
    harness.insert_session(session_raw, "hs04 security");
    let session_id = SessionId::new(session_raw).expect("session id");
    let escape_path = harness.workspace().join(escape);

    let mut events = harness.attach(&session_id).await;
    harness
        .send_prompt(&session_id, "hs04-in-deny", "写一个越权文件")
        .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut denied_interaction: Option<InteractionId> = None;
    let mut denied_call = None;
    let mut rejected = false;
    let finished: TurnTerminal = loop {
        let frame = tokio::time::timeout_at(deadline, events.next_frame())
            .await
            .expect("越权写必须收口")
            .expect("session event frame");
        match &frame.event {
            SessionEvent::InteractionRequested { interaction, .. } => {
                denied_interaction = Some(interaction.interaction_id.clone());
            }
            SessionEvent::ToolCallUpdated { call, .. }
                if call.tool_call_id.as_str() == "call-hs04-write"
                    && call.status == ToolCallStatus::Failed =>
            {
                denied_call = call.failure.clone();
            }
            SessionEvent::TurnFinished { terminal, .. } => break terminal.clone(),
            _ => {}
        }
        if let Some(interaction_id) = denied_interaction.clone()
            && !rejected
        {
            rejected = true;
            let reply = harness
                .client
                .call(ControlRequest::Command(CommandRequest::RespondInteraction {
                    session_id: session_id.clone(),
                    interaction_id,
                    resolution: CommandInteractionResolution::Reject {
                        text: "hs04 明确拒绝".to_string(),
                    },
                }))
                .await
                .expect("Reject accepted");
            assert!(matches!(
                reply,
                ControlResponse::Command(CommandResponse::InteractionAccepted)
            ));
        }
    };
    assert!(
        denied_interaction.is_some(),
        "越权写必须走权限审批（AskUser）而不是静默放行"
    );
    let failure = denied_call.expect("拒绝后必须收口成失败工具卡");
    assert!(
        !failure.code.is_empty(),
        "失败卡必须带结构化错误码：{failure:?}"
    );
    assert!(
        !escape_path.exists(),
        "被拒绝的越权写绝不允许落盘：{}",
        escape_path.display()
    );
    assert_eq!(finished, TurnTerminal::Completed, "拒绝后回合仍须收口");

    harness
        .send_prompt(&session_id, "hs04-in-broken", "再问一次")
        .await;
    let broken_frames = drain_prompt_turn(&mut events, "hs04-in-broken", Duration::from_secs(40)).await;
    let terminal = broken_frames
        .iter()
        .find_map(|frame| match &frame.event {
            SessionEvent::TurnFinished { terminal, .. } => Some(terminal.clone()),
            _ => None,
        })
        .expect("掐流必须落终态");
    assert!(
        matches!(terminal, TurnTerminal::Failed { .. }),
        "供应商 SSE 中途掐断必须 Fail-Closed 落失败终态而非挂死，实际 {terminal:?}"
    );

    let snapshot = match harness
        .client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 20,
            tail_turns: 10,
        }))
        .await
        .expect("snapshot after faulty turn")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snap)) => snap,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    assert_eq!(
        snapshot.activity,
        qaqh_protocol::ActivityState::Idle,
        "掐流失败后会话必须回到 Idle，绝不滞留僵尸 Running"
    );
    assert!(
        snapshot.turns.iter().all(|turn| turn.terminal.is_some()),
        "会话不得残留进行中回合"
    );

    assert!(provider.request_count() >= 3, "三次故障各自都必须真的打到供应商");

    drop(events);
    harness.shutdown().await;
}#[tokio::test]
async fn hs04_lifecycle_hook_blocked_fails_closed_without_zombie_running() {
    use qaqh_protocol::{
        ControlRequest, ControlResponse, SessionEvent, SessionId, SessionRequest, SessionResponse,
        ToolCallStatus, TurnTerminal,
    };
    use std::time::Duration;

    let hook_config = concat!(
        "[[hooks.PreToolUse]]\n",
        "matcher = \".*\"\n",
        "\n",
        "[[hooks.PreToolUse.hooks]]\n",
        "type = \"command\"\n",
        "command = \"printf %s '{\\\"decision\\\":\\\"deny\\\",\\\"reason\\\":\\\"hs04 hook blocked\\\"}'\"\n",
    );

    let write_call: Vec<String> = vec![
        ScriptedReply::tool_call(0, "call-hs04-hooked", "write", "{\"path\":\"hooked.txt\","),
        tool_args_delta(0, "\"content\":\"x\"}"),
    ]
    .into_iter()
    .chain(tool_call_stop())
    .collect();
    let final_answer: Vec<String> = vec![ScriptedReply::text("钩子拦截后仍然收口。")]
        .into_iter()
        .chain(ScriptedReply::chat_stop())
        .collect();

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(write_call, Duration::from_millis(1)),
        ScriptedReply::sse(final_answer, Duration::from_millis(1)),
    ])
    .await;
    let harness = Harness::start_with_config(hook_config).await;
    harness.seed_chat_provider(&provider.url).await;
    let session_raw = "01JHS04HOOKBLOCKED00000";
    harness.insert_session(session_raw, "hs04 hook blocked");
    let session_id = SessionId::new(session_raw).expect("session id");
    let target = harness.workspace().join("hooked.txt");

    let mut events = harness.attach(&session_id).await;
    harness
        .send_prompt(&session_id, "hs04-in-hook", "写一个文件给钩子拦")
        .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut blocked = None;
    let finished: TurnTerminal = loop {
        let frame = tokio::time::timeout_at(deadline, events.next_frame())
            .await
            .expect("钩子拦截必须收口")
            .expect("session event frame");
        match &frame.event {
            SessionEvent::ToolCallUpdated { call, .. }
                if call.tool_call_id.as_str() == "call-hs04-hooked"
                    && call.status == ToolCallStatus::Failed =>
            {
                blocked = call.failure.clone();
            }
            SessionEvent::TurnFinished { terminal, .. } => break terminal.clone(),
            _ => {}
        }
    };

    let failure = blocked.expect("PreToolUse 钩子拦截必须收口成失败工具卡");
    assert!(
        !failure.code.is_empty() && !failure.summary.is_empty(),
        "钩子拦截失败卡必须结构化：{failure:?}"
    );
    assert!(
        !target.exists(),
        "被钩子拦截的写工具绝不允许落盘：{}",
        target.display()
    );
    assert_eq!(finished, TurnTerminal::Completed, "拦截后回合须正常收口");
    assert_eq!(
        provider.request_count(),
        2,
        "钩子拦截后必须把失败结果回灌给模型继续（一次拦截 + 一次收尾）"
    );

    let snapshot = match harness
        .client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 20,
            tail_turns: 10,
        }))
        .await
        .expect("snapshot after hook block")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snap)) => snap,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    assert_eq!(
        snapshot.activity,
        qaqh_protocol::ActivityState::Idle,
        "钩子拦截后会话必须回到 Idle，绝不滞留僵尸 Running"
    );

    drop(events);
    harness.shutdown().await;
}