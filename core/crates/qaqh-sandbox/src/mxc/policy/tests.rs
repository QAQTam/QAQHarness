use std::collections::HashSet;
use std::time::Duration;

use mxc_sdk::v1::configs::ProcessContainerUi;
use mxc_sdk::v1::{
    ClipboardPolicy, Containment, NetworkAction, NetworkPolicy as SdkNetworkPolicy,
};

use qaqh_config_schema::policy::{NetworkPolicy, SandboxBackend, SandboxSpec};

use super::super::env::SandboxEnvironment;
use super::super::error::MxcErrorCode;
use super::super::request::MxcRunRequest;
use super::prepare;

struct Fixture {
    _temp: tempfile::TempDir,
    ws: std::path::PathBuf,
    scratch: std::path::PathBuf,
    env: SandboxEnvironment,
}

fn make_fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path().join("ws");
    let scratch = temp.path().join("scratch");
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::create_dir_all(&scratch).expect("scratch");
    let env = SandboxEnvironment::windows_default(&scratch).expect("default env");
    Fixture {
        _temp: temp,
        ws,
        scratch,
        env,
    }
}

fn cmd_text() -> String {
    let root = std::env::var("SystemRoot").expect("SystemRoot");
    format!("{}\\System32\\cmd.exe", root.trim_end_matches('\\'))
}

fn request(fixture: &Fixture) -> MxcRunRequest {
    let argv = vec![
        cmd_text(),
        "/d".into(),
        "/c".into(),
        "exit".into(),
        "0".into(),
    ];
    MxcRunRequest::new(
        SandboxSpec::workspace_write(fixture.ws.clone()),
        argv,
        fixture.ws.clone(),
        fixture.env.clone(),
    )
    .with_scratch(fixture.scratch.clone())
    .with_timeout(Duration::from_millis(1500))
}

fn path_text(path: &std::path::Path) -> String {
    path.to_str().expect("unicode path").to_owned()
}

fn has_ci(list: &[String], path: &std::path::Path) -> bool {
    let expected = path_text(path);
    list.iter().any(|entry| entry.eq_ignore_ascii_case(&expected))
}

#[test]
fn generated_request_has_the_exact_strict_production_shape() {
    let fixture = make_fixture();
    let prepared = prepare(request(&fixture)).expect("prepare");
    let container = prepared.request;

    match &container.containment {
        Containment::ProcessContainer(config) => {
            assert_eq!(config, &mxc_sdk::v1::configs::ProcessContainerConfig::default());
            assert!(!config.learning_mode);
            assert!(config.capabilities.is_empty());
            assert!(config.capture_denials.is_none());
            assert_eq!(config.ui, Some(ProcessContainerUi::default()));
            assert!(config.filesystem.is_none());
            assert!(config.network.is_none());
        }
        other => panic!("unexpected containment: {other:?}"),
    }

    let filesystem = container.filesystem.as_ref().expect("filesystem policy");
    assert_eq!(filesystem.clear_policy_on_exit, None);
    assert!(has_ci(&filesystem.readwrite_paths, &fixture.ws));
    assert!(has_ci(&filesystem.readwrite_paths, &fixture.scratch));
    assert!(has_ci(&filesystem.readonly_paths, &fixture.ws.join(".git")));
    assert!(has_ci(&filesystem.readonly_paths, &fixture.ws.join(".qaqh")));
    for denied in [
        "qaqh.db",
        "qaqh.db-wal",
        "qaqh.db-shm",
        "trusted_folders.json",
        "workspace-hook-trust-v1.json",
        "sessions",
    ] {
        assert!(
            has_ci(&filesystem.denied_paths, &fixture.ws.join(denied)),
            "missing protected deny entry {denied} in {:?}",
            filesystem.denied_paths
        );
    }
    // The generated lists never point inside a protected target.
    let protected_prefixes = ["\\.git\\", "\\.qaqh\\"];
    for grant in filesystem
        .readwrite_paths
        .iter()
        .chain(filesystem.readonly_paths.iter())
    {
        let lower = grant.to_lowercase();
        let ws_prefix = path_text(&fixture.ws).to_lowercase();
        if let Some(rest) = lower.strip_prefix(&ws_prefix) {
            for prefix in protected_prefixes {
                assert!(
                    !rest.starts_with(prefix),
                    "grant {grant} lies inside protected {prefix}"
                );
            }
        }
    }

    let network = container.network.as_ref().expect("network policy");
    let egress = network.egress.as_ref().expect("egress");
    let ingress = network.ingress.as_ref().expect("ingress");
    assert_eq!(egress.default, Some(NetworkAction::Deny));
    assert!(egress.allow.is_none() && egress.deny.is_none());
    assert_eq!(ingress.default, Some(NetworkAction::Deny));
    assert_eq!(ingress.host_loopback, Some(NetworkAction::Deny));
    assert!(network.runtime_config.is_none());

    let ui = container.ui.as_ref().expect("ui policy");
    assert!(!ui.disable);
    assert_eq!(ui.clipboard, ClipboardPolicy::None);
    assert!(!ui.allow_input_injection);

    let env = container.environment.as_ref().expect("explicit environment");
    let mut seen = HashSet::new();
    for (key, _) in env {
        assert!(
            seen.insert(key.to_ascii_lowercase()),
            "duplicate case-insensitive env key {key}"
        );
    }
    assert!(env.iter().any(|(k, _)| k.eq_ignore_ascii_case("SystemRoot")));
    assert!(env.iter().any(|(k, _)| k.eq_ignore_ascii_case("LOCALAPPDATA")));
    assert_eq!(container.inherit_default_environment, Some(false));
    assert_eq!(container.timeout_ms, Some(1500));
    assert_eq!(container.command, format!("{} /d /c exit 0", cmd_text()));
    assert_eq!(
        container.working_directory.as_deref(),
        Some(path_text(&fixture.ws).as_str())
    );
    assert!(container.container_name.is_none());
}

#[test]
fn network_allow_maps_only_to_egress_allow_and_keeps_loopback_and_ingress_denied() {
    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.spec.network = NetworkPolicy::Allow;
    let prepared = prepare(req).expect("prepare allow");
    let network: &SdkNetworkPolicy = prepared
        .request
        .network
        .as_ref()
        .expect("network policy");
    let egress = network.egress.as_ref().expect("egress");
    let ingress = network.ingress.as_ref().expect("ingress");
    assert_eq!(egress.default, Some(NetworkAction::Allow));
    assert!(egress.allow.is_none() && egress.deny.is_none());
    assert_eq!(ingress.default, Some(NetworkAction::Deny));
    assert_eq!(ingress.host_loopback, Some(NetworkAction::Deny));
}

#[test]
fn missing_protected_targets_are_placeholder_backed_and_never_left_unprotected() {
    let fixture = make_fixture();
    assert!(!fixture.ws.join(".git").exists());
    assert!(!fixture.ws.join(".qaqh").exists());
    assert!(!fixture.ws.join("qaqh.db").exists());
    let prepared = prepare(request(&fixture)).expect("prepare");
    assert!(fixture.ws.join(".git").is_dir());
    assert!(fixture.ws.join(".qaqh").is_dir());
    assert!(fixture.ws.join("sessions").is_dir());
    assert!(!fixture.ws.join("qaqh.db").exists());
    let filesystem = prepared.request.filesystem.as_ref().expect("filesystem");
    // Missing targets are still in the policy lists (protection is not exists-based).
    assert!(has_ci(&filesystem.readonly_paths, &fixture.ws.join(".git")));
    assert!(has_ci(&filesystem.denied_paths, &fixture.ws.join("qaqh.db")));
}

#[test]
fn environment_duplicates_are_case_insensitively_deduplicated_last_wins() {
    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.env = req
        .env
        .clone()
        .with("TEMP", "first").expect("set")
        .with("temp", "second").expect("set");
    let prepared = prepare(req).expect("prepare");
    let env = prepared.request.environment.as_ref().expect("env");
    let temps: Vec<&str> = env
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("TEMP"))
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(temps, vec!["second"]);
}

#[test]
fn unsafe_nested_protection_shapes_are_rejected() {
    // Nested writable root below a writable root.
    let fixture = make_fixture();
    std::fs::create_dir_all(fixture.ws.join("sub")).expect("sub");
    let mut req = request(&fixture);
    req.spec.writable_roots.push(fixture.ws.join("sub"));
    let error = prepare(req).err().expect("nested writable root rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    // Read-only grant inside `.git`.
    let fixture = make_fixture();
    std::fs::create_dir_all(fixture.ws.join(".git")).expect("git");
    let mut req = request(&fixture);
    req.readonly_paths.push(fixture.ws.join(".git"));
    let error = prepare(req).err().expect("readonly inside git rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    // Nested deny path (rename-ancestor bypass, MXC #1822).
    let fixture = make_fixture();
    std::fs::create_dir_all(fixture.ws.join("pkg")).expect("pkg");
    std::fs::write(fixture.ws.join("pkg").join("secret.txt"), "x").expect("write");
    let mut req = request(&fixture);
    req.spec.deny_write_paths.push(fixture.ws.join("pkg").join("secret.txt"));
    let error = prepare(req).err().expect("nested deny rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    // Writable file inside a protected directory.
    let fixture = make_fixture();
    std::fs::create_dir_all(fixture.ws.join(".git")).expect("git");
    std::fs::write(fixture.ws.join(".git").join("config"), "x").expect("config");
    let mut req = request(&fixture);
    req.spec.writable_files.push(fixture.ws.join(".git").join("config"));
    let error = prepare(req).err().expect("writable file inside git rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    // Scratch directory inside `.git` is rejected (and not created).
    let fixture = make_fixture();
    std::fs::create_dir_all(fixture.ws.join(".git")).expect("git");
    std::fs::create_dir_all(fixture.ws.join(".git").join("scratch")).expect("scratch-in-git");
    let req = request(&fixture).with_scratch(fixture.ws.join(".git").join("scratch"));
    let error = prepare(req).err().expect("scratch inside git rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);
}

#[test]
fn backend_and_input_validation_fail_closed() {
    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.spec.backend = SandboxBackend::WindowsProcessContainer;
    assert!(prepare(req).is_ok());

    let mut req = request(&fixture);
    req.spec.backend = SandboxBackend::LinuxBubblewrap;
    assert_eq!(
        prepare(req).err().expect("wrong backend").code(),
        MxcErrorCode::UnsupportedContainment
    );

    let mut req = request(&fixture);
    req.spec.enabled = false;
    assert_eq!(
        prepare(req).err().expect("disabled").code(),
        MxcErrorCode::InvalidRequest
    );

    let mut req = request(&fixture);
    req.spec.redirect = true;
    assert_eq!(
        prepare(req).err().expect("redirect").code(),
        MxcErrorCode::PolicyValidation
    );

    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.env = SandboxEnvironment::from_pairs([("LOCALAPPDATA", "x")]).expect("env");
    assert_eq!(
        prepare(req).err().expect("missing SystemRoot").code(),
        MxcErrorCode::EnvironmentInvalid
    );

    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.argv.clear();
    assert_eq!(
        prepare(req).err().expect("empty argv").code(),
        MxcErrorCode::InvalidRequest
    );

    let fixture = make_fixture();
    let mut req = request(&fixture);
    req.cwd = fixture.scratch.join("elsewhere");
    assert_eq!(
        prepare(req).err().expect("cwd missing").code(),
        MxcErrorCode::PolicyValidation
    );
}

#[test]
fn explicit_readonly_toolchain_grant_and_missing_readonly_fail_closed() {
    let fixture = make_fixture();
    let toolchain = fixture._temp.path().join("toolchain");
    std::fs::create_dir_all(&toolchain).expect("toolchain");
    let req = request(&fixture).with_readonly(vec![toolchain.clone()]);
    let prepared = prepare(req).expect("prepare with readonly");
    let filesystem = prepared.request.filesystem.as_ref().expect("filesystem");
    assert!(has_ci(&filesystem.readonly_paths, &toolchain));

    let fixture = make_fixture();
    let req = request(&fixture).with_readonly(vec![fixture._temp.path().join("missing-tool")]);
    assert_eq!(
        prepare(req).err().expect("missing readonly").code(),
        MxcErrorCode::PolicyValidation
    );
}

#[test]
fn sdk_errors_are_structured_redacted_and_never_leak_details() {
    let mut sdk_error = mxc_sdk::v1::Error::new(
        mxc_sdk::v1::ErrorCode::BackendError,
        "creation failed for hunter2 at C:\\secret",
    );
    sdk_error.operation = Some("CreateProcessSecurityEnvironment".into());
    sdk_error.native_code = Some("0x80070003".into());
    sdk_error.remediation = Some("remove hunter2 from the policy".into());
    sdk_error.details = Some(Box::new(serde_json::json!({
        "secret": "hunter2",
        "raw": "details-must-not-escape"
    })));
    let mapped = super::map_sdk_error(&sdk_error, &["hunter2".to_string()]);
    assert_eq!(mapped.code(), MxcErrorCode::BackendError);
    assert_eq!(mapped.operation(), Some("CreateProcessSecurityEnvironment"));
    assert_eq!(mapped.native_code(), Some("0x80070003"));
    assert!(!mapped.message().contains("hunter2"));
    assert!(mapped.message().contains("[redacted]"));
    assert!(
        mapped
            .remediation()
            .expect("remediation preserved")
            .contains("[redacted]")
    );
    let rendered = format!("{mapped:?} {}", mapped.summary());
    assert!(!rendered.contains("hunter2"));
    assert!(!rendered.contains("details-must-not-escape"));
}

#[test]
fn enterprise_governance_policy_block_maps_to_dedicated_code_without_revoking_proof() {
    let mut sdk_error = mxc_sdk::v1::Error::new(
        mxc_sdk::v1::ErrorCode::BackendError,
        "CreateProcessSecurityEnvironment failed: ERROR_ACCESS_DISABLED_BY_POLICY",
    );
    sdk_error.operation = Some("CreateProcessSecurityEnvironment".into());
    sdk_error.native_code = Some("0x800704EC".into());
    let mapped = super::map_sdk_error(&sdk_error, &[]);
    assert_eq!(mapped.code(), MxcErrorCode::EnterprisePolicyBlocked);
    assert!(!mapped.code().invalidates_proof());
    assert_eq!(mapped.native_code(), Some("0x800704EC"));
    assert!(
        mapped
            .remediation()
            .expect("remediation present")
            .contains("AgentGovernanceCSP")
    );
}
