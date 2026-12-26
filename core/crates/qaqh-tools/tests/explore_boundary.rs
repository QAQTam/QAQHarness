#![allow(clippy::unwrap_used)]

use std::time::Duration;

use qaqh_config_schema::policy::PermissionLevel;
use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource};
use qaqh_tools::workspace::{Admission, ToolInvocation, admit_with_context};

fn ctx(root: &std::path::Path) -> ToolCallContext {
    ToolCallContext {
        call_id: "c1".to_owned(),
        session_id: "s1".to_owned(),
        workspace_root: root.to_path_buf(),
        permission_level: PermissionLevel::ReadOnly,
        sandbox: SandboxMode::AutonomousSandbox,
        sandbox_spec: SandboxSpec::workspace_write(root.to_path_buf()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(15),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

#[test]
fn explore_respects_autonomous_sandbox_workspace_boundary() {
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let inv_ok = ToolInvocation {
        session_id: "s1".into(),
        call_id: "c1".into(),
        tool_name: "explore".into(),
        args: serde_json::json!({ "path": "." }),
        category: qaqh_config_schema::policy::ToolCategory::Read,
    };
    let admitted = admit_with_context(inv_ok, &ctx(ws.path()), &std::collections::HashSet::new());
    assert!(matches!(admitted, Admission::Authorized(_)));

    let inv_bad = ToolInvocation {
        session_id: "s1".into(),
        call_id: "c2".into(),
        tool_name: "explore".into(),
        args: serde_json::json!({ "path": outside.path().to_string_lossy() }),
        category: qaqh_config_schema::policy::ToolCategory::Read,
    };
    let denied = admit_with_context(inv_bad, &ctx(ws.path()), &std::collections::HashSet::new());
    assert!(matches!(denied, Admission::Denied(_)));
}
