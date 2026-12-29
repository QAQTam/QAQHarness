use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_client::v3::V3Client;
use qaqh_protocol::{BlockId, GoalStatus, JsonText, SessionId, TurnId};
use crate::ringing_state::{DeviceRegistry, PendingCommandStore, pairing::PairingTable};
use qaqh_session::RingingHub;
use qaqh_protocol::{
    AccountRequest, AccountResponse, BlockKind, ConfigRequest, ConfigResponse,
    ControlRequest, ControlResponse, ErrorCode, SessionEvent, SessionRequest, SessionResponse,
};
use qaqh_engine::QaqhService;
use qaqh_session::db::sessions::{NewSession, create_session};
use qaqh_session::db::timeline::{NewBlock, append_block};
use qaqh_session::db::turns::{finish_turn, start_turn};
use qaqh_transport::bind_local_ipc;
use tokio::sync::watch;

use super::RealBackend;
use crate::v3_server::facade::CallContext;
use crate::v3_server::state::{ServerConfig, ServerState};

fn insert_session(service: &QaqhService, session_id: &str, title: &str, cwd: &str) {
    let session_id = session_id.to_string();
    let title = title.to_string();
    let cwd = cwd.to_string();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            create_session(
                conn,
                &NewSession {
                    session_id,
                    parent_session_id: None,
                    title,
                    title_source: Some("user".to_string()),
                    cwd: Some(cwd),
                    model: None,
                    tool_mode: Some("standard".to_string()),
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )
        })
        .expect("create persisted session");
}

#[tokio::test]
async fn real_backend_serves_accounts_dynamic_sessions_direct_attach_and_compaction() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    let initial_id = "01JINITIALV3SESSION0000000";
    insert_session(&service, initial_id, "initial", &cwd);

    let input_entry = qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new("blk-input-1").expect("block id"),
        turn_id: Some(qaqh_protocol::TurnId::new("turn-1").expect("turn id")),
        ord: 1,
        kind: qaqh_protocol::BlockKind::User,
        content: qaqh_protocol::ContentRef::Inline {
            text: "hello".to_string(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: Some(qaqh_protocol::BlockActor::User),
        purpose: Some(qaqh_protocol::InputPurpose::TriggerTurn),
        model: None,
        usage: None,
        generated_ms: None,
        images: vec![],
        attachments: vec![],
        inter_agent: None,
        subagent_terminal: None,
    };
    let compaction_json = serde_json::json!({

        "pinned_at_ms": 0,
        "blocks_compacted": 1,
        "summary": "pinned summary",

        "block_id": "compaction-1",
        "turn_id": null,
        "ord": 2,
        "kind": "System",
        "content": { "inline": { "text": "pinned summary" } },
        "tool_call_id": null,
        "created_at_ms": 0,
        "actor": null,
        "purpose": null,
        "model": null,
        "usage": null,
        "generated_ms": null,
        "images": [],
        "attachments": [],
        "inter_agent": null,
        "subagent_terminal": null,
    });
    let input_json = serde_json::to_string(&input_entry).expect("serialize input");
    let compaction_json = compaction_json.to_string();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            start_turn(conn, "turn-1", initial_id, None)?;
            append_block(
                conn,
                &NewBlock {
                    block_id: "blk-input-1".into(),
                    session_id: initial_id.into(),
                    turn_id: Some("turn-1".into()),
                    kind: "user".to_string(),
                    text: None,
                    call_id: None,
                    payload_json: input_json,
                },
            )?;
            append_block(
                conn,
                &NewBlock {
                    block_id: "compaction-1".into(),
                    session_id: initial_id.into(),
                    turn_id: None,
                    kind: "compaction".to_string(),
                    text: None,
                    call_id: None,
                    payload_json: compaction_json,
                },
            )?;
            qaqh_session::db::context_entries::append_compaction(
                conn,
                initial_id,
                "ctx-compaction-1",
                &qaqh_session::db::context_entries::CompactionEntry {
                    covers_through_seq: 0,
                    blocks_compacted: 1,
                    summary: "pinned summary".to_string(),
                },
            )?;
            Ok::<_, qaqh_session::db::DbError>(())
        })
        .expect("seed blocks");

    let hub = Arc::new(RingingHub::with_database(
        "test-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "real-reg-test".to_string(),
        server_instance_id: "real-reg-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config, os_user);
    let backend = RealBackend::new(
        service.clone(),
        Arc::clone(&state),
        Arc::clone(&hub),
        Arc::new(Mutex::new(PairingTable::new())),
        Arc::clone(&devices),
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("real backend");

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept client");
        crate::v3_server::V3Server::with_backend(transport, state, backend)
            .serve()
            .await
    });

    let client = V3Client::connect_local(
        temp.path(),
        Some("real-reg-test"),
        "dev",
        "real-reg-client",
        false,
    )
    .await
    .expect("connect_local");

    assert!(matches!(
        client
            .call(ControlRequest::Account(AccountRequest::SiwcStatus))
            .await
            .expect("siwc.status"),
        ControlResponse::Account(AccountResponse::SiwcStatus(_))
    ));
    assert!(matches!(
        client
            .call(ControlRequest::Account(AccountRequest::SiwcProfiles))
            .await
            .expect("siwc.profiles"),
        ControlResponse::Account(AccountResponse::SiwcProfiles(_))
    ));
    let ds_status = match client
        .call(ControlRequest::Account(AccountRequest::DsStatus))
        .await
        .expect("dsaccount.status")
    {
        ControlResponse::Account(AccountResponse::DsStatus(view)) => view,
        other => panic!("unexpected DsStatus response: {other:?}"),
    };
    let attempt_id = ds_status
        .flow
        .attempt_id
        .unwrap_or_else(|| "probe-idle".to_string());
    assert!(matches!(
        client
            .call(ControlRequest::Account(AccountRequest::DsSignInPoll {
                attempt_id
            }))
            .await
            .expect("dsaccount.sign_in.status"),
        ControlResponse::Account(AccountResponse::DsSignInPoll(_))
    ));

    let initial_sid = SessionId::new(initial_id).expect("valid id");
    let snapshot = match client
        .call(ControlRequest::Session(
            SessionRequest::GetSessionSnapshot {
                session_id: initial_sid.clone(),
                tail_blocks: 50,
                tail_turns: 20,
            },
        ))
        .await
        .expect("snapshot")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snap)) => snap,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    assert_eq!(
        snapshot
            .pinned_compaction
            .as_ref()
            .map(|c| c.summary.as_str()),
        Some("pinned summary")
    );

    assert_eq!(snapshot.tail_blocks.len(), 2);
    assert_eq!(snapshot.tail_blocks[0].kind, BlockKind::User);
    assert_eq!(snapshot.tail_blocks[1].kind, BlockKind::System);

    let page = match client
        .call(ControlRequest::Session(SessionRequest::TranscriptPage {
            session_id: initial_sid,
            before_ord: 0,
            limit: 50,
            timeline_epoch: snapshot.timeline_epoch,
        }))
        .await
        .expect("page")
    {
        ControlResponse::Session(SessionResponse::Page(page)) => page,
        other => panic!("unexpected page: {other:?}"),
    };
    assert_eq!(page.blocks.len(), 2);
    assert_eq!(page.blocks[0].kind, BlockKind::User);

    let dynamic_id = "01JDYNAMICV3SESSION0000000";
    insert_session(&service, dynamic_id, "dynamic child", &cwd);
    let dynamic_sid = SessionId::new(dynamic_id).expect("valid dynamic id");

    let sessions = match client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("list after dynamic create")
    {
        ControlResponse::Session(SessionResponse::Sessions(list)) => list,
        other => panic!("unexpected list: {other:?}"),
    };
    assert!(
        sessions
            .iter()
            .any(|session| session.session_id == dynamic_sid),
        "dynamically created session must appear in V3 list"
    );
    assert!(matches!(
        client
            .call(ControlRequest::Session(
                SessionRequest::GetSessionSnapshot {
                    session_id: dynamic_sid.clone(),
                    tail_blocks: 10,
                    tail_turns: 5,
                },
            ))
            .await
            .expect("dynamic snapshot"),
        ControlResponse::Session(SessionResponse::Snapshot(_))
    ));

    let mut events = client
        .attach_session(&dynamic_sid, 0)
        .await
        .expect("direct attach_session on dormant session");
    client
        .call(ControlRequest::Session(SessionRequest::SetGoal {
            session_id: dynamic_sid,
            objective: "direct stream attach".into(),
            status: Some(GoalStatus::Active),
            token_budget: None,
        }))
        .await
        .expect("set goal");
    let goal = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let frame = events.next_frame().await.expect("event frame");
            if let SessionEvent::GoalUpdated {
                goal: Some(goal), ..
            } = frame.event
            {
                break goal;
            }
        }
    })
    .await
    .expect("direct attach_session must receive projected live events");
    assert_eq!(goal.objective, "direct stream attach");

    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

#[tokio::test]
async fn p3_5e_gap_projections_preserve_rich_fields_deltas_images_and_ms_timestamps() {
    use qaqh_protocol::{
        AssistantBlockKind, ContentHash, ContentRef, CredentialSource, ExecSessionState, InputId,
        ToolCallId, UsageInfo, Wire,
    };
    use qaqh_protocol::{
        BlockActor, BlockKind, BlockView, ChoiceTone, CommandRequest, CodeDeltaView, ConfigRequest,
        ConfigResponse, ExecSessionStateView, ImageRefView, InputPurpose, PermissionDecisionKind,
        InteractionKind, InteractionView, InterAgentView, PermissionRequestView, ToolCallStatus,
        ToolEffectView, ToolMetricsView,
    };
    use qaqh_session::db::exec_sessions::{ExecSessionRow, upsert_exec_session};
    use qaqh_session::db::interactions::{NewInteraction, create_interaction};
    use qaqh_session::db::tool_calls::{
        ToolCallFinish, ToolCallUpsert, finish_tool_call, upsert_tool_call,
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    let session_id = "01JP35EGAPREGRESSION000000";
    let custom_tools = vec!["read".to_string(), "edit".to_string()];
    let custom_tools_clone = custom_tools.clone();
    let cwd_clone = cwd.clone();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            create_session(
                conn,
                &NewSession {
                    session_id: session_id.to_string(),
                    parent_session_id: None,
                    title: "gap check".to_string(),
                    title_source: Some("user".to_string()),
                    cwd: Some(cwd_clone),
                    model: None,
                    tool_mode: Some("custom".to_string()),
                    model_selection: None,
                    custom_tools: Some(custom_tools_clone),
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )?;
            conn.execute(
                "UPDATE sessions SET created_at_ms = 1700000000123, updated_at_ms = 1700000005456 WHERE session_id = ?1",
                [session_id],
            )?;
            Ok::<_, qaqh_session::db::DbError>(())
        })
        .expect("create session with custom_tools and ms timestamps");

    let png_bytes: Vec<u8> = vec![
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I',
        b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];
    let hub = Arc::new(RingingHub::with_database(
        "test-epoch",
        Arc::clone(service.owners().db()),
    ));

    let png_hex = hub
        .put_content_async(session_id, "image/png", png_bytes.clone(), false)
        .await
        .expect("store png blob");
    let png_hash = ContentHash::from_hex(&png_hex).expect("png hash");
    let attach_hex = hub
        .put_content_async(session_id, "text/plain", b"hello attachment".to_vec(), false)
        .await
        .expect("store attachment");
    let attach_hash = ContentHash::from_hex(&attach_hex).expect("attachment hash");

    let input_entry = BlockView {
        block_id: BlockId::new("blk-u1").expect("block id"),
        turn_id: Some(TurnId::new("turn-gap-1").expect("turn id")),
        ord: 1,
        kind: BlockKind::User,
        content: ContentRef::Inline {
            text: "check image".into(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: Some(BlockActor::Agent),
        purpose: Some(InputPurpose::Steer),
        model: None,
        usage: None,
        generated_ms: None,
        images: vec![ImageRefView {
            hash: png_hash,
            len: png_bytes.len() as u64,
            mime_type: "image/png".into(),
        }],
        attachments: vec![ContentRef::Blob {
            hash: attach_hash,
            len: b"hello attachment".len() as u64,
        }],
        inter_agent: Some(InterAgentView {
            message_id: "msg-1".into(),
            root_session_id: SessionId::new(session_id).expect("root session id"),
            author: "/root".into(),
            recipient: "/root/worker".into(),
            other_recipients: vec!["/root/obs".into()],
            task_id: Some("task-1".into()),
            reply_to: None,
            created_at_ms: 1234,
        }),
        subagent_terminal: None,
    };
    let answer_entry = BlockView {
        block_id: BlockId::new("blk-a1").expect("block id"),
        turn_id: Some(TurnId::new("turn-gap-1").expect("turn id")),
        ord: 2,
        kind: BlockKind::Answer,
        content: ContentRef::Inline {
            text: "done".into(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: None,
        purpose: None,
        model: Some("deepseek-chat".into()),
        usage: Some(UsageInfo {
            input_tokens: 120,
            output_tokens: 20,
            cached_input_tokens: Some(80),
            reasoning_tokens: Some(5),
        }),
        generated_ms: Some(321),
        images: vec![],
        attachments: vec![],
        inter_agent: None,
        subagent_terminal: None,
    };
    let tool_block = BlockView {
        block_id: BlockId::new(format!("tool_call:{session_id}:call-gap-1")).expect("block id"),
        turn_id: Some(TurnId::new("turn-gap-1").expect("turn id")),
        ord: 3,
        kind: BlockKind::ToolCall,
        content: ContentRef::Inline {
            text: String::new(),
        },
        tool_call_id: Some(ToolCallId::new("call-gap-1").expect("call id")),
        created_at_ms: 0,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: vec![],
        attachments: vec![],
        inter_agent: None,
        subagent_terminal: None,
    };
    let perm_interaction = InteractionView {
        interaction_id: qaqh_protocol::InteractionId::new("int-gap-1").expect("interaction id"),
        turn_id: Some(TurnId::new("turn-gap-1").expect("turn id")),
        kind: InteractionKind::Permission,
        tool_call_id: Some(ToolCallId::new("call-gap-1").expect("call id")),
        title: "确认执行 write".into(),
        body: "Requires write approval".into(),
        options: vec![],
        choices: vec![qaqh_protocol::InteractionChoiceView {
            decision: PermissionDecisionKind::Approved,
            label: "Allow".into(),
            description: Some("Once".into()),
            tone: ChoiceTone::Primary,
        }],
        questions: vec![],
        permission: Some(PermissionRequestView {
            tool_name: "write".into(),
            action_summary: Some("Write Cargo.toml".into()),
            justification: Some("Need dependency".into()),
            reason: "Requires write approval".into(),
            paths: vec!["Cargo.toml".into()],
            category: "write".into(),
            level: 2,
            risk: "medium".into(),
            consequence: "Modifies Cargo.toml".into(),
        }),
        auth: None,
        expires_at_ms: Some(9_999),
    };

    let input_json = serde_json::to_string(&input_entry).expect("input json");
    let answer_json = serde_json::to_string(&answer_entry).expect("answer json");
    let tool_json = serde_json::to_string(&tool_block).expect("tool json");
    let perm_json = serde_json::to_string(&perm_interaction).expect("perm json");
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            start_turn(conn, "turn-gap-1", session_id, Some("in-gap-1"))?;
            finish_turn(
                conn,
                "turn-gap-1",
                &qaqh_protocol::TurnTerminal::Completed,
                None,
            )?;
            append_block(
                conn,
                &NewBlock {
                    block_id: "blk-u1".into(),
                    session_id: session_id.into(),
                    turn_id: Some("turn-gap-1".into()),
                    kind: "user".to_string(),
                    text: None,
                    call_id: None,
                    payload_json: input_json,
                },
            )?;
            append_block(
                conn,
                &NewBlock {
                    block_id: "blk-a1".into(),
                    session_id: session_id.into(),
                    turn_id: Some("turn-gap-1".into()),
                    kind: "answer".to_string(),
                    text: None,
                    call_id: None,
                    payload_json: answer_json,
                },
            )?;
            append_block(
                conn,
                &NewBlock {
                    block_id: format!("tool_call:{session_id}:call-gap-1"),
                    session_id: session_id.into(),
                    turn_id: Some("turn-gap-1".into()),
                    kind: "tool_call".to_string(),
                    text: None,
                    call_id: Some("call-gap-1".into()),
                    payload_json: tool_json,
                },
            )?;
            upsert_tool_call(
                conn,
                &ToolCallUpsert {
                    call_id: "call-gap-1".into(),
                    session_id: session_id.into(),
                    turn_id: "turn-gap-1".into(),
                    tool_name: "edit".into(),
                    args_json: Some(
                        r#"{"file_path":"a.rs","old_string":"x","new_string":"y"}"#.into(),
                    ),
                    status: "pending",
                },
            )?;
            finish_tool_call(
                conn,
                &ToolCallFinish {
                    call_id: "call-gap-1".into(),
                    session_id: session_id.into(),
                    turn_id: "turn-gap-1".into(),
                    tool_name: "edit".into(),
                    args_json: Some(
                        r#"{"file_path":"a.rs","old_string":"x","new_string":"y"}"#.into(),
                    ),
                    status: "succeeded",
                    exec_session_id: Some("execs_gap1".into()),
                    interaction_id: None,
                    output_text: Some("ok".into()),
                    output_content_id: None,
                    output_truncated: true,
                    diff_text: Some("--- a.rs\n+++ a.rs\n".into()),
                    code_delta: Some(CodeDeltaView {
                        lines_added: 3,
                        lines_removed: 1,
                        files_created: 0,
                        files_deleted: 0,
                        file: Some("a.rs".into()),
                    }),
                    metrics: Some(ToolMetricsView {
                        started_at_ms: 100,
                        finished_at_ms: 250,
                        retry_count: 1,
                        output_bytes: 2,
                        progress_bytes_total: 2,
                    }),
                    effects: vec![ToolEffectView::SubagentSpawned {
                        child_session_id: SessionId::new(session_id).expect("child session id"),
                        name: "worker".into(),
                        task_text: "subtask".into(),
                    }],
                    view: None,
                    failure: None,
                },
            )?;
            let (exec_state_json, exec_state_kind, _) =
                ExecSessionRow::state_columns(&ExecSessionState::Running);
            upsert_exec_session(
                conn,
                &ExecSessionRow {
                    exec_session_id: "execs_gap1".into(),
                    session_id: session_id.into(),
                    origin_turn_id: Some("turn-gap-1".into()),
                    origin_call_id: Some("call-gap-1".into()),
                    tty: true,
                    command: "cargo test".into(),
                    cwd: Some(cwd.clone()),
                    state_json: exec_state_json,
                    state_kind: exec_state_kind.into(),
                    started_at_ms: 150,
                    finished_at_ms: None,
                    next_offset: 11,
                    output_complete: false,
                    capture_omitted_bytes: 0,
                    stream_dropped_bytes: 0,
                    output_content_id: None,
                    output_preview: "running...\n".into(),
                    preview_start_offset: 0,
                },
            )?;
            create_interaction(
                conn,
                &NewInteraction {
                    interaction_id: "int-gap-1".into(),
                    session_id: session_id.into(),
                    turn_id: Some("turn-gap-1".into()),
                    call_id: Some("call-gap-1".into()),
                    kind: "permission".into(),
                    payload_json: perm_json,
                },
            )?;
            Ok::<_, qaqh_session::db::DbError>(())
        })
        .expect("seed rich gap fixtures");

    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "gap-reg-test".into(),
        server_instance_id: "gap-reg-instance".into(),
        channel: "dev".into(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config, os_user);
    let backend = RealBackend::new(
        service.clone(),
        Arc::clone(&state),
        Arc::clone(&hub),
        Arc::new(Mutex::new(PairingTable::new())),
        Arc::clone(&devices),
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("real backend");

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept client");
        crate::v3_server::V3Server::with_backend(transport, state, backend)
            .serve()
            .await
    });

    let client =
        V3Client::connect_local(temp.path(), Some("gap-reg-test"), "dev", "gap-reg-client", false)
            .await
            .expect("connect_local");

    let sid = SessionId::new(session_id).expect("sid");
    let list = match client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("list")
    {
        ControlResponse::Session(SessionResponse::Sessions(list)) => list,
        other => panic!("unexpected list: {other:?}"),
    };
    let summary = list
        .iter()
        .find(|s| s.session_id == sid)
        .expect("session summary");
    assert_eq!(summary.custom_tools, custom_tools);
    assert_eq!(summary.created_at_ms, 1700000000123);
    assert_eq!(summary.updated_at_ms, 1700000005456);

    let snap = match client
        .call(ControlRequest::Session(
            SessionRequest::GetSessionSnapshot {
                session_id: sid.clone(),
                tail_blocks: 50,
                tail_turns: 20,
            },
        ))
        .await
        .expect("snapshot")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snap)) => snap,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    assert_eq!(snap.custom_tools, custom_tools);
    assert_eq!(snap.created_at_ms, 1700000000123);
    assert_eq!(snap.turns.len(), 1);
    assert_eq!(snap.turns[0].turn_id.as_str(), "turn-gap-1");
    assert_eq!(
        snap.turns[0].input_id.as_ref().map(|id| id.as_str()),
        Some("in-gap-1")
    );

    let u1 = snap
        .tail_blocks
        .iter()
        .find(|b| b.block_id.as_str() == "blk-u1")
        .expect("blk-u1");
    assert_eq!(u1.actor, Some(BlockActor::Agent));
    assert_eq!(u1.purpose, Some(qaqh_protocol::InputPurpose::Steer));
    assert!(u1.inter_agent.is_some());
    assert_eq!(u1.attachments.len(), 1);
    assert_eq!(u1.images.len(), 1);
    assert_eq!(u1.images[0].mime_type, "image/png");
    let fetched_png = client
        .fetch_blob(&u1.images[0].hash)
        .await
        .expect("fetch raw png blob");
    assert_eq!(fetched_png.as_ref(), png_bytes.as_slice());

    let a1 = snap
        .tail_blocks
        .iter()
        .find(|b| b.block_id.as_str() == "blk-a1")
        .expect("blk-a1");
    assert_eq!(a1.model.as_deref(), Some("deepseek-chat"));
    assert_eq!(a1.generated_ms, Some(321));
    let usage = a1.usage.expect("block usage");

    assert_eq!(usage.input_tokens, 120);
    assert_eq!(usage.cached_input_tokens, Some(80));

    assert_eq!(snap.tool_calls.len(), 1);
    let call = &snap.tool_calls[0];
    assert_eq!(call.turn_id.as_ref().map(|id| id.as_str()), Some("turn-gap-1"));
    assert!(matches!(call.args, Some(ContentRef::Inline { .. })));
    assert!(matches!(call.output, Some(ContentRef::Inline { .. })));
    assert!(call.output_truncated);
    assert!(matches!(call.diff, Some(ContentRef::Inline { .. })));
    assert_eq!(call.code_delta.as_ref().map(|d| d.lines_added), Some(3));
    assert_eq!(call.metrics.as_ref().map(|m| m.retry_count), Some(1));
    assert_eq!(
        call.exec_session_id.as_ref().map(|id| id.as_str()),
        Some("execs_gap1")
    );
    assert_eq!(call.effects.len(), 1);
    assert!(matches!(
        &call.effects[0],
        ToolEffectView::SubagentSpawned { name, .. } if name == "worker"
    ));

    assert_eq!(snap.exec_sessions.len(), 1);
    let exec = &snap.exec_sessions[0];
    assert_eq!(exec.state, ExecSessionStateView::Running);
    assert_eq!(exec.output_preview, "running...\n");
    assert_eq!(exec.preview_start_offset, 0);
    assert_eq!(
        exec.origin_call_id.as_ref().map(|id| id.as_str()),
        Some("call-gap-1")
    );

    assert_eq!(snap.pending_interactions.len(), 1);
    let ia = &snap.pending_interactions[0];
    assert_eq!(ia.body, "Requires write approval");
    assert!(!ia.body.starts_with('{'));
    assert_eq!(ia.choices.len(), 1);
    assert_eq!(ia.choices[0].decision, PermissionDecisionKind::Approved);
    assert_eq!(ia.choices[0].tone, ChoiceTone::Primary);
    assert_eq!(
        ia.permission.as_ref().map(|p| p.tool_name.as_str()),
        Some("write")
    );

    let presets = match client
        .call(ControlRequest::Config(ConfigRequest::ListProviderPresets))
        .await
        .expect("presets")
    {
        ControlResponse::Config(ConfigResponse::ProviderPresets(presets)) => presets,
        other => panic!("unexpected presets: {other:?}"),
    };
    let ds = presets
        .iter()
        .find(|p| p.id == "deepseek-oauth")
        .expect("deepseek-oauth preset");
    assert_eq!(ds.wire, Wire::Responses);
    assert_eq!(ds.credential, CredentialSource::DeepseekAccount);

    let mut events = client.attach_session(&sid, 0).await.expect("attach_session");
    let owner = service.owners().get_or_create(session_id);

    owner
        .start_turn("turn-live-2", None)
        .await
        .expect("live turn row");
    owner.message_delta("blk-live-a2", AssistantBlockKind::Text, "Hel");
    owner.message_delta("blk-live-a2", AssistantBlockKind::Text, "lo");
    owner.tool_arguments_delta(
        "call-live-2",
        "apply_patch",
        "*** Begin Patch",
        Some(2),
        Some(1),
        vec!["src/main.rs".into()],
        Some("应用补丁".into()),
        Some("src/main.rs".into()),
        false,
    );
    owner.tool_arguments_delta(
        "call-live-2",
        "apply_patch",
        "*** Begin Patch\n*** End Patch",
        Some(3),
        Some(1),
        vec!["src/main.rs".into()],
        Some("应用补丁".into()),
        Some("src/main.rs".into()),
        true,
    );
    owner.provider_retrying(2, 5, 3, "429");
    owner
        .declare_tool_call(
            "call-live-2",
            "turn-live-2",
            "write",
            Some(serde_json::json!({"file_path":"b.rs"})),
        )
        .await
        .expect("declare live tool call");
    owner
        .finish_turn(
            "turn-live-2",
            qaqh_protocol::TurnTerminal::Completed,
            None,
        )
        .await
        .expect("finish live turn");
    owner.publish(qaqh_protocol::SessionEvent::HandoffSealed {
        session_id: sid.clone(),
        sealed_session_id: sid.clone(),
        successor_session_id: SessionId::new("01JSUCCESSOR00000000000000").expect("successor id"),
        turn_id: TurnId::new("turn-live-2").expect("turn id"),
        summary: ContentRef::Inline {
            text: "handoff done".into(),
        },
        at_ms: 4567,
    });
    let removed = owner
        .truncate_from_turn("turn-gap-1")
        .await
        .expect("truncate_from_turn");

    assert_eq!(removed.len(), 2);

    let mut answer_text = String::new();
    let mut saw_args_complete = false;
    let mut saw_declared_with_args = false;
    let mut saw_retry = false;
    let mut saw_handoff = false;
    let mut saw_truncated = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(answer_text == "Hello"
        && saw_args_complete
        && saw_declared_with_args
        && saw_retry
        && saw_handoff
        && saw_truncated)
    {
        let frame = tokio::time::timeout_at(deadline, events.next_frame())
            .await
            .expect("event timeout")
            .expect("frame");
        match frame.event {
            SessionEvent::AnswerDelta { text, .. } => answer_text.push_str(&text),
            SessionEvent::ToolArgumentsDelta {
                tool_name,
                lines_added,
                target_files,
                preview,
                args_complete,
                ..
            } => {
                assert_eq!(tool_name, "apply_patch");
                assert_eq!(target_files, vec!["src/main.rs"]);
                let preview = preview.as_deref().expect("preview present");
                assert_eq!(preview.description.as_deref(), Some("应用补丁"));
                assert_eq!(preview.target_summary.as_deref(), Some("src/main.rs"));
                if args_complete {
                    assert_eq!(lines_added, Some(3));
                    saw_args_complete = true;
                }
            }
            SessionEvent::ToolCallUpdated { call, .. }
                if call.tool_call_id == ToolCallId::new("call-live-2").unwrap() =>
            {

                if call.status == ToolCallStatus::Pending {
                    assert!(
                        call.args.is_some(),
                        "ToolCallUpdated(Pending) must carry declared args"
                    );
                    saw_declared_with_args = true;
                }
            }
            SessionEvent::ProviderRetrying {
                attempt,
                max_attempts,
                ..
            } => {
                assert_eq!((attempt, max_attempts), (2, 5));
                saw_retry = true;
            }
            SessionEvent::HandoffSealed {
                sealed_session_id,
                at_ms,
                summary: ContentRef::Inline { text },
                ..
            } => {
                assert_eq!(sealed_session_id, sid);
                assert_eq!(at_ms, 4567);
                assert_eq!(text, "handoff done");
                saw_handoff = true;
            }
            SessionEvent::TimelineTruncated {
                removed_turn_ids, ..
            } => {

                assert_eq!(
                    removed_turn_ids,
                    vec![
                        qaqh_protocol::TurnId::new("turn-gap-1").unwrap(),
                        qaqh_protocol::TurnId::new("turn-live-2").unwrap(),
                    ]
                );
                saw_truncated = true;
            }
            _ => {}
        }
    }

    let img_hash = client
        .upload_blob(&sid, &png_bytes)
        .await
        .expect("upload_blob png");
    let reply = client
        .call_idempotent(
            "img-prompt-1",
            ControlRequest::Command(CommandRequest::SendPrompt {
                session_id: sid,
                input_id: InputId::new("in-img-1").unwrap(),
                text: String::new(),
                attachments: vec![],
                images: vec![ImageRefView {
                    hash: img_hash,
                    len: png_bytes.len() as u64,
                    mime_type: "image/png".into(),
                }],
            }),
        )
        .await;
    match reply {
        Err(qaqh_client::v3::ClientError::Rpc { message, .. }) => {
            assert!(
                message.contains("requires a provider and model selection"),
                "SendPrompt 必须穿透到运行时的 provider 校验（驱动位闸门已废除），实际拒绝：{message}"
            );
        }
        other => panic!("image-only SendPrompt 意外结果：{other:?}"),
    }

    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

async fn typed_service_backend(service: &QaqhService) -> (RealBackend, Arc<ServerState>) {
    let hub = Arc::new(RingingHub::with_database(
        "typed-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "typed-service-test".to_string(),
        server_instance_id: "typed-service-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let state = ServerState::new(config, os_user);
    let backend = RealBackend::new(
        service.clone(),
        Arc::clone(&state),
        hub,
        Arc::new(Mutex::new(PairingTable::new())),
        devices,
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("real backend");
    (backend, state)
}

fn typed_owner_context(state: &ServerState) -> CallContext {
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let identity = state
        .identity
        .authenticate(&qaqh_protocol::ClientHello::new(
            "typed-service-window",
            qaqh_protocol::ClientKind::Desktop,
            qaqh_protocol::ClientCredential::LocalOsUser { user: os_user },
        ))
        .expect("owner identity");
    let (blob_pushes, _blob_rx) = tokio::sync::mpsc::unbounded_channel();
    CallContext {
        identity: Arc::new(identity),
        blob_pushes,
        attached_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
    }
}

#[tokio::test]
async fn typed_service_paths_serve_config_todos_skills_and_provider_models() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    let session_id = "01JTYPEDSERVICE0000000000";
    insert_session(&service, session_id, "typed service", &cwd);

    let skill_dir = temp
        .path()
        .join(".qaqh")
        .join("skills")
        .join("p6-1-probe");
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: p6-1-probe\ndescription: typed catalog probe\n---\n\nbody\n",
    )
    .expect("write skill");

    {
        use qaqh_tools::workspace::todo::{TodoHost, TodoItem, TodoStatus as StoredTodoStatus, TodoStore};
        TodoHost::mutate_todo(
            &service,
            session_id,
            Box::new(|store: &mut TodoStore| {
                store.items = vec![
                    TodoItem {
                        id: "写测试".into(),
                        title: "写测试".into(),
                        description: String::new(),
                        status: StoredTodoStatus::InProgress,
                        evidence: None,
                    },
                    TodoItem {
                        id: "跑门禁".into(),
                        title: "跑门禁".into(),
                        description: String::new(),
                        status: StoredTodoStatus::Pending,
                        evidence: None,
                    },
                ];
                store.current_id = Some("写测试".to_string());
                Ok(serde_json::Value::Null)
            }),
        )
        .expect("seed todos");
    }

    let (backend, state) = typed_service_backend(&service).await;
    let context = typed_owner_context(&state);

    let full = super::config_account::handle_config(&backend, &context, ConfigRequest::LoadFull)
        .await
        .expect("config.load");
    let ConfigResponse::FullDocument { raw } = full else {
        panic!("config.load 必须返回全量文档，实际 {full:?}");
    };
    let full: serde_json::Value = serde_json::from_str(raw.as_str()).expect("config json");
    assert!(
        full.get("toolAllowlistEnabled").is_some(),
        "config.load 必须保留 ConfigDto 的 camelCase 键，实际键：{:?}",
        full.as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>())
    );

    assert!(full.get("toolAllowlist").is_some());

    let hooks_cfg = super::config_account::handle_config(
        &backend,
        &context,
        ConfigRequest::GetHooksConfig,
    )
    .await
    .expect("config hooks");
    let ConfigResponse::HooksConfig(value) = hooks_cfg else {
        panic!("config.get_hooks_config 必须返回 HooksConfig，实际 {hooks_cfg:?}");
    };
    let hooks_json: serde_json::Value =
        serde_json::from_str(value.as_str()).expect("hooks json");
    assert!(hooks_json.is_object());

    let todos = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::GetTodos {
            session_id: SessionId::new(session_id).expect("valid id"),
        },
    )
    .await
    .expect("todo.list");
    let SessionResponse::Todos(snapshot) = todos else {
        panic!("todo.list 必须返回 Todos 快照，实际 {todos:?}");
    };
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(snapshot.items[0].title, "写测试");
    assert_eq!(
        snapshot.items[0].status,
        qaqh_protocol::TodoStatus::InProgress
    );
    assert_eq!(snapshot.current_id.as_deref(), Some("写测试"));
    assert_eq!(snapshot.counts.total, 2);
    assert_eq!(snapshot.counts.in_progress, 1);
    assert_eq!(snapshot.counts.pending, 1);
    assert_eq!(snapshot.counts.completed, 0);
    assert_eq!(snapshot.counts.cancelled, 0);

    let skills = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::GetSkillsCatalog {
            cwd: Some(cwd.clone()),
        },
    )
    .await
    .expect("skills.catalog");
    let SessionResponse::Skills(view) = skills else {
        panic!("skills.catalog 必须返回 Skills 视图，实际 {skills:?}");
    };
    let probe = view
        .skills
        .iter()
        .find(|skill| skill.name == "p6-1-probe")
        .unwrap_or_else(|| {
            panic!(
                "项目级技能必须被发现，实际技能：{:?}",
                view.skills
                    .iter()
                    .map(|skill| skill.name.as_str())
                    .collect::<Vec<_>>()
            )
        });
    assert_eq!(probe.scope, "project");
    assert_eq!(probe.origin, "project");
    assert_eq!(probe.description, "typed catalog probe");
    assert!(probe.path.ends_with("SKILL.md"));

    let missing_id = super::config_account::handle_config(
        &backend,
        &context,
        ConfigRequest::UpsertProviderModel {
            provider_id: "probe".to_string(),
            model: JsonText::new(serde_json::json!({ "displayName": "no id" }).to_string()),
            expected_revision: 0,
        },
    )
    .await
    .expect_err("缺 id 必须拒绝");
    assert_eq!(missing_id.code, ErrorCode::BadRequest);
    assert!(
        missing_id.message.contains("ModelDef requires id"),
        "实际错误：{}",
        missing_id.message
    );

    let bad_field = super::config_account::handle_config(
        &backend,
        &context,
        ConfigRequest::UpsertProviderModel {
            provider_id: "probe".to_string(),
            model: JsonText::new(
                serde_json::json!({ "id": "m1", "max_output_tokens": "not-a-number" }).to_string(),
            ),
            expected_revision: 0,
        },
    )
    .await
    .expect_err("非法 ModelDef 字段必须拒绝");
    assert_eq!(bad_field.code, ErrorCode::BadRequest);
    assert!(
        bad_field.message.contains("invalid provider model"),
        "实际错误：{}",
        bad_field.message
    );
}

#[tokio::test]
async fn archive_and_unarchive_persist_to_sqlite_and_filter_session_list() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    let session_raw = "01JARCHIVEV3SESSION0000000";
    insert_session(&service, session_raw, "archive target", &cwd);
    let session_id = SessionId::new(session_raw).expect("valid session id");

    let (backend, state) = typed_service_backend(&service).await;
    let context = typed_owner_context(&state);

    let archived = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::Archive {
            session_id: session_id.clone(),
        },
    )
    .await
    .expect("session.archive");
    assert!(matches!(archived, SessionResponse::Summary(_)));

    let row_after_archive = service
        .owners()
        .db()
        .read_blocking({
            let id = session_raw.to_string();
            move |conn| qaqh_session::db::sessions::session_row(conn, &id)
        })
        .expect("read row after archive")
        .expect("session row exists");
    assert!(
        row_after_archive.archived,
        "archive_session must persist archived=true in SQLite"
    );

    let SessionResponse::Sessions(active_list) = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::List {
            include_archived: false,
        },
    )
    .await
    .expect("session.list active") else {
        panic!("expected Sessions response");
    };
    assert!(
        !active_list.iter().any(|s| s.session_id == session_id),
        "archived session must be hidden when include_archived=false"
    );
    let SessionResponse::Sessions(all_list) = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::List {
            include_archived: true,
        },
    )
    .await
    .expect("session.list all") else {
        panic!("expected Sessions response");
    };
    let entry = all_list
        .iter()
        .find(|s| s.session_id == session_id)
        .expect("archived session must remain visible when include_archived=true");
    assert!(entry.archived);

    match super::session::handle_session(
        &backend,
        &context,
        SessionRequest::Unarchive {
            session_id: session_id.clone(),
        },
    )
    .await
    {
        Ok(SessionResponse::Summary(_)) => {}
        Err(err)
            if err.code == ErrorCode::Internal
                && err
                    .message
                    .contains("requires a provider and model selection") => {}
        other => panic!("unexpected unarchive outcome: {other:?}"),
    }

    let row_after_unarchive = service
        .owners()
        .db()
        .read_blocking({
            let id = session_raw.to_string();
            move |conn| qaqh_session::db::sessions::session_row(conn, &id)
        })
        .expect("read row after unarchive")
        .expect("session row exists");
    assert!(
        !row_after_unarchive.archived,
        "unarchive_session must persist archived=false in SQLite"
    );

    let SessionResponse::Sessions(restored_list) = super::session::handle_session(
        &backend,
        &context,
        SessionRequest::List {
            include_archived: false,
        },
    )
    .await
    .expect("session.list restored") else {
        panic!("expected Sessions response");
    };
    let restored = restored_list
        .iter()
        .find(|s| s.session_id == session_id)
        .expect("unarchived session must reappear when include_archived=false");
    assert!(!restored.archived);

    let err = service
        .archive_session("01JNONEXISTENT000000000000", None)
        .await
        .expect_err("archive_session on missing session must fail closed");
    assert!(!err.is_empty());
}

#[tokio::test]
async fn deleted_session_delivers_session_removed_under_50ms_without_polling() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    let session_raw = "01JP70DELETEDSESSION00000";
    insert_session(&service, session_raw, "delete me", &cwd);

    let hub = Arc::new(RingingHub::with_database(
        "p7-0-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "p7-0-test".to_string(),
        server_instance_id: "p7-0-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config, os_user);
    let backend = RealBackend::new(
        service.clone(),
        Arc::clone(&state),
        Arc::clone(&hub),
        Arc::new(Mutex::new(PairingTable::new())),
        Arc::clone(&devices),
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("real backend");

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept client");
        crate::v3_server::V3Server::with_backend(transport, state, backend)
            .serve()
            .await
    });

    let client = V3Client::connect_local(
        temp.path(),
        Some("p7-0-test"),
        "dev",
        "p7-0-client",
        false,
    )
    .await
    .expect("connect_local");

    let session_id = SessionId::new(session_raw).expect("valid session id");
    let mut events = client
        .attach_session(&session_id, 0)
        .await
        .expect("attach_session");

    let started = std::time::Instant::now();
    service
        .delete_session(session_raw)
        .await
        .expect("delete_session");
    let frame = tokio::time::timeout(Duration::from_millis(50), events.next_frame())
        .await
        .expect("SessionRemoved must reach the subscriber within 50ms without SQLite polling")
        .expect("session event frame");
    assert!(
        matches!(&frame.event, SessionEvent::SessionRemoved { session_id: got } if got == &session_id),
        "unexpected terminal event: {:?}",
        frame.event
    );
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "SessionRemoved took {:?}",
        started.elapsed()
    );

    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

async fn setup_real_v3_harness(
    session_raw: &str,
) -> (
    tempfile::TempDir,
    QaqhService,
    V3Client<qaqh_transport::YamuxTransport>,
    tokio::task::JoinHandle<Result<(), crate::v3_server::error::ServerError>>,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let cwd = temp.path().to_string_lossy().into_owned();
    insert_session(&service, session_raw, "stream test", &cwd);

    let hub = Arc::new(RingingHub::with_database(
        "stream-test-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "p7-0-stream-test".to_string(),
        server_instance_id: "p7-0-stream-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config, os_user);
    let backend = RealBackend::new(
        service.clone(),
        Arc::clone(&state),
        Arc::clone(&hub),
        Arc::new(Mutex::new(PairingTable::new())),
        Arc::clone(&devices),
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("real backend");

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept client");
        crate::v3_server::V3Server::with_backend(transport, state, backend)
            .serve()
            .await
    });

    let client = V3Client::connect_local(
        temp.path(),
        Some("p7-0-stream-test"),
        "dev",
        "p7-0-stream-client",
        false,
    )
    .await
    .expect("connect_local");

    (temp, service, client, server)
}

#[tokio::test]
async fn real_backend_resume_with_since_seq_and_snapshot_window_do_not_drop_frames() {
    let session_raw = "01JP70RESUMESEQ00000000000";
    let (temp, service, client, server) = setup_real_v3_harness(session_raw).await;
    let session_id = SessionId::new(session_raw).expect("valid session id");
    let owner = service.owners().get_or_create(session_raw);

    for label in ["one", "two", "three"] {
        owner.publish(SessionEvent::SessionMetaChanged {
            session_id: session_id.clone(),
            title: Some(label.into()),
        });
    }
    owner.flush().await.expect("flush initial events");
    assert_eq!(owner.current_seq(), 3);

    let snapshot = match client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 10,
            tail_turns: 5,
        }))
        .await
        .expect("snapshot")
    {
        ControlResponse::Session(SessionResponse::Snapshot(snapshot)) => snapshot,
        other => panic!("unexpected snapshot: {other:?}"),
    };
    assert_eq!(snapshot.seq, 3);

    owner.publish(SessionEvent::SessionMetaChanged {
        session_id: session_id.clone(),
        title: Some("between-snapshot-and-attach".into()),
    });
    owner.flush().await.expect("flush gap-window event");
    assert_eq!(owner.current_seq(), 4);

    let mut since_snapshot = client
        .attach_session(&session_id, snapshot.seq)
        .await
        .expect("attach at snapshot.seq");
    assert_eq!(since_snapshot.attach().seq, 4);
    let missed_frame = tokio::time::timeout(Duration::from_secs(2), since_snapshot.next_frame())
        .await
        .expect("frame 4 timeout")
        .expect("frame 4");
    assert_eq!(missed_frame.meta.seq, 4);
    assert!(matches!(
        &missed_frame.event,
        SessionEvent::SessionMetaChanged { title: Some(t), .. } if t == "between-snapshot-and-attach"
    ));

    let mut from_zero = client
        .attach_session(&session_id, 0)
        .await
        .expect("attach from 0");
    assert_eq!(from_zero.attach().seq, 4);
    let mut seqs = Vec::new();
    for _ in 0..4 {
        let frame = tokio::time::timeout(Duration::from_secs(2), from_zero.next_frame())
            .await
            .expect("replay from 0 timeout")
            .expect("replay frame");
        seqs.push(frame.meta.seq);
    }
    assert_eq!(seqs, vec![1, 2, 3, 4]);

    let mut at_head = client
        .attach_session(&session_id, 4)
        .await
        .expect("attach at current head 4");
    assert_eq!(at_head.attach().seq, 4);
    owner.publish(SessionEvent::SessionMetaChanged {
        session_id: session_id.clone(),
        title: Some("after-head".into()),
    });
    owner.flush().await.expect("flush live event 5");
    let frame5 = tokio::time::timeout(Duration::from_secs(2), at_head.next_frame())
        .await
        .expect("frame 5 timeout")
        .expect("frame 5");
    assert_eq!(frame5.meta.seq, 5);
    assert!(matches!(
        &frame5.event,
        SessionEvent::SessionMetaChanged { title: Some(t), .. } if t == "after-head"
    ));

    drop(since_snapshot);
    drop(from_zero);
    drop(at_head);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

#[tokio::test]
async fn real_backend_post_attach_lag_emits_resync_without_second_stream_attach() {
    let session_raw = "01JP70LAGRESYNC00000000000";
    let (temp, service, client, server) = setup_real_v3_harness(session_raw).await;
    let session_id = SessionId::new(session_raw).expect("valid session id");
    let owner = service.owners().get_or_create(session_raw);

    let mut events = client
        .attach_session(&session_id, 0)
        .await
        .expect("attach_session");
    assert_eq!(events.attach().seq, 0);

    for _ in 0..3200 {
        owner.publish_now(SessionEvent::CatalogChanged {
            session_id: session_id.clone(),
        });
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_resync = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(2), events.next_frame()).await {
            Ok(Ok(frame)) => {
                if matches!(
                    frame.event,
                    SessionEvent::ResyncRequired {
                        reason: qaqh_protocol::ResyncReason::CursorGap,
                        ..
                    }
                ) {
                    saw_resync = true;
                    break;
                }
            }
            Ok(Err(error)) => {
                panic!("post-attach lag must deliver ResyncRequired cleanly, not frame error: {error}");
            }
            Err(_) => break,
        }
    }
    assert!(saw_resync, "post-attach lag must deliver ResyncRequired");

    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}
