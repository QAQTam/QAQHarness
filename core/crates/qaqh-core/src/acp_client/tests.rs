
use super::*;
use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionId, PermissionOptionKind, RequestPermissionResponse,
    RequestPermissionOutcome,
};

#[test]
fn session_binding_is_per_session() {
    let manager = AcpClientManager::default();
    manager.bind_session("SES-1", "acp-A".into());
    manager.bind_session("SES-2", "acp-B".into());
    assert_eq!(manager.acp_session_id("SES-1").as_deref(), Some("acp-A"));
    assert_eq!(manager.acp_session_id("SES-1").as_deref(), Some("acp-A"));
    assert_eq!(manager.acp_session_id("SES-2").as_deref(), Some("acp-B"));
    assert_eq!(manager.acp_session_id("SES-1").as_deref(), Some("acp-A"));
    assert_eq!(manager.acp_session_id("SES-2").as_deref(), Some("acp-B"));
}

#[tokio::test]
async fn permission_request_is_resolved_exactly_once() {
    let manager = AcpClientManager::default();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let options = vec![PermissionOptionMap {
        option_id: "allow-once".into(),
        kind: PermissionOptionKind::AllowOnce,
    }];
    manager.register_permission("acp-1".into(), options, tx);

    assert!(manager.resolve_permission("acp-1", false, false));
    let response: RequestPermissionResponse = rx.await.expect("response delivered");
    match response.outcome {
        RequestPermissionOutcome::Selected(selected) => {
            assert_eq!(selected.option_id, PermissionOptionId::new("allow-once"));
        }
        other => panic!("expected Selected, got {other:?}"),
    }
    assert!(!manager.resolve_permission("acp-1", false, false));
}

#[tokio::test]
async fn cancel_all_releases_pending_permission() {
    let manager = AcpClientManager::default();
    let (tx, rx) = tokio::sync::oneshot::channel();
    manager.register_permission(
        "acp-2".into(),
        vec![PermissionOptionMap {
            option_id: "allow-once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }],
        tx,
    );
    manager.shutdown().await;
    let response = rx.await.expect("cancelled response delivered");
    assert!(matches!(response.outcome, RequestPermissionOutcome::Cancelled));
}

#[test]
fn permission_options_keep_option_id_not_position() {
    let options = vec![
        PermissionOption::new(
            PermissionOptionId::new("reject-first"),
            "拒绝",
            PermissionOptionKind::RejectOnce,
        ),
        PermissionOption::new(
            PermissionOptionId::new("allow-second"),
            "允许",
            PermissionOptionKind::AllowOnce,
        ),
    ];
    let mapped = permission::map_options(&options);
    assert_eq!(
        permission::select_option_id(&mapped, false, false).as_deref(),
        Some("allow-second")
    );
    assert_eq!(
        permission::select_option_id(&mapped, false, true).as_deref(),
        Some("reject-first")
    );
}
