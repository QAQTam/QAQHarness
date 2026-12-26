//! P1-5 / A-6 反证：`write_stdin` 指向一个在沙箱外启动的交互会话时，
//! 审批必须显式升级（高风险 + 明示目标会话不受沙箱约束），且该标记只对同一 owner 可见。

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_protocol::ExecOutputSource;
use qaqh_tool_core::{ExecSessionId, ToolCallOutcome};
use qaqh_tools::process::exec_session::capture::ExecOutputWatermark;
use qaqh_tools::process::exec_session::{
    ExecSessionManager, ExecSessionPublisher, ExecSessionStart, ExecSessionView,
};

use crate::tool_job::{ToolAdmission, ToolPolicySnapshot, ToolRequest, WorkspaceToolPort};

const SESSION_ID: &str = "SES-PKG-A-STDIN";

#[derive(Debug)]
struct NullPublisher;

impl ExecSessionPublisher for NullPublisher {
    fn upsert(&self, _view: ExecSessionView) {}

    fn output(
        &self,
        _exec_session_id: &ExecSessionId,
        _start_offset: u64,
        _end_offset: u64,
        _source: ExecOutputSource,
        _text: String,
        _watermark: &ExecOutputWatermark,
        _stream_dropped_bytes: u64,
    ) {
    }

    fn finish(&self, _view: ExecSessionView, _transcript: String, _truncated: bool) {}
}

#[cfg(windows)]
#[tokio::test]
async fn write_stdin_to_escalated_session_requires_escalated_approval() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let owners = Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    let owner = owners.get_or_create(SESSION_ID);
    let manager = Arc::new(ExecSessionManager::new());

    // 真实启动一个沙箱被禁用的长驻会话（提权会话）。用 Windows 自带 ping 保持存活。
    let command = "ping -n 30 127.0.0.1 > nul".to_string();
    let start = ExecSessionStart {
        owner_session_id: SESSION_ID.into(),
        origin_turn_id: "TURN-PKG-A-STDIN".into(),
        origin_call_id: "CALL-PKG-A-STDIN-START".into(),
        command: command.clone(),
        cwd: Some(ws.display().to_string()),
        argv: vec!["cmd.exe".into(), "/c".into(), command],
        env: Vec::new(),
        tty: false,
        timeout_ms: Some(60_000),
        yield_time_ms: 20,
        max_output_bytes: 4096,
        cancellation: Arc::new(AtomicBool::new(false)),
        sandbox_spec: Some(SandboxSpec::disabled()),
    };
    let started = manager
        .start(start, Arc::new(NullPublisher))
        .expect("start escalated session");
    let session_id = started.exec_session_id.clone().expect("exec session id");
    assert!(
        matches!(started.outcome, ToolCallOutcome::Yielded { .. }),
        "session should stay alive for stdin: {:?}",
        started.outcome
    );
    assert_eq!(
        manager.session_unconfined(SESSION_ID, &session_id),
        Some(true),
        "a session started with the sandbox disabled must be marked unconfined"
    );
    assert_eq!(
        manager.session_unconfined("OTHER-OWNER", &session_id),
        None,
        "a different owner must not learn the escalation state of the session"
    );

    let port = WorkspaceToolPort::new(
        SESSION_ID,
        qaqh_tools::workspace::registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        )),
        ToolPolicySnapshot::workspace_write(ws.clone()),
        owner.lifecycle(),
        Arc::clone(&manager),
    );
    let request = ToolRequest {
        execution_id: "exec-pkg-a-stdin".into(),
        call_id: "call-pkg-a-stdin".into(),
        turn_id: "turn-pkg-a-stdin".into(),
        tool_name: "write_stdin".into(),
        read_only: false,
        args: serde_json::to_vec(&serde_json::json!({
            "exec_session_id": session_id.as_str(),
            "chars": "echo hi\n",
        }))
        .unwrap(),
    };
    match port.precheck(&request) {
        ToolAdmission::ApprovalRequired { details, .. } => {
            assert_eq!(details.risk, "high", "escalated target must raise risk: {details:?}");
            assert!(details.level >= 3, "escalated target must raise level: {details:?}");
            assert!(
                details.reason.contains("escalated (unsandboxed)"),
                "reason must reveal the unconfined target: {}",
                details.reason
            );
            assert!(
                details.consequence.contains("outside the OS sandbox"),
                "consequence must state the sandbox boundary: {}",
                details.consequence
            );
        }
        other => panic!("write_stdin to escalated session must require approval, got {other:?}"),
    }
    manager.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn write_stdin_to_unknown_session_does_not_claim_escalation() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let owners = Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    let owner = owners.get_or_create(SESSION_ID);
    let port = WorkspaceToolPort::new(
        SESSION_ID,
        qaqh_tools::workspace::registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        )),
        ToolPolicySnapshot::workspace_write(ws),
        owner.lifecycle(),
        Arc::new(ExecSessionManager::new()),
    );
    let request = ToolRequest {
        execution_id: "exec-pkg-a-stdin-unknown".into(),
        call_id: "call-pkg-a-stdin-unknown".into(),
        turn_id: "turn-pkg-a-stdin".into(),
        tool_name: "write_stdin".into(),
        read_only: false,
        args: serde_json::to_vec(&serde_json::json!({
            "exec_session_id": "execs_does-not-exist",
            "chars": "echo hi\n",
        }))
        .unwrap(),
    };
    match port.precheck(&request) {
        ToolAdmission::ApprovalRequired { details, .. } => {
            assert!(
                !details.reason.contains("escalated (unsandboxed)"),
                "unknown session must not be reported as an escalated target: {}",
                details.reason
            );
        }
        other => panic!("unexpected admission for unknown session: {other:?}"),
    }
}
