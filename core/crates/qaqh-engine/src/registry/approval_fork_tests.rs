use super::*;

async fn seed_test_provider(service: &crate::service::QaqhService) {
    let rev = || {
        service
            .provider_catalog()
            .expect("catalog")["revision"]
            .as_u64()
    };
    service
        .provider_upsert(
            "fork-test-provider",
            &crate::service::providers::types::ProviderUpsertDto {
                name: "Fork Test Provider".to_string(),
                base_url: "https://example.invalid".to_string(),
                wire: qaqh_config_schema::provider::Wire::Chat,
                credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                headers: Default::default(),
                compat: None,
                api_key: crate::service::providers::types::SecretWrite::Set("sk-test".to_string()),
            },
            rev(),
        )
        .await
        .expect("provider upsert");
    service
        .provider_model_upsert(
            "fork-test-provider",
            "fork-test-model",
            rev(),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model upsert");
    service
        .set_default_model_selection(
            rev(),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "fork-test-provider".into(),
                model_id: "fork-test-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");
}

fn setup_registry(
    dir: &std::path::Path,
    owners: std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
    service: &crate::service::QaqhService,
) -> AgentRegistry {
    let _ = dir;
    let hosts = crate::tool_hosts::SessionToolHosts::from_service(service);
    let trusted_folders =
        std::sync::Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default());
    AgentRegistry::new_for_tree(
        String::new(),
        owners,
        std::sync::Arc::new(crate::ExecSessionManager::new()),
        trusted_folders,
        Some(hosts),
    )
}

fn write_challenge(
    ws: &std::path::Path,
    path: &std::path::Path,
) -> (
    qaqh_protocol::PermissionRequestView,
    serde_json::Value,
    qaqh_tools::workspace::PermissionChallenge,
) {
    let args = serde_json::json!({ "path": path.to_string_lossy() });
    let invocation = qaqh_tools::workspace::ToolInvocation {
        session_id: "s".into(),
        call_id: "c1".into(),
        tool_name: "write".into(),
        args: args.clone(),
        category: qaqh_tools::workspace::ToolCategory::Write,
    };
    let ctx = qaqh_tools::workspace::tool_api::ToolCallContext {
        call_id: "c1".into(),
        session_id: "s".into(),
        workspace_root: ws.to_path_buf(),
        permission_level: qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
        sandbox_spec: qaqh_tools::workspace::tool_api::SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: std::time::Duration::from_secs(5),
        cancellation: qaqh_tools::workspace::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tools::workspace::tool_api::ToolCallSource::Model,
    };
    let challenge = match qaqh_tools::workspace::admit_with_context(
        invocation,
        &ctx,
        &std::collections::HashSet::new(),
    ) {
        qaqh_tools::workspace::Admission::ApprovalRequired(challenge) => challenge,
        _ => panic!("write outside workspace must require approval"),
    };
    let view = qaqh_protocol::PermissionRequestView {
        tool_name: "write".into(),
        action_summary: None,
        reason: challenge.reason().to_string(),
        paths: vec![path.to_string_lossy().into_owned()],
        category: "write".into(),
        level: 2,
        risk: "medium".into(),
        consequence: "modifies file".into(),
        justification: None,
    };
    (view, args, challenge)
}

#[tokio::test]
async fn teammate_forks_lead_approvals_and_tool_mode_and_isolates_subsequent_grants() {
    let _guard = crate::test_env::ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    unsafe { std::env::set_var("QAQH_DATA_DIR", &data) };
    let service = crate::service::QaqhService::init(data);
    seed_test_provider(&service).await;

    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).expect("ws dir");
    let outside_a = dir.path().join("outside-a.txt");
    let outside_b = dir.path().join("outside-b.txt");
    let outside_c = dir.path().join("outside-c.txt");

    let owners = service.owners().clone();
    let mut registry = setup_registry(dir.path(), owners.clone(), &service);
    let lead = owners.allocate_session();
    owners.ensure_session(&lead, None, false).expect("lead row");
    owners
        .db()
        .write_blocking({
            let lead = lead.clone();
            let ws_str = ws.to_string_lossy().into_owned();
            move |conn| {
                qaqh_session::db::sessions::update_session_columns(
                    conn,
                    &lead,
                    &qaqh_session::db::sessions::SessionColumnPatch {
                        title: None,
                        title_source: None,
                        cwd: Some(ws_str),
                        model: None,
                        tool_mode: Some(qaqh_tool_core::tool_mode::CUSTOM.to_string()),
                        model_selection: None,
                        custom_tools: Some(vec!["read".into(), "exec_command".into()]),
                        frozen_annotation: None,
                        archived: None,
                        ephemeral: None,
                        expected_settings_revision: None,
                        increment_settings_revision: false,
                    },
                )
            }
        })
        .expect("lead metadata");

    registry.spawn_new(&lead).expect("spawn lead");
    let lead_loop = registry.instances.get(&lead).expect("lead loop").loop_.clone();
    let (view_a, args_a, challenge_a) = write_challenge(&ws, &outside_a);
    let (view_b, args_b, challenge_b) = write_challenge(&ws, &outside_b);
    let (view_c, args_c, challenge_c) = write_challenge(&ws, &outside_c);
    lead_loop.port.grant_session_approval(&view_a, &args_a);

    let child = owners.allocate_session();
    registry
        .spawn_teammate(
            &child,
            &lead,
            "worker",
            SubagentSpawnOptions {
                tools: &[],
                selection: None,
                workspace: None,
                ephemeral: false,
                fork: false,
            },
        )
        .expect("spawn teammate");

    let child_meta = crate::session_meta::read(&owners, &child).expect("child meta");
    assert_eq!(child_meta.tool_mode, qaqh_tool_core::tool_mode::CUSTOM);
    assert_eq!(child_meta.custom_tools, vec!["read", "exec_command"]);

    let child_loop = registry
        .instances
        .get(&child)
        .expect("child loop")
        .loop_
        .clone();
    assert!(
        child_loop.port.is_session_approved(&challenge_a),
        "teammate must inherit lead's session approval snapshot at spawn"
    );

    lead_loop.port.grant_session_approval(&view_b, &args_b);
    child_loop.port.grant_session_approval(&view_c, &args_c);
    assert!(
        !child_loop.port.is_session_approved(&challenge_b),
        "post-spawn lead approval must not mutate teammate's forked snapshot"
    );
    assert!(
        !lead_loop.port.is_session_approved(&challenge_c),
        "post-spawn teammate approval must not leak back into lead"
    );
}

#[tokio::test]
async fn handoff_successor_preserves_session_approvals() {
    let _guard = crate::test_env::ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    unsafe { std::env::set_var("QAQH_DATA_DIR", &data) };
    let service = crate::service::QaqhService::init(data);
    seed_test_provider(&service).await;

    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).expect("ws dir");
    let outside = dir.path().join("outside-handoff.txt");

    let owners = service.owners().clone();
    let mut registry = setup_registry(dir.path(), owners.clone(), &service);
    let sealed = owners.allocate_session();
    owners
        .ensure_session(&sealed, None, false)
        .expect("sealed row");
    registry.spawn_new(&sealed).expect("spawn sealed");
    let (view, args, challenge) = write_challenge(&ws, &outside);
    registry
        .instances
        .get(&sealed)
        .expect("sealed loop")
        .loop_
        .port
        .grant_session_approval(&view, &args);

    let snapshot = registry.snapshot_session_approvals(&sealed);
    assert!(snapshot.is_some());

    let successor = owners.allocate_session();
    owners
        .ensure_session(&successor, Some(&sealed), false)
        .expect("successor row");
    registry
        .get_or_spawn_with_approvals(&successor, snapshot)
        .expect("spawn successor with approvals");
    assert!(
        registry
            .instances
            .get(&successor)
            .expect("successor loop")
            .loop_
            .port
            .is_session_approved(&challenge),
        "handoff successor must keep sealed session approvals"
    );
}
