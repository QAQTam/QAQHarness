use super::*;
use std::sync::Arc;
use qaqh_client::v3::V3Client;
use qaqh_protocol::SessionId as CoreSessionId;
use qaqh_protocol::{
    ControlRequest, ControlResponse, SessionEvent, SessionRequest, SessionResponse,
};
    
    use qaqh_protocol::{ActivityState, ToolMode};
    use qaqh_protocol::{
        ClientCredential, ClientHello, ClientKind, ControlCall, ControlReply, DeliveryClass,
        FrameMeta, PROTOCOL_REV, ServerHello, SessionEventFrame, SessionSnapshot, StreamAttach,
        StreamKind,
    };
    use qaqh_transport::duplex::duplex_pair;
    use qaqh_transport::{MuxConfig, MuxTransport, read_frame, write_frame};

    async fn connect_mock_client(
        build_id: &str,
    ) -> (Arc<Client>, tokio::task::JoinHandle<()>) {
        let (client_transport, server_transport) = duplex_pair(MuxConfig::default());
        let build_id = build_id.to_string();
        let server_task = tokio::spawn(async move {
            let mut control = server_transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut control).await.expect("kind");
            assert!(matches!(kind, StreamKind::Control));
            let _hello: ClientHello = read_frame(&mut control).await.expect("hello");
            write_frame(
                &mut control,
                &ServerHello::Accepted {
                    server_instance_id: format!("srv-{build_id}"),
                    build_id,
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");

            let _ = read_frame::<_, ControlCall>(&mut control).await;
        });
        let hello = ClientHello::new(
            "acp-test-instance",
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: "tester".to_string(),
            },
        );
        let client = V3Client::connect(client_transport, hello)
            .await
            .expect("connect mock");
        (Arc::new(client), server_task)
    }

    #[tokio::test]
    async fn attach_latest_session_stream_uses_snapshot_seq_to_avoid_cursor_gap() {
        let (client_transport, server_transport) = duplex_pair(MuxConfig::default());
        let session_id = CoreSessionId::new("ses-acp-cursor").expect("id");
        let expected_session = session_id.clone();

        let server_task = tokio::spawn(async move {
            let mut control = server_transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut control).await.expect("kind");
            assert!(matches!(kind, StreamKind::Control));
            let _hello: ClientHello = read_frame(&mut control).await.expect("hello");
            write_frame(
                &mut control,
                &ServerHello::Accepted {
                    server_instance_id: "srv-1".to_string(),
                    build_id: "4.8.0".to_string(),
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");

            let call: ControlCall = read_frame(&mut control).await.expect("snapshot call");
            match call.request {
                ControlRequest::Session(SessionRequest::GetSessionSnapshot {
                    session_id, ..
                }) => {
                    assert_eq!(session_id, expected_session);
                }
                other => panic!("expected GetSessionSnapshot, got {other:?}"),
            }
            let snapshot = SessionSnapshot {
                session_id: expected_session.clone(),
                title: None,
                workspace_id: None,
                cwd: None,
                archived: false,
                settings_revision: 1,
                model_selection: None,
                activity: ActivityState::Idle,
                timeline_epoch: 1,
                seq: 5000,
                turns: vec![],
                tail_blocks: vec![],
                tool_calls: vec![],
                pending_interactions: vec![],
                exec_sessions: vec![],
                subagents: vec![],
                goal: None,
                pinned_compaction: None,
                tool_mode: ToolMode::Standard,
                custom_tools: vec![],
                handoff_from: None,
                created_at_ms: 1,
                surfaces: vec![],
                backend: qaqh_protocol::MemberBackend::NativeSession,
                acp_options: None,
            };
            write_frame(
                &mut control,
                &ControlReply {
                    command_id: call.command_id,
                    response: ControlResponse::Session(SessionResponse::Snapshot(Box::new(
                        snapshot,
                    ))),
                },
            )
            .await
            .expect("snapshot reply");

            let mut events = server_transport.accept_bi().await.expect("events stream");
            let stream_kind: StreamKind = read_frame(&mut events).await.expect("stream kind");
            assert_eq!(
                stream_kind,
                StreamKind::SessionEvents {
                    session_id: expected_session.clone(),
                    since_seq: 5000,
                },
                "must subscribe from snapshot seq instead of 0"
            );
            write_frame(
                &mut events,
                &StreamAttach {
                    stream: stream_kind,
                    seq: 5000,
                    timeline_epoch: 1,
                },
            )
            .await
            .expect("stream attach");
            write_frame(
                &mut events,
                &SessionEventFrame {
                    meta: FrameMeta {
                        seq: 5001,
                        server_ts_ms: 10,
                        delivery: DeliveryClass::Reliable,
                    },
                    event: SessionEvent::CatalogChanged {
                        session_id: expected_session,
                    },
                },
            )
            .await
            .expect("live frame");
            let _ = read_frame::<_, ControlCall>(&mut control).await;
        });

        let hello = ClientHello::new(
            "acp-test-instance",
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: "tester".to_string(),
            },
        );
        let client = V3Client::connect(client_transport, hello)
            .await
            .expect("connect");
        let (mut stream, attach_seq) = attach_latest_session_stream(&client, &session_id)
            .await
            .expect("attach latest");
        assert_eq!(attach_seq, 5000);
        let frame = stream.next_frame().await.expect("live frame");
        assert_eq!(frame.meta.seq, 5001);
        drop(stream);
        drop(client);
        server_task.await.expect("server task");
    }

    #[test]
    fn prompt_blocked_guard_ignores_stale_replay_and_aborts_on_fresh_block() {
        assert!(!should_abort_on_prompt_blocked(false, 10, 10));
        assert!(!should_abort_on_prompt_blocked(false, 9, 10));
        assert!(should_abort_on_prompt_blocked(false, 11, 10));
        assert!(!should_abort_on_prompt_blocked(true, 11, 10));
    }

    #[tokio::test]
    async fn invalidate_client_only_evicts_matching_arc() {
        let (client_a, task_a) = connect_mock_client("a").await;
        let (client_b, task_b) = connect_mock_client("b").await;
        let agent = AcpAgent::default();

        {
            let mut slot = agent.client.lock().await;
            *slot = Some(client_b.clone());
        }
        agent.invalidate_client(&client_a).await;
        {
            let slot = agent.client.lock().await;
            let cached = slot.as_ref().expect("client_b must remain cached");
            assert!(Arc::ptr_eq(cached, &client_b));
        }

        agent.invalidate_client(&client_b).await;
        assert!(agent.client.lock().await.is_none());

        drop(client_a);
        drop(client_b);
        task_a.await.expect("task_a");
        task_b.await.expect("task_b");
    }
