use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_client::v3::V3Client;
use qaqh_protocol::{GoalStatus, SessionId};
use crate::ringing_state::{DeviceRegistry, PendingCommandStore, pairing::PairingTable};
use qaqh_session::RingingHub;
use qaqh_protocol::{
    ClientKind, ControlRequest, ControlResponse, ErrorCode, FsRequest, PairingRequest,
    PairingResponse, SessionEvent, SessionRequest, SessionResponse, ShellRequest, SystemRequest,
    SystemResponse, WorkspaceRequest,
};
use qaqh_engine::QaqhService;
use qaqh_transport::bind_local_ipc;
use tokio::sync::watch;

use super::RealBackend;
use crate::v3_server::facade::CallContext;
use crate::v3_server::identity::{ConnectionIdentity, Scope};
use crate::v3_server::state::{ServerConfig, ServerState};

#[tokio::test]
async fn real_service_sqlite_uds_and_client_share_one_v3_backend() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let session_id = "01JREALV3SESSION0000000000";
    let cwd = temp.path().to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_id.to_string(),
                    parent_session_id: None,
                    title: "real backend".to_string(),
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

    let hub = Arc::new(RingingHub::with_database(
        "test-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "real-backend-test".to_string(),
        server_instance_id: "real-backend-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config.clone(), os_user.clone());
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

    let persisted_id = SessionId::new(session_id).expect("valid session id");
    let runtime = backend
        .ensure_session_runtime(&persisted_id)
        .await
        .expect("session runtime lookup")
        .expect("session runtime");
    let device_key = "device:test".to_string();
    runtime.allow_device(&device_key);
    let (_revoked, revoked_rx) = watch::channel(false);
    let (blob_pushes, _blob_rx) = tokio::sync::mpsc::unbounded_channel();
    let device_context = CallContext {
        identity: Arc::new(ConnectionIdentity {
            device: device_key,
            device_id: "test-device".into(),
            scope: Scope::Device,
            client_instance_id: "test-instance".into(),
            revoked: revoked_rx,
        }),
        blob_pushes,
        attached_sessions: Arc::new(Mutex::new(BTreeSet::new())),
    };
    let write_error = super::fs::handle(
        &backend,
        &device_context,
        FsRequest::Write {
            session_id: persisted_id.clone(),
            path: "forbidden.txt".into(),
            bytes: bytes::Bytes::from_static(b"forbidden"),
        },
    )
    .await
    .expect_err("paired devices must not write session files");
    assert_eq!(write_error.code, ErrorCode::PermissionDenied);
    let list_error = super::workspace::handle(&backend, &device_context, WorkspaceRequest::List)
        .await
        .expect_err("paired devices must not enumerate owner workspaces");
    assert_eq!(list_error.code, ErrorCode::PermissionDenied);

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server_backend = backend.clone();
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept local client");
        crate::v3_server::V3Server::with_backend(transport, state, server_backend)
            .serve()
            .await
    });

    let client = V3Client::connect_local(
        temp.path(),
        Some("real-backend-test"),
        "dev",
        "real-backend-client",
        false,
    )
    .await
    .expect("connect through real UDS");
    let health = client
        .call(ControlRequest::System(SystemRequest::Health))
        .await
        .expect("health");
    assert!(matches!(
        health,
        ControlResponse::System(SystemResponse::Health { .. })
    ));
    let goal_request = ControlRequest::Session(SessionRequest::SetGoal {
        session_id: SessionId::new(session_id).expect("valid session id"),
        objective: "idempotent write replay".to_string(),
        status: Some(GoalStatus::Paused),
        token_budget: Some(64),
    });
    let first_goal = client
        .call_idempotent("same-goal", goal_request.clone())
        .await
        .expect("first write command");
    client
        .call(ControlRequest::Session(SessionRequest::Attach {
            session_id: SessionId::new(session_id).expect("valid session id"),
            since_seq: 0,
        }))
        .await
        .expect("attach real session");
    let attached_session_id = SessionId::new(session_id).expect("valid session id");
    let mut events = client
        .attach_session(&attached_session_id, 0)
        .await
        .expect("subscribe to projected owner events");
    client
        .call(ControlRequest::Session(SessionRequest::SetGoal {
            session_id: attached_session_id.clone(),
            objective: "verify real owner projection".into(),
            status: Some(GoalStatus::Paused),
            token_budget: Some(128),
        }))
        .await
        .expect("set goal through real service");
    let goal = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let frame = events.next_frame().await.expect("projected event frame");
            if let SessionEvent::GoalUpdated {
                goal: Some(goal), ..
            } = frame.event
            {
                if goal.objective == "verify real owner projection" {
                    break goal;
                }
            }
        }
    })
    .await
    .expect("owner event must reach the V3 bus");
    assert_eq!(goal.objective, "verify real owner projection");
    assert_eq!(goal.token_budget, Some(128));
    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    drop(backend);

    let restarted_state = ServerState::new(config, os_user);
    let restarted_backend = RealBackend::new(
        service.clone(),
        Arc::clone(&restarted_state),
        Arc::clone(&hub),
        Arc::new(Mutex::new(PairingTable::new())),
        Arc::clone(&devices),
        watch::channel(false).0,
        Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
            service.owners().db(),
        )))),
    )
    .await
    .expect("restarted real backend");
    let mut restarted_listener = bind_local_ipc(&socket).await.expect("rebind UDS");
    let restarted_server_backend = restarted_backend.clone();
    let restarted_server = tokio::spawn(async move {
        let transport = restarted_listener
            .accept()
            .await
            .expect("accept restarted local client");
        crate::v3_server::V3Server::with_backend(
            transport,
            restarted_state,
            restarted_server_backend,
        )
        .serve()
        .await
    });

    let restarted_client = V3Client::connect_local(
        temp.path(),
        Some("real-backend-test"),
        "dev",
        "real-backend-client",
        false,
    )
    .await
    .expect("reconnect through real UDS");
    let goal_replay = restarted_client
        .call_idempotent("same-goal", goal_request)
        .await
        .expect("durable replay after backend restart");
    assert_eq!(first_goal, goal_replay);

    let sessions = restarted_client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("list real sessions");
    match sessions {
        ControlResponse::Session(SessionResponse::Sessions(sessions)) => {
            assert!(sessions.iter().any(|session| {
                session.session_id == SessionId::new(session_id).expect("valid id")
            }));
        }
        other => panic!("unexpected session response: {other:?}"),
    }

    let invite_request = ControlRequest::Pairing(PairingRequest::CreateInvite {
        ttl_ms: crate::ringing_state::pairing::DEFAULT_PAIRING_TOKEN_TTL_MS,
    });
    let invite = restarted_client
        .call_idempotent("pairing-invite", invite_request.clone())
        .await
        .expect("create pairing invite");
    let invite_replay = restarted_client
        .call_idempotent("pairing-invite", invite_request)
        .await
        .expect("in-memory invite replay");
    assert_eq!(invite, invite_replay);
    let ControlResponse::Pairing(PairingResponse::Invite { code, .. }) = invite else {
        panic!("unexpected invite response: {invite:?}");
    };
    let redeem = ControlRequest::Pairing(PairingRequest::Redeem {
        code: code.clone(),
        client_kind: ClientKind::Mobile,
    });
    let redeemed = restarted_client
        .call_idempotent("one-time-pairing", redeem.clone())
        .await
        .expect("redeem pairing invite");
    let ControlResponse::Pairing(PairingResponse::Redeemed { token, .. }) = redeemed else {
        panic!("unexpected redeemed response: {redeemed:?}");
    };
    let db = service.owners().db().clone();
    let stored = db
        .read_blocking(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT fingerprint, sync_result_json FROM command_receipts",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, rusqlite::Error>(rows)
        })
        .expect("inspect receipt storage");
    for secret in [token.as_bytes(), code.as_bytes()] {
        for (fingerprint, reply) in &stored {
            assert!(
                !fingerprint.as_bytes().windows(secret.len()).any(|w| w == secret),
                "回执指纹不得携带配对密钥明文"
            );
            let reply = reply.as_deref().unwrap_or_default();
            assert!(
                !reply.windows(secret.len()).any(|w| w == secret),
                "终态回执字节不得携带配对密钥明文"
            );
        }
    }
    let replay = restarted_client
        .call_idempotent("one-time-pairing", redeem)
        .await
        .expect_err("one-time pairing secrets must not be replayed");
    assert_eq!(replay.code(), Some(ErrorCode::Unavailable));

    drop(restarted_client);
    restarted_server
        .await
        .expect("restarted server task")
        .expect("restarted server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

#[tokio::test]
async fn v3_bridge_streams_deliver_tool_artifact_view_and_failure_view_end_to_end() {
    use qaqh_protocol::ContentRef;
    use qaqh_protocol::{ToolArtifactView, ToolCallStatus, ToolFailureView};
    use qaqh_session::owner::ToolSettlement;
    use qaqh_tool_core::v2::{
        ContentRef2, ErrorDetail, ErrorStage, ToolArtifact, ToolErrorCode, ToolFailure,
        project_v3_failure, project_v3_view,
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let session_id = "01jp54toolview00000000000000";
    let cwd = temp.path().to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_id.to_string(),
                    parent_session_id: None,
                    title: "p5-4 red test".to_string(),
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

    let hub = Arc::new(RingingHub::with_database(
        "test-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "p54-red-test".to_string(),
        server_instance_id: "p54-red-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config.clone(), os_user);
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
    let persisted_id = SessionId::new(session_id).expect("valid session id");

    let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
    let server_backend = backend.clone();
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept local client");
        crate::v3_server::V3Server::with_backend(transport, state, server_backend)
            .serve()
            .await
    });
    let client = V3Client::connect_local(
        temp.path(),
        Some("p54-red-test"),
        "dev",
        "p54-red-client",
        false,
    )
    .await
    .expect("connect through real UDS");

    let mut events = client
        .attach_session(&persisted_id, 0)
        .await
        .expect("subscribe to session events");

    let owner = service.owners().get_or_create(session_id);
    owner
        .start_turn("turn-p54-view", None)
        .await
        .expect("start turn");

    let artifact = ToolArtifact::FileRead {
        path: "src/main.rs".to_string(),
        content: ContentRef2::Inline {
            text: "fn main() {}\n".to_string(),
        },
        line_count: Some(1),
    };
    let view = match project_v3_view(&artifact) {
        qaqh_tool_core::v2::V3ToolView::FileRead {
            path,
            content,
            line_count,
        } => {
            let ContentRef2::Inline { text } = content else {
                panic!("file-read artifact must stay inline");
            };
            ToolArtifactView::FileRead {
                path,
                content: ContentRef::Inline { text },
                line_count,
            }
        }
        other => panic!("unexpected projected view: {other:?}"),
    };
    let run_ok = owner.lifecycle().started(
        "call-p54-ok",
        "read",
        Some(r#"{"path":"src/main.rs"}"#.to_string()),
    );
    owner.lifecycle().finished(
        run_ok,
        ToolSettlement {
            call_id: "call-p54-ok".to_string(),
            tool_name: "read".to_string(),
            args_json: Some(r#"{"path":"src/main.rs"}"#.to_string()),
            status: "succeeded",
            output_text: Some("fn main() {}\n".to_string()),
            output_truncated: false,
            diff_text: None,
            metrics: None,
            code_delta: None,
            effects: Vec::new(),
            view: Some(view.clone()),
            failure: None,
            exec_session_id: None,
            interaction_id: None,
        },
    );

    let leaking = ToolFailure::new(
        ErrorStage::Policy,
        ToolErrorCode::policy_denied(),
        ErrorDetail::PolicyDenied {
            reason: "path not allowlisted".to_string(),
        },
    )
    .with_hint("add the path to the allowlist")
    .with_cause("INTERNAL_SECRET");
    let card = project_v3_failure(&leaking);
    let failure_view = ToolFailureView {
        stage: card.stage,
        code: card.code,
        retryable: card.retryable,
        summary: card.summary,
        recovery_hint: card.recovery_hint,
    };
    assert!(
        !failure_view.summary.contains("INTERNAL_SECRET"),
        "脱敏摘要不得携带内部原因链: {}",
        failure_view.summary
    );
    let run_bad = owner.lifecycle().started("call-p54-bad", "read", None);
    owner.lifecycle().finished(
        run_bad,
        ToolSettlement {
            call_id: "call-p54-bad".to_string(),
            tool_name: "read".to_string(),
            args_json: None,
            status: "failed",
            output_text: None,
            output_truncated: false,
            diff_text: None,
            metrics: None,
            code_delta: None,
            effects: Vec::new(),
            view: None,
            failure: Some(failure_view.clone()),
            exec_session_id: None,
            interaction_id: None,
        },
    );
    owner.flush().await.expect("flush owner queue");

    let mut ok_view: Option<ToolArtifactView> = None;
    let mut bad_failure: Option<ToolFailureView> = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = events.next_frame().await.expect("session event frame");
            let SessionEvent::ToolCallUpdated { call, .. } = frame.event else {
                continue;
            };
            match call.tool_call_id.as_str() {

                "call-p54-ok" if call.status == ToolCallStatus::Succeeded => {
                    assert!(call.failure.is_none(), "成功卡不得携带失败卡");
                    ok_view = call.view;
                }
                "call-p54-bad" if call.status == ToolCallStatus::Failed => {
                    assert!(call.view.is_none(), "失败卡不得携带产物视图");
                    bad_failure = call.failure;
                }
                _ => {}
            }
            if ok_view.is_some() && bad_failure.is_some() {
                break;
            }
        }
    })
    .await
    .expect("两张工具卡都必须到达 SessionEvents 订阅端");
    assert_eq!(ok_view, Some(view), "产物视图必须原样直达(流不改写)");
    let bad = bad_failure.expect("failure view present");
    assert_eq!(bad, failure_view, "失败卡必须原样直达(流不改写)");
    assert!(
        !bad.summary.contains("INTERNAL_SECRET"),
        "订阅端失败卡脱敏: {}",
        bad.summary
    );

    drop(events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    drop(backend);
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

/// 宪法 #12 红→绿反证（Slice 1+2）：
/// 1. 只读查询绝不写 `command_receipts`（零 SQLite 读写）；
/// 2. 写命令直返权威 `SessionResponse::Summary` 并落 1 条 durable 回执；
/// 3. 标题写口经 `StreamKind::DaemonEvents` 在 500ms 内实时推达（零轮询）。
#[tokio::test]
async fn readonly_queries_skip_receipts_and_daemon_events_push_write_results() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let session_raw = "01JDAEMONEVENTSV30000000";
    let cwd = temp.path().to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_raw.to_string(),
                    parent_session_id: None,
                    title: "before".to_string(),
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

    let hub = Arc::new(RingingHub::with_database(
        "daemon-events-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "daemon-events-test".to_string(),
        server_instance_id: "daemon-events-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
    let socket = super::local_ipc_path(temp.path());
    let endpoint =
        crate::v3_server::endpoint::local_ipc_endpoint(&config, socket.to_string_lossy());
    crate::v3_server::endpoint::publish(temp.path(), &endpoint).expect("publish endpoint");

    let state = ServerState::new(config.clone(), os_user.clone());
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
    let server_backend = backend.clone();
    let server = tokio::spawn(async move {
        let transport = listener.accept().await.expect("accept local client");
        crate::v3_server::V3Server::with_backend(transport, state, server_backend)
            .serve()
            .await
    });
    let client = V3Client::connect_local(
        temp.path(),
        Some("daemon-events-test"),
        "dev",
        "daemon-events-client",
        false,
    )
    .await
    .expect("connect through real UDS");
    let mut daemon_events = client
        .attach_daemon_events()
        .await
        .expect("attach daemon events");
    assert_eq!(
        daemon_events.attach().stream,
        qaqh_protocol::StreamKind::DaemonEvents
    );

    client
        .call(ControlRequest::System(SystemRequest::Health))
        .await
        .expect("health");
    client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("session list");
    let receipts_after_reads: i64 = service
        .owners()
        .db()
        .read_blocking(|conn| conn.query_row("SELECT COUNT(*) FROM command_receipts", [], |row| row.get(0)))
        .expect("count receipts");
    assert_eq!(
        receipts_after_reads, 0,
        "只读查询必须零 command_receipts 落盘（HTTP 时代无差别幂等回执必须消失）"
    );

    let session_id = SessionId::new(session_raw).expect("valid session id");
    let renamed = client
        .call_idempotent(
            "rename-daemon-event",
            ControlRequest::Session(SessionRequest::Rename {
                session_id: session_id.clone(),
                title: "事件推送标题".to_string(),
            }),
        )
        .await
        .expect("rename");
    let ControlResponse::Session(SessionResponse::Summary(summary)) = renamed else {
        panic!("写口必须直返权威摘要：{renamed:?}");
    };
    assert_eq!(summary.title.as_deref(), Some("事件推送标题"));

    let pushed = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let frame = daemon_events.next_frame().await.expect("daemon event frame");
            if let qaqh_protocol::DaemonEvent::SessionUpserted { session } = frame.event
                && session.session_id == session_id
                && session.title.as_deref() == Some("事件推送标题")
            {
                break;
            }
        }
    })
    .await;
    assert!(pushed.is_ok(), "DaemonEvents 必须在 500ms 内推送标题变更");

    let receipts_after_write: i64 = service
        .owners()
        .db()
        .read_blocking(|conn| conn.query_row("SELECT COUNT(*) FROM command_receipts", [], |row| row.get(0)))
        .expect("count receipts");
    assert_eq!(receipts_after_write, 1, "写命令必须落且只落一条 durable 幂等回执");

    drop(daemon_events);
    drop(client);
    server.await.expect("server task").expect("server loop");
    crate::v3_server::endpoint::retire(temp.path()).expect("retire endpoint");
}

/// 宪法 #12 红→绿：连续两次 PatchSettings（按最新修订号）都必须直返权威 Summary，
/// 两次修订号单调递增且各自落一条 durable 回执（前端 settings_pending 不会死锁）。
#[tokio::test]
async fn consecutive_patch_settings_each_return_authoritative_summary() {
    use qaqh_protocol::{SessionSettingsPatch, SessionSummary, ToolsSettingPatch};

    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let session_raw = "01JPATCHSETTINGSV3000000";
    let cwd = temp.path().to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_raw.to_string(),
                    parent_session_id: None,
                    title: "patch settings".to_string(),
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

    let hub = Arc::new(RingingHub::with_database(
        "patch-settings-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let state = crate::v3_server::harness::state();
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
    let session_id = SessionId::new(session_raw).expect("valid session id");
    backend
        .ensure_session_runtime(&session_id)
        .await
        .expect("session runtime lookup")
        .expect("session runtime");

    let (client_transport, server_transport) =
        qaqh_transport::duplex::duplex_pair_with_buffer(qaqh_transport::MuxConfig::default(), 256 * 1024);
    let server_state = Arc::clone(&state);
    let server_backend = backend.clone();
    let server = tokio::spawn(async move {
        crate::v3_server::V3Server::with_backend(server_transport, server_state, server_backend)
            .serve()
            .await
    });
    let client = V3Client::connect(
        client_transport,
        crate::v3_server::harness::owner_hello("patch-settings-owner"),
    )
    .await
    .expect("connect");

    let listed = client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("session list");
    let ControlResponse::Session(SessionResponse::Sessions(summaries)) = listed else {
        panic!("会话列表回执形状不符：{listed:?}");
    };
    let initial = summaries
        .iter()
        .find(|summary: &&SessionSummary| summary.session_id == session_id)
        .expect("fresh session summary")
        .settings_revision;

    let first = client
        .call_idempotent(
            "patch-settings-1",
            ControlRequest::Session(SessionRequest::PatchSettings {
                session_id: session_id.clone(),
                patch: SessionSettingsPatch {
                    tools: Some(ToolsSettingPatch::Standard),
                    ..Default::default()
                },
                expected_revision: initial,
            }),
        )
        .await
        .expect("第一次 PatchSettings 必须成功");
    let ControlResponse::Session(SessionResponse::Summary(first_summary)) = first else {
        panic!("PatchSettings 必须直返权威 Summary，收到 {first:?}");
    };
    assert!(
        first_summary.settings_revision > initial,
        "首次改设置必须推进权威修订号：{} -> {}",
        initial,
        first_summary.settings_revision
    );

    let second = client
        .call_idempotent(
            "patch-settings-2",
            ControlRequest::Session(SessionRequest::PatchSettings {
                session_id: session_id.clone(),
                patch: SessionSettingsPatch {
                    tools: Some(ToolsSettingPatch::Ptc),
                    ..Default::default()
                },
                expected_revision: first_summary.settings_revision,
            }),
        )
        .await
        .expect("第二次 PatchSettings（新修订号）必须成功，不得卡在旧修订");
    let ControlResponse::Session(SessionResponse::Summary(second_summary)) = second else {
        panic!("连续第二次 PatchSettings 必须继续直返权威 Summary，收到 {second:?}");
    };
    assert!(
        second_summary.settings_revision > first_summary.settings_revision,
        "连续改设置必须继续推进权威修订号：{} -> {}",
        first_summary.settings_revision,
        second_summary.settings_revision
    );

    let receipts: i64 = service
        .owners()
        .db()
        .read_blocking(|conn| conn.query_row("SELECT COUNT(*) FROM command_receipts", [], |row| row.get(0)))
        .expect("count receipts");
    assert_eq!(receipts, 2, "两次写命令各落且只落一条 durable 回执");

    drop(client);
    server.await.expect("server task").expect("server loop");
}

/// 宪法 #12 红→绿：DaemonEvents 按连接身份过滤——配对设备只收到自己可访问会话的事件，
/// 永远收不到未授权会话与管理面（配置/工作区/Providers/MCP）事件；Owner 全量可见。
#[tokio::test]
async fn daemon_events_are_scoped_to_device_authorized_sessions() {
    use qaqh_client::v3::DaemonEventsStream;
    use qaqh_protocol::{DaemonEvent, DaemonEventFrame, JsonText, StreamKind};
    use tokio::io::AsyncRead;

    async fn wait_for<S>(
        stream: &mut DaemonEventsStream<S>,
        label: &str,
        predicate: impl Fn(&DaemonEvent) -> bool,
    ) -> DaemonEventFrame
    where
        S: AsyncRead + Unpin,
    {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let frame = stream.next_frame().await.expect("daemon event frame");
                if predicate(&frame.event) {
                    return frame;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("2s 内未等到 {label}"))
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let allowed_raw = "01JDEVICESCOPEALLOWED000";
    let denied_raw = "01JDEVICESCOPEDENIED0000";
    let cwd = temp.path().to_string_lossy().into_owned();
    for raw in [allowed_raw, denied_raw] {
        let cwd = cwd.clone();
        service
            .owners()
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::sessions::create_session(
                    conn,
                    &qaqh_session::db::sessions::NewSession {
                        session_id: raw.to_string(),
                        parent_session_id: None,
                        title: format!("seed-{raw}"),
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

    let hub = Arc::new(RingingHub::with_database(
        "device-scope-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let state = crate::v3_server::harness::state();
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

    let allowed_id = SessionId::new(allowed_raw).expect("allowed id");
    let denied_id = SessionId::new(denied_raw).expect("denied id");
    let allowed_runtime = backend
        .ensure_session_runtime(&allowed_id)
        .await
        .expect("allowed runtime lookup")
        .expect("allowed runtime");
    allowed_runtime.allow_device(&crate::v3_server::harness::paired_device());
    backend
        .ensure_session_runtime(&denied_id)
        .await
        .expect("denied runtime lookup")
        .expect("denied runtime");

    let (owner_transport, owner_server_transport) =
        qaqh_transport::duplex::duplex_pair_with_buffer(qaqh_transport::MuxConfig::default(), 256 * 1024);
    let (device_transport, device_server_transport) =
        qaqh_transport::duplex::duplex_pair_with_buffer(qaqh_transport::MuxConfig::default(), 256 * 1024);
    let owner_state = Arc::clone(&state);
    let owner_backend = backend.clone();
    let owner_server = tokio::spawn(async move {
        crate::v3_server::V3Server::with_backend(owner_server_transport, owner_state, owner_backend)
            .serve()
            .await
    });
    let device_state = Arc::clone(&state);
    let device_backend = backend.clone();
    let device_server = tokio::spawn(async move {
        crate::v3_server::V3Server::with_backend(device_server_transport, device_state, device_backend)
            .serve()
            .await
    });
    let owner = V3Client::connect(
        owner_transport,
        crate::v3_server::harness::owner_hello("device-scope-owner"),
    )
    .await
    .expect("owner connect");
    let device = V3Client::connect(
        device_transport,
        crate::v3_server::harness::device_hello("device-scope-device"),
    )
    .await
    .expect("device connect");
    let mut owner_events = owner.attach_daemon_events().await.expect("owner daemon events");
    let mut device_events = device.attach_daemon_events().await.expect("device daemon events");
    assert_eq!(owner_events.attach().stream, StreamKind::DaemonEvents);
    assert_eq!(device_events.attach().stream, StreamKind::DaemonEvents);

    let is_upsert = |session_id: &SessionId, title: &'static str| {
        let session_id = session_id.clone();
        move |event: &DaemonEvent| {
            matches!(
                event,
                DaemonEvent::SessionUpserted { session }
                    if session.session_id == session_id && session.title.as_deref() == Some(title)
            )
        }
    };

    // 1) 已授权会话：Owner 与设备都必须收到（同时证明设备订阅已激活）。
    owner
        .call_idempotent(
            "scope-rename-allowed",
            ControlRequest::Session(SessionRequest::Rename {
                session_id: allowed_id.clone(),
                title: "设备可见标题".to_string(),
            }),
        )
        .await
        .expect("rename allowed");
    wait_for(&mut owner_events, "owner 已授权会话 upsert", is_upsert(&allowed_id, "设备可见标题")).await;
    wait_for(&mut device_events, "device 已授权会话 upsert", is_upsert(&allowed_id, "设备可见标题")).await;

    // 2) 未授权会话：只有 Owner 收到，设备不得收到。
    owner
        .call_idempotent(
            "scope-rename-denied",
            ControlRequest::Session(SessionRequest::Rename {
                session_id: denied_id.clone(),
                title: "主设备私有标题".to_string(),
            }),
        )
        .await
        .expect("rename denied");
    wait_for(&mut owner_events, "owner 未授权会话 upsert", is_upsert(&denied_id, "主设备私有标题")).await;

    // 3) 管理面事件（ConfigChanged）：只有 Owner 收到，设备不得收到。
    owner
        .call_idempotent(
            "scope-config-patch",
            ControlRequest::Config(qaqh_protocol::ConfigRequest::PatchFull {
                patch: JsonText::new("{}"),
            }),
        )
        .await
        .expect("config patch");
    wait_for(&mut owner_events, "owner ConfigChanged", |event| {
        matches!(event, DaemonEvent::ConfigChanged)
    })
    .await;

    // 设备端：接下来 400ms 内收到的每一帧都只能是已授权会话的事件。
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, device_events.next_frame()).await {
            Ok(Ok(frame)) => match &frame.event {
                DaemonEvent::SessionUpserted { session } => assert_eq!(
                    session.session_id, allowed_id,
                    "设备不得收到未授权会话的 upsert：{frame:?}"
                ),
                other => panic!("设备不得收到管理面/未授权事件：{other:?}"),
            },
            Ok(Err(error)) => panic!("设备事件流不得中途断开：{error:?}"),
            Err(_) => break,
        }
    }

    drop(device_events);
    drop(owner_events);
    drop(device);
    drop(owner);
    device_server.await.expect("device server task").expect("device server loop");
    owner_server.await.expect("owner server task").expect("owner server loop");
}

#[tokio::test]
async fn paired_device_cannot_open_a_host_pty_shell() {
    // C-07（v27.0.1）：宿主 PTY 属主设备管理面能力；Scope::Device（含被降级
    // 合并的 View/Interact）即使能访问会话，也不得拉起继承 daemon 全量环境
    // 变量的无沙箱 PTY。
    let temp = tempfile::tempdir().expect("tempdir");
    let service = QaqhService::init(temp.path().to_path_buf());
    let session_id = "01JSHELLSCOPE000000000000";
    let cwd = temp.path().to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_id.to_string(),
                    parent_session_id: None,
                    title: "shell scope".to_string(),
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

    let hub = Arc::new(RingingHub::with_database(
        "test-epoch",
        Arc::clone(service.owners().db()),
    ));
    let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
    let config = ServerConfig {
        build_id: "shell-scope-test".to_string(),
        server_instance_id: "shell-scope-instance".to_string(),
        channel: "dev".to_string(),
        ..Default::default()
    };
    let os_user =
        std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).expect("local OS user");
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

    let persisted_id = SessionId::new(session_id).expect("valid session id");
    let runtime = backend
        .ensure_session_runtime(&persisted_id)
        .await
        .expect("session runtime lookup")
        .expect("session runtime");
    let device_key = "device:shell-scope".to_string();
    runtime.allow_device(&device_key);
    let (_revoked, revoked_rx) = watch::channel(false);
    let (blob_pushes, _blob_rx) = tokio::sync::mpsc::unbounded_channel();
    let device_context = CallContext {
        identity: Arc::new(ConnectionIdentity {
            device: device_key,
            device_id: "shell-scope-device".into(),
            scope: Scope::Device,
            client_instance_id: "test-instance".into(),
            revoked: revoked_rx,
        }),
        blob_pushes,
        attached_sessions: Arc::new(Mutex::new(BTreeSet::new())),
    };

    let error = super::shell::handle(
        &backend,
        &device_context,
        ShellRequest::Open {
            session_id: Some(persisted_id),
            cols: 80,
            rows: 24,
            cwd: None,
            shell: None,
        },
    )
    .await
    .expect_err("paired device must not open a host PTY shell");
    assert_eq!(error.code, ErrorCode::PermissionDenied);
}
