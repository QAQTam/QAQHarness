use std::collections::HashSet;
use std::path::PathBuf;

use qaqh_config_schema::policy::{PermissionLevel, ToolCategory};

use crate::workspace::authorization::{Admission, ToolInvocation, admit};

fn data_dir() -> Option<PathBuf> {
    let dir = qaqh_config_schema::platform::data_dir();
    dir.is_absolute().then_some(dir)
}

fn log_path(session_id: &str, file: &str) -> PathBuf {
    qaqh_config_schema::platform::data_dir()
        .join("sessions")
        .join(session_id)
        .join("exec")
        .join(file)
}

fn read_inv(session_id: &str, path: &std::path::Path) -> ToolInvocation {
    ToolInvocation {
        session_id: session_id.to_string(),
        call_id: "call-exec-log".into(),
        tool_name: "read".into(),
        args: serde_json::json!({ "path": path.display().to_string() }),
        category: ToolCategory::Read,
    }
}

fn asks(admission: Admission) -> bool {
    matches!(admission, Admission::ApprovalRequired(_))
}

fn label(admission: &Admission) -> &'static str {
    match admission {
        Admission::Authorized(_) => "authorized",
        Admission::ApprovalRequired(_) => "approval",
        Admission::Denied(_) => "denied",
    }
}

#[test]
fn current_session_exec_log_read_is_in_band() {
    let Some(data) = data_dir() else {
        return;
    };
    let session = "ses_EXECLOGREAD";
    let log = log_path(session, "execs_01.log");
    let workspace = std::env::temp_dir().join("qaqh-exec-log-read-ws");
    for level in [
        PermissionLevel::ReadOnly as u8,
        PermissionLevel::WorkspaceWrite as u8,
        PermissionLevel::SkipPermissions as u8,
    ] {
        let admission = admit(read_inv(session, &log), level, &workspace, &HashSet::new());
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "level {level} read of the current session exec log must not ask, got {}",
            label(&admission)
        );
    }

    let exec_dir = data.join("sessions").join(session).join("exec");
    for tool in ["grep", "glob"] {
        let admission = admit(
            ToolInvocation {
                session_id: session.into(),
                call_id: format!("call-{tool}"),
                tool_name: tool.into(),
                args: serde_json::json!({ "path": exec_dir.display().to_string() }),
                category: ToolCategory::Read,
            },
            PermissionLevel::WorkspaceWrite as u8,
            &workspace,
            &HashSet::new(),
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "{tool} of the current session exec dir must not ask, got {}",
            label(&admission)
        );
    }
}

#[test]
fn exec_log_exception_does_not_open_the_rest_of_the_data_dir() {
    let Some(_) = data_dir() else {
        return;
    };
    let session = "ses_EXECLOGREAD";
    let other = "ses_OTHER";
    let workspace = std::env::temp_dir().join("qaqh-exec-log-read-ws");
    let level = PermissionLevel::SkipPermissions as u8;
    let blocked = [
        log_path(other, "execs_01.log"),
        qaqh_config_schema::platform::data_dir()
            .join("sessions")
            .join(session)
            .join("handoff")
            .join("handoff-1.md"),
        qaqh_config_schema::platform::data_dir()
            .join("sessions")
            .join(session),
        qaqh_config_schema::platform::data_dir().join("secrets.toml"),
        log_path(session, "nested").join("execs_01.log"),
    ];
    for path in blocked {
        let admission = admit(read_inv(session, &path), level, &workspace, &HashSet::new());
        assert!(
            asks(admission),
            "path outside the current exec log must still require approval: {}",
            path.display()
        );
    }

    let own_log = log_path(session, "execs_01.log");
    let write = admit(
        ToolInvocation {
            session_id: session.into(),
            call_id: "call-write".into(),
            tool_name: "write".into(),
            args: serde_json::json!({ "path": own_log.display().to_string(), "content": "x" }),
            category: ToolCategory::Write,
        },
        level,
        &workspace,
        &HashSet::new(),
    );
    assert!(
        asks(write),
        "writing an exec log stays a self-admin approval"
    );

    let exec_inv = ToolInvocation {
        session_id: session.into(),
        call_id: "call-cat".into(),
        tool_name: "exec_command".into(),
        args: serde_json::json!({
            "cmd": format!("cat {}", own_log.display()),
            "shell": "bash",
        }),
        category: ToolCategory::Exec,
    };
    assert!(
        crate::permission::exec_admission::exec_hits_self_administration_paths(
            &exec_inv, &workspace
        ),
        "exec scanner must still treat the log path as self-administration"
    );
    let exec = admit(
        exec_inv,
        PermissionLevel::WorkspaceWrite as u8,
        &workspace,
        &HashSet::new(),
    );
    assert!(
        asks(exec),
        "exec cat of an exec log must not become an in-band file read"
    );

    let mixed = admit(
        ToolInvocation {
            session_id: session.into(),
            call_id: "call-mixed".into(),
            tool_name: "read".into(),
            args: serde_json::json!({
                "paths": [
                    own_log.display().to_string(),
                    qaqh_config_schema::platform::data_dir().join("secrets.toml").display().to_string(),
                ]
            }),
            category: ToolCategory::Read,
        },
        level,
        &workspace,
        &HashSet::new(),
    );
    assert!(
        asks(mixed),
        "a mixed read that includes secrets must still ask"
    );
}
