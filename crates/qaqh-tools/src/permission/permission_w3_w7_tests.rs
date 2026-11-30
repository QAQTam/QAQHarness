
use std::collections::HashSet;
use std::path::PathBuf;

use crate::permission::permission::*;

#[test]
fn shell_cwd_and_patch_targets_enter_authorization_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    let ws_canon = std::fs::canonicalize(&ws).unwrap_or_else(|_| ws.clone());
    let inside_ws = |p: &std::path::Path| p.starts_with(&ws_canon) || p.starts_with(&ws);

    let res = extract_target_paths_in(
        "exec_command",
        &serde_json::json!({ "cmd": "ls", "workdir": "./src" }),
        &ws,
    );
    assert_eq!(
        res.len(),
        1,
        "exec_command workdir missing from resources: {res:?}"
    );
    assert!(inside_ws(&res[0]), "exec cwd not under ws: {:?}", res[0]);

    let res2 = extract_target_paths_in(
        "apply_patch",
        &serde_json::json!({"patch": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-old\n+new\n*** Add File: src/new.rs\n+seed\n*** End Patch"}),
        &ws,
    );
    assert_eq!(res2.len(), 2, "patch targets missing: {res2:?}");

    for p in res2.iter().chain(res.iter()) {
        assert!(inside_ws(p), "resource not under ws: {:?}", p);
    }
}

#[test]
fn extract_resolves_relative_targets_against_explicit_base() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("session-ws");
    std::fs::create_dir_all(&base).unwrap();
    let elsewhere = tmp.path().join("other-ws");
    std::fs::create_dir_all(&elsewhere).unwrap();

    let args = serde_json::json!({ "path": "src/lib.rs" });
    let res = extract_target_paths_in("read", &args, &base);

    let base_canon = std::fs::canonicalize(&base).unwrap();
    let elsewhere_canon = std::fs::canonicalize(&elsewhere).unwrap();
    assert_eq!(res.len(), 1, "{res:?}");
    assert!(
        res[0].starts_with(&base_canon),
        "relative target must resolve against the explicit base {base_canon:?}, got {:?}",
        res[0]
    );
    assert!(
        !res[0].starts_with(&elsewhere_canon),
        "unrelated workspace must not appear in explicit-base resolution"
    );
}

#[test]
fn patch_target_paths_parses_codex_headers() {
    let patch = "*** Begin Patch\n*** Update File: a.rs\n*** Delete File: b.rs\n*** Move to: c.rs\nnot-a-header: d.rs\n*** End Patch";
    assert_eq!(patch_target_paths(patch), vec!["a.rs", "b.rs", "c.rs"]);
    assert!(patch_target_paths("no headers here").is_empty());
}

#[test]
fn exec_approval_summary_flags_unenforced_sandbox() {

    let summary = summarize_permission_action(
        "exec_command",
        &serde_json::json!({ "cmd": "ls", "workdir": "/repo" }),
    )
    .expect("exec_command summary");
    if qaqh_sandbox::SandboxCapabilities::detect().filesystem_write_isolation {
        assert!(!summary.contains("WARNING"), "{summary}");
    } else {
        assert!(
            summary.contains("sandbox not enforced"),
            "summary must warn about unenforced sandbox: {summary}"
        );
    }
}

#[test]
fn exec_permission_action_summary_shows_command_without_env() {
    let summary = summarize_permission_action(
        "exec_command",
        &serde_json::json!({
            "cmd": "cargo test",
            "shell": "bash",
            "workdir": "/repo",
            "env": {"API_KEY": "must-not-leak"}
        }),
    )
    .expect("exec summary");

    assert!(summary.contains(r#"command: "cargo test""#), "{summary}");
    assert!(summary.contains(r#"workdir: "/repo""#), "{summary}");
    assert!(summary.contains(r#"shell: "bash""#), "{summary}");
    assert!(!summary.contains("must-not-leak"), "{summary}");
    assert_eq!(
        summarize_permission_action("read", &serde_json::json!({})),
        None
    );
}

#[test]
fn exec_permission_action_summary_uses_command_and_is_bounded() {
    let command = "echo ".repeat(3000);
    let summary = summarize_permission_action(
        "exec_command",
        &serde_json::json!({ "cmd": command, "workdir": "/repo" }),
    )
    .expect("command summary");
    assert!(summary.starts_with("command: \"echo echo"), "{summary}");
    assert!(summary.ends_with('…'), "summary must be visibly truncated");
    assert_eq!(summary.chars().count(), 4096);
}

#[test]
fn read_outside_workspace_auto_approves_at_every_tier() {

    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let inside = ws.join("inside.txt");
    std::fs::write(&inside, "x").unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "x").unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();

    for level in [
        PermissionLevel::ReadOnly,
        PermissionLevel::WorkspaceWrite,
        PermissionLevel::SkipPermissions,
    ] {
        let inside_decision = needs_permission(
            level,
            "read",
            &serde_json::json!({"path": inside.clone()}),
            &ws,
            &HashSet::new(),
            ToolCategory::Read,
        );
        assert!(
            matches!(inside_decision, PermissionDecision::AutoApprove),
            "inside read must auto-approve at L{}",
            level.to_u8()
        );
        let outside_decision = needs_permission(
            level,
            "read",
            &serde_json::json!({"path": outside.clone()}),
            &ws,
            &HashSet::new(),
            ToolCategory::Read,
        );
        assert!(
            matches!(outside_decision, PermissionDecision::AutoApprove),
            "outside read must auto-approve at L{} (reads are workspace-free)",
            level.to_u8()
        );
    }
}

#[test]
#[cfg_attr(
    not(target_os = "windows"),
    ignore = "root-only trust entries are Windows path semantics (\\)"
)]
fn root_only_trust_entry_is_not_resolved_to_current_drive_root() {
    for bogus in ["/", "\\", "C:\\"] {
        let resolved = resolve_target_path(PathBuf::from(bogus));
        assert!(
            !resolved
                .components()
                .any(|c| matches!(c, std::path::Component::Normal(_))),
            "root-only entry {bogus:?} must stay root-only, got {resolved:?}"
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let resolved = resolve_target_path(tmp.path().to_path_buf());
    assert_eq!(
        resolved
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(_))),
        true,
        "a real directory must still resolve"
    );
}
