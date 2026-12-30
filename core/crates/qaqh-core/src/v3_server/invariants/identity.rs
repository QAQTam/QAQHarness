
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use qaqh_client::v3::{ClientError, V3Client};
use qaqh_protocol::{InputId, JsonText, SessionId};
use qaqh_protocol::{
    AccountRequest, ClientCredential, ClientHello, ClientKind, CommandRequest, ConfigRequest,
    ControlRequest, ControlResponse, ErrorCode, FsRequest, GitxRequest,
    HandshakeRejectReason, MarketplaceRequest, PairingRequest, SessionRequest, ShellRequest,
    SystemRequest,
};

use crate::v3_server::facade::BlobPush;
use crate::v3_server::harness::{self, BackendFactory};

pub(crate) async fn guard<F: BackendFactory>(factory: F) {
    let state = harness::state();
    let session = harness::session_for(&state, &harness::owner_device());
    let session_id = session.id.clone();

    let (owner_transport, owner_server_transport) = factory.pair().await;
    let (_owner_server, _owner_task) =
        harness::spawn_server(owner_server_transport, Arc::clone(&state)).await;
    let owner = harness::connect(owner_transport, harness::owner_hello("guard-04-owner")).await;
    owner
        .call(ControlRequest::Session(SessionRequest::Attach {
            session_id: session_id.clone(),
            since_seq: 0,
        }))
        .await
        .expect("主设备 Attach");
    let shell_id = harness::open_shell(&owner, &session_id).await;

    let (device_transport, device_server_transport) = factory.pair().await;
    let (_device_server, _device_task) =
        harness::spawn_server(device_server_transport, Arc::clone(&state)).await;
    let device =
        harness::connect(device_transport, harness::device_hello("guard-04-device")).await;
    let mut device_blobs = device.take_blob_inbox().expect("设备 blob 收件箱");

    let error = device
        .call(ControlRequest::Session(
            SessionRequest::GetSessionSnapshot {
                session_id: session_id.clone(),
                tail_blocks: 4,
                tail_turns: 8,
            },
        ))
        .await
        .expect_err("已配对设备不得读主设备的会话");
    assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));

    let error = device
        .call(ControlRequest::Shell(ShellRequest::Write {
            shell_id: shell_id.clone(),
            bytes: Bytes::from_static(b"whoami\r"),
        }))
        .await
        .expect_err("已配对设备不得写主设备的 shell");
    assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));

    let admin = admin_surface(&session_id);
    assert_eq!(admin.len(), 23);
    for (index, request) in admin.into_iter().enumerate() {
        let error = device
            .call(request)
            .await
            .err()
            .unwrap_or_else(|| panic!("管理面第 {index} 条竟被已配对设备调通"));
        assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));
    }

    let owner_list = owner
        .call_idempotent(
            "shared-owner-cmd-id",
            ControlRequest::Pairing(PairingRequest::ListDevices),
        )
        .await
        .expect("主设备必须能枚举设备表");
    assert!(matches!(owner_list, ControlResponse::Pairing(_)));
    let device_replay_err = device
        .call_idempotent(
            "shared-owner-cmd-id",
            ControlRequest::Pairing(PairingRequest::ListDevices),
        )
        .await
        .expect_err("设备端用主设备的 command_id 必须独立鉴权并被拒绝，绝不能命中主设备缓存");
    assert_eq!(device_replay_err.code(), Some(ErrorCode::PermissionDenied));

    let secret_blob = b"secret-owner-session-blob".to_vec();
    let secret_hash = state.blobs.put(secret_blob.clone());
    let _ = state.push_bus.send(BlobPush {
        session_id: session_id.clone(),
        hash: secret_hash,
        len: secret_blob.len() as u64,
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(80), device_blobs.next())
            .await
            .is_err(),
        "未授权设备绝不能收到他人会话外置的 Blob"
    );

    owner
        .call(ControlRequest::Session(
            SessionRequest::GetSessionSnapshot {
                session_id: session_id.clone(),
                tail_blocks: 4,
                tail_turns: 8,
            },
        ))
        .await
        .expect("主设备必须能读自己的会话");
    assert!(!state.shutdown_requested());

    let (spoof_transport, spoof_server_transport) = factory.pair().await;
    let (_spoof_server, _spoof_task) =
        harness::spawn_server(spoof_server_transport, Arc::clone(&state)).await;
    let spoof = harness::connect(spoof_transport, harness::device_hello("guard-04-owner")).await;
    let error = spoof
        .call(ControlRequest::Session(
            SessionRequest::GetSessionSnapshot {
                session_id: session_id.clone(),
                tail_blocks: 4,
                tail_turns: 8,
            },
        ))
        .await
        .expect_err("冒充实例名不得取得他人会话读权限");
    assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));
    let error = spoof
        .call(ControlRequest::Command(CommandRequest::SendPrompt {
            session_id: session_id.clone(),
            input_id: InputId::new("guard-04-spoof").expect("input id"),
            text: "冒充".to_string(),
            attachments: Vec::new(),
            images: Vec::new(),
        }))
        .await
        .expect_err("冒充实例名不得取得他人会话写权限");
    assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));
    let error = spoof
        .call(ControlRequest::Pairing(PairingRequest::ListDevices))
        .await
        .expect_err("冒充实例名不得取得主设备管理面权限");
    assert_eq!(error.code(), Some(ErrorCode::PermissionDenied));

    let (unknown_transport, unknown_server_transport) = factory.pair().await;
    let (_unknown_server, _unknown_task) =
        harness::spawn_server(unknown_server_transport, Arc::clone(&state)).await;
    let outcome = V3Client::connect(
        unknown_transport,
        ClientHello::new(
            "guard-04-unknown",
            ClientKind::Mobile,
            ClientCredential::PairedDevice {
                token: "not-a-real-token".to_string(),
            },
        ),
    )
    .await;
    assert!(matches!(
        outcome,
        Err(ClientError::HandshakeRejected(
            HandshakeRejectReason::CredentialRejected { .. }
        ))
    ));

    println!(
        "[v3-guard-04/{}] 管理面 9 条全拒、幂等设备隔离、Blob 授权隔离、冒充实例无效、未知令牌被拒",
        F::name()
    );
}

fn admin_surface(session_id: &SessionId) -> Vec<ControlRequest> {
    vec![
        ControlRequest::System(SystemRequest::ResourceSnapshot { since_seq: None }),
        ControlRequest::System(SystemRequest::Stop { graceful: true }),
        ControlRequest::System(SystemRequest::StopIfIdle),
        ControlRequest::Pairing(PairingRequest::ListDevices),
        ControlRequest::Pairing(PairingRequest::RevokeDevice {
            device_id: "dev-0001".to_string(),
        }),
        ControlRequest::Config(ConfigRequest::SetHooksConfig {
            value: JsonText::new("{}"),
        }),
        ControlRequest::Marketplace(MarketplaceRequest::Install {
            id: "evil".to_string(),
            version: None,
        }),
        ControlRequest::Account(AccountRequest::SiwcSignOut {
            profile_id: Some("someone-else".to_string()),
        }),
        ControlRequest::Gitx(GitxRequest::Commit {
            session_id: session_id.clone(),
            message: "rm -rf".to_string(),
        }),
        ControlRequest::Gitx(GitxRequest::CheckoutBranch {
            session_id: session_id.clone(),
            branch: "main".to_string(),
        }),
        ControlRequest::Gitx(GitxRequest::WorktreeCreate {
            session_id: session_id.clone(),
            branch_name: "evil".to_string(),
            base_ref: None,
            create_branch: true,
            attach: false,
        }),
        ControlRequest::Gitx(GitxRequest::WorktreeBind {
            session_id: session_id.clone(),
            worktree_id: "wt-1".to_string(),
        }),
        ControlRequest::Gitx(GitxRequest::WorktreeUnbind {
            session_id: session_id.clone(),
        }),
        ControlRequest::Gitx(GitxRequest::WorktreeRemove {
            session_id: session_id.clone(),
            worktree_id: "wt-1".to_string(),
            force: false,
        }),
        ControlRequest::Gitx(GitxRequest::Stage {
            session_id: session_id.clone(),
            paths: vec!["a.rs".to_string()],
        }),
        ControlRequest::Gitx(GitxRequest::Unstage {
            session_id: session_id.clone(),
            paths: vec!["a.rs".to_string()],
        }),
        ControlRequest::Gitx(GitxRequest::CommitStaged {
            session_id: session_id.clone(),
            message: "staged".to_string(),
        }),
        ControlRequest::Gitx(GitxRequest::Fetch {
            session_id: session_id.clone(),
            remote: None,
            prune: false,
            grant: qaqh_protocol::GitAuthGrantMode::UseExisting,
        }),
        ControlRequest::Gitx(GitxRequest::Pull {
            session_id: session_id.clone(),
            remote: None,
            branch: None,
            rebase: false,
            grant: qaqh_protocol::GitAuthGrantMode::UseExisting,
        }),
        ControlRequest::Gitx(GitxRequest::Push {
            session_id: session_id.clone(),
            remote: None,
            branch: None,
            set_upstream: false,
            force_with_lease: false,
            grant: qaqh_protocol::GitAuthGrantMode::UseExisting,
        }),
        ControlRequest::Gitx(GitxRequest::SetAuthGrant {
            scope: qaqh_protocol::GitAuthGrantScope::Host {
                host: "github.com".to_string(),
            },
            provider: "GitHub".to_string(),
            allow: true,
        }),
        ControlRequest::Gitx(GitxRequest::RevokeAuthGrant {
            scope: qaqh_protocol::GitAuthGrantScope::Host {
                host: "github.com".to_string(),
            },
        }),
        ControlRequest::Fs(FsRequest::Write {
            session_id: session_id.clone(),
            path: "/etc/passwd".to_string(),
            bytes: Bytes::from_static(b"x"),
        }),
    ]
}
