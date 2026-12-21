//! Real Windows MXC piped-session tests for `exec_session`.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qaqh_config::policy::SandboxSpec;
use qaqh_protocol::{ExecOutputSource, ExecSessionState, ExecStopReason};
use qaqh_tool_core::{ExecSessionId, ToolCallOutcome};

use super::capture::ExecOutputWatermark;
use super::manager::{
    ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll, ExecSessionPublisher,
    ExecSessionResult, ExecSessionStart, ExecSessionView,
};

#[derive(Debug, Default)]
struct RecordingPublisher {
    outputs: Mutex<Vec<(u64, u64, ExecOutputSource, String)>>,
    views: Mutex<Vec<ExecSessionView>>,
}

impl ExecSessionPublisher for RecordingPublisher {
    fn upsert(&self, view: ExecSessionView) {
        self.views.lock().unwrap().push(view);
    }

    fn output(
        &self,
        _exec_session_id: &ExecSessionId,
        start_offset: u64,
        end_offset: u64,
        source: ExecOutputSource,
        text: String,
        _watermark: &ExecOutputWatermark,
        _stream_dropped_bytes: u64,
    ) {
        self.outputs
            .lock()
            .unwrap()
            .push((start_offset, end_offset, source, text));
    }

    fn finish(&self, view: ExecSessionView, _transcript: String, _truncated: bool) {
        self.views.lock().unwrap().push(view);
    }
}

const OWNER: &str = "SES-MXC-TEST";

fn system_cmd() -> String {
    std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string())
}

fn enabled_spec(ws: &Path) -> SandboxSpec {
    SandboxSpec::workspace_write(ws.to_path_buf())
}

/// Long-running command that needs no network (MXC denies network by default).
fn sleep_argv() -> Vec<String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    vec![
        format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-Command".to_string(),
        "Start-Sleep -Seconds 20".to_string(),
    ]
}

fn start_request(
    ws: &Path,
    argv: Vec<String>,
    tty: bool,
    timeout_ms: Option<u64>,
    yield_time_ms: u32,
    sandbox_spec: Option<SandboxSpec>,
) -> ExecSessionStart {
    let mut env = crate::process::exec::direct::minimal_child_env();
    env.extend(crate::process::exec::direct::forced_child_env());
    ExecSessionStart {
        owner_session_id: OWNER.to_string(),
        origin_turn_id: "TURN-MXC-TEST".to_string(),
        origin_call_id: "CALL-MXC-TEST".to_string(),
        command: argv.join(" "),
        cwd: Some(ws.to_string_lossy().into_owned()),
        argv,
        env,
        tty,
        timeout_ms,
        yield_time_ms,
        max_output_bytes: 64 * 1024,
        cancellation: Arc::new(AtomicBool::new(false)),
        sandbox_spec,
    }
}

fn poll_chars(
    manager: &ExecSessionManager,
    id: ExecSessionId,
    chars: &str,
    yield_time_ms: u32,
) -> ExecSessionResult {
    manager
        .poll(ExecSessionPoll {
            exec_session_id: id,
            owner_session_id: OWNER.to_string(),
            chars: chars.to_string(),
            yield_time_ms,
            max_output_bytes: 64 * 1024,
            cancellation: Arc::new(AtomicBool::new(false)),
        })
        .expect("poll MXC session")
}

fn yielded_id(result: &ExecSessionResult) -> ExecSessionId {
    match &result.outcome {
        ToolCallOutcome::Yielded { exec_session_id } => exec_session_id.clone(),
        other => panic!("expected yielded outcome, got {other:?} (output: {:?})", result.output),
    }
}

#[test]
fn mxc_session_accepts_stdin_stdout_stderr_and_reports_tty_false() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let publisher = Arc::new(RecordingPublisher::default());
    // tty=true mirrors the tool default; an enabled Windows spec must still
    // produce a piped MXC session whose published view honestly says tty=false.
    let start = start_request(
        ws.path(),
        vec![
            system_cmd(),
            "/C".to_string(),
            "set /p V= & call echo GOT:%V% & echo ERR-LINE 1>&2".to_string(),
        ],
        true,
        None,
        50,
        Some(enabled_spec(ws.path())),
    );
    let initial = manager
        .start(start, publisher.clone())
        .expect("start MXC session");
    let id = yielded_id(&initial);
    let views = manager.list(OWNER);
    assert_eq!(views.len(), 1);
    assert!(!views[0].tty, "MXC pipe session must report tty=false");
    assert_eq!(views[0].state, ExecSessionState::Running);

    let polled = poll_chars(&manager, id, "hello-mxc\r\n", 10_000);
    assert_eq!(
        polled.input_bytes_written,
        Some("hello-mxc\r\n".len()),
        "write_stdin must reach an MXC session even though tty=false: {polled:?}"
    );
    let combined = format!("{}{}", initial.output, polled.output);
    assert!(
        combined.contains("GOT:hello-mxc"),
        "stdin/stdout round trip lost: {combined:?}"
    );
    assert!(
        combined.contains("ERR-LINE"),
        "stderr was not captured: {combined:?}"
    );
    assert_eq!(polled.exit_code, Some(0), "result: {polled:?}");

    let views = manager.list(OWNER);
    assert!(views[0].is_terminal(), "session should be terminal: {:?}", views[0]);
    assert_eq!(views[0].state, ExecSessionState::Exited { exit_code: 0 });
    assert!(!views[0].tty);
    let stderr_seen = publisher
        .outputs
        .lock()
        .unwrap()
        .iter()
        .any(|(_, _, source, text)| *source == ExecOutputSource::Stderr && text.contains("ERR-LINE"));
    assert!(stderr_seen, "stderr stream was not published as stderr");
    manager.shutdown();
}

#[test]
fn mxc_session_adapter_wait_kill_and_scratch_cleanup() {
    use super::mxc_session::spawn_piped_session;

    let ws = tempfile::tempdir().expect("workspace tempdir");
    let spec = enabled_spec(ws.path());
    let ws_str = ws.path().to_string_lossy().into_owned();
    let mut env = crate::process::exec::direct::minimal_child_env();
    env.extend(crate::process::exec::direct::forced_child_env());

    // Normal exit through `wait`, then Drop removes the scratch tree.
    let parts = spawn_piped_session(
        &[system_cmd(), "/C".into(), "echo adapter-ok".into()],
        &env,
        Some(&ws_str),
        &spec,
        "mxc-adapter-wait",
    )
    .expect("spawn MXC adapter session");
    let super::mxc_session::MxcSpawnedPipes {
        mut session,
        stdin: _stdin,
        mut stdout,
        stderr: _stderr,
    } = parts;
    let scratch = session.scratch_path().expect("scratch path").to_path_buf();
    assert!(scratch.is_dir(), "scratch must exist while session is live");
    let mut text = String::new();
    std::io::Read::read_to_string(&mut stdout, &mut text).expect("read stdout");
    assert!(text.contains("adapter-ok"), "stdout: {text:?}");
    let exit = session.wait().expect("wait on MXC session");
    assert_eq!(exit.code, Some(0));
    drop(session);
    assert!(
        !scratch.exists(),
        "scratch must be removed after session drop: {}",
        scratch.display()
    );

    // interrupt requests a real kill of a long-running MXC child.
    let parts = spawn_piped_session(
        &sleep_argv(),
        &env,
        Some(&ws_str),
        &spec,
        "mxc-adapter-kill",
    )
    .expect("spawn long MXC adapter session");
    let super::mxc_session::MxcSpawnedPipes {
        mut session,
        stdin: _stdin,
        stdout: _stdout,
        stderr: _stderr,
    } = parts;
    let scratch = session.scratch_path().expect("scratch path").to_path_buf();
    assert!(scratch.is_dir());
    assert!(
        session.try_wait().expect("try_wait while alive").is_none(),
        "long-running MXC child should still be alive before interrupt"
    );
    let started = Instant::now();
    session.interrupt().expect("interrupt is a kill request");
    let deadline = Instant::now() + Duration::from_secs(25);
    let exit = loop {
        match session.try_wait().expect("try_wait after interrupt") {
            Some(exit) => break exit,
            None if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50)); // ALLOW-POLL: test waits for a killed MXC child to be reaped
            }
            None => panic!("killed MXC session did not terminate within 25s"),
        }
    };
    assert!(
        exit.code.is_some(),
        "root exit should be observed after kill: {exit:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    drop(session);
    assert!(
        !scratch.exists(),
        "scratch must be removed after killed session drop: {}",
        scratch.display()
    );
}

#[test]
fn mxc_manager_timeout_kills_and_marks_timed_out() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let started = Instant::now();
    let result = manager
        .start(
            start_request(
                ws.path(),
                sleep_argv(),
                true,
                Some(400),
                10_000,
                Some(enabled_spec(ws.path())),
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect("start timed MXC session");
    assert!(result.timed_out, "result: {result:?}");
    assert!(
        matches!(result.outcome, ToolCallOutcome::Failed { ref error } if error.code == "timed_out"),
        "outcome: {:?}",
        result.outcome
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    let views = manager.list(OWNER);
    assert_eq!(views.len(), 1);
    assert!(views[0].is_terminal(), "view: {:?}", views[0]);
    assert_eq!(views[0].state, ExecSessionState::TimedOut);
    assert!(!views[0].tty, "MXC view must stay honest after timeout");
    manager.shutdown();
}

#[test]
fn mxc_manager_ctrl_c_interrupt_kills_rather_than_pretending() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let initial = manager
        .start(
            start_request(
                ws.path(),
                sleep_argv(),
                true,
                None,
                50,
                Some(enabled_spec(ws.path())),
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect("start MXC session");
    let id = yielded_id(&initial);
    let started = Instant::now();
    let polled = poll_chars(&manager, id, "\u{3}", 20_000);
    assert!(
        polled.cancelled,
        "\\u0003 must terminate an MXC pipe session: {polled:?}"
    );
    assert!(!polled.timed_out);
    assert!(started.elapsed() < Duration::from_secs(30));
    let views = manager.list(OWNER);
    assert!(views[0].is_terminal(), "view: {:?}", views[0]);
    assert_eq!(
        views[0].state,
        ExecSessionState::Killed {
            reason: ExecStopReason::UserStop
        }
    );
    assert!(!views[0].tty);
    manager.shutdown();
}

#[test]
fn mxc_manager_spawn_failure_is_typed_and_releases_quota() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let error = manager
        .start(
            start_request(
                ws.path(),
                vec![r"C:\qaqh-no-such-mxc-binary.exe".to_string()],
                false,
                None,
                1000,
                Some(enabled_spec(ws.path())),
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect_err("missing executable must fail the MXC session spawn");
    assert_eq!(error.kind, ExecManagerErrorKind::Spawn, "error: {error:?}");
    assert!(
        error.message.contains("MXC"),
        "spawn error should name the MXC path: {}",
        error.message
    );

    let ok = manager
        .start(
            start_request(
                ws.path(),
                vec![system_cmd(), "/C".into(), "echo mxc-quota-ok".into()],
                false,
                None,
                10_000,
                Some(enabled_spec(ws.path())),
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect("spawn failure must release the session quota reservation");
    assert_eq!(ok.exit_code, Some(0), "result: {ok:?}");
    assert!(ok.output.contains("mxc-quota-ok"), "output: {:?}", ok.output);
    manager.shutdown();
}

#[test]
fn plain_unsandboxed_pipe_still_rejects_stdin_input() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let initial = manager
        .start(
            start_request(
                ws.path(),
                sleep_argv(),
                false,
                None,
                50,
                None,
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect("start plain pipe session");
    let id = yielded_id(&initial);
    assert!(!manager.list(OWNER)[0].tty);
    let error = manager
        .poll(ExecSessionPoll {
            exec_session_id: id,
            owner_session_id: OWNER.to_string(),
            chars: "x".to_string(),
            yield_time_ms: 250,
            max_output_bytes: 4096,
            cancellation: Arc::new(AtomicBool::new(false)),
        })
        .expect_err("plain unsandboxed pipe must still reject stdin");
    assert_eq!(error.kind, ExecManagerErrorKind::InputUnsupported);
    manager.shutdown();
}

#[test]
fn mxc_manager_session_runs_pwsh_through_unpackaged_mapping() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = ExecSessionManager::new();
    let argv = crate::process::exec::shell::Shell::PowerShell
        .derive_exec_args_with("Write-Output session-pwsh-ok", None);
    let result = manager
        .start(
            start_request(
                ws.path(),
                argv,
                true,
                None,
                10_000,
                Some(enabled_spec(ws.path())),
            ),
            Arc::new(RecordingPublisher::default()),
        )
        .expect("start pwsh MXC session");
    assert_eq!(result.exit_code, Some(0), "result: {result:?}");
    assert!(
        result.output.contains("session-pwsh-ok"),
        "output: {:?}",
        result.output
    );
    let views = manager.list(OWNER);
    assert_eq!(views.len(), 1);
    assert!(!views[0].tty, "pwsh MXC session must still report tty=false");
    manager.shutdown();
}

#[derive(Debug)]
struct MxcToolHost {
    manager: Arc<ExecSessionManager>,
}

impl MxcToolHost {
    fn to_core(result: ExecSessionResult) -> qaqh_tool_core::tool_api::ExecCommandResult {
        qaqh_tool_core::tool_api::ExecCommandResult {
            outcome: result.outcome,
            exec_session_id: result.exec_session_id,
            output: result.output,
            output_truncated: result.output_truncated,
            omitted_bytes: result.omitted_bytes,
            exit_code: result.exit_code,
            timed_out: result.timed_out,
            cancelled: result.cancelled,
            input_bytes_written: result.input_bytes_written,
            resource_oom: result.resource_oom.map(|fact| {
                qaqh_tool_core::tool_api::ResourceOomFact {
                    scope: fact.scope,
                    peak_rss_bytes: fact.peak_rss_bytes,
                    recovery_hint: fact.recovery_hint,
                }
            }),
            log_path: result.log_path,
        }
    }
}

impl qaqh_tool_core::tool_api::ExecSessionHost for MxcToolHost {
    fn exec_command(
        &self,
        context: &qaqh_tool_core::ToolCallContext,
        request: qaqh_tool_core::tool_api::ExecCommandRequest,
    ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
    {
        self.manager
            .start(
                ExecSessionStart {
                    owner_session_id: context.session_id.clone(),
                    origin_turn_id: "TURN-MXC-TOOL".to_string(),
                    origin_call_id: "CALL-MXC-TOOL".to_string(),
                    command: request.command,
                    cwd: request.cwd,
                    argv: request.argv,
                    env: request.env,
                    tty: request.tty,
                    timeout_ms: request.timeout_ms,
                    yield_time_ms: request.yield_time_ms,
                    max_output_bytes: request.max_output_chars as usize * 4,
                    cancellation: Arc::new(AtomicBool::new(false)),
                    sandbox_spec: request.sandbox_spec,
                },
                Arc::new(RecordingPublisher::default()),
            )
            .map(Self::to_core)
            .map_err(|error| {
                qaqh_tool_core::tool_api::ToolError::new(
                    qaqh_tool_core::tool_api::ToolErrorKind::Execution,
                    error.message,
                )
            })
    }

    fn write_stdin(
        &self,
        context: &qaqh_tool_core::ToolCallContext,
        request: qaqh_tool_core::tool_api::WriteStdinRequest,
    ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
    {
        self.manager
            .poll(ExecSessionPoll {
                exec_session_id: request.exec_session_id,
                owner_session_id: context.session_id.clone(),
                chars: request.chars,
                yield_time_ms: request.yield_time_ms,
                max_output_bytes: request.max_output_chars as usize * 4,
                cancellation: Arc::new(AtomicBool::new(false)),
            })
            .map(Self::to_core)
            .map_err(|error| {
                qaqh_tool_core::tool_api::ToolError::new(
                    qaqh_tool_core::tool_api::ToolErrorKind::Execution,
                    error.message,
                )
            })
    }
}

/// Keep polling a tool-started session until it reaches a terminal state.
/// MXC child startup can be slower when several containers start concurrently,
/// so tool level tests must not assume the first yield window already has exit.
fn finish_tool_output(
    manager: &ExecSessionManager,
    mut output: super::ExecSessionToolOutput,
) -> super::ExecSessionToolOutput {
    let deadline = Instant::now() + Duration::from_secs(30);
    while output.outcome == "yielded" && Instant::now() < deadline {
        let Some(id) = output.exec_session_id.clone() else {
            break;
        };
        let next = poll_chars(manager, ExecSessionId::new(id), "", 5_000);
        output.output.push_str(&next.output);
        output.outcome = match next.outcome {
            ToolCallOutcome::Yielded { .. } => "yielded".to_string(),
            _ => "completed".to_string(),
        };
        output.exit_code = next.exit_code;
        output.timed_out = next.timed_out;
        output.cancelled = next.cancelled;
    }
    output
}

#[test]
fn exec_command_tool_routes_enabled_windows_spec_to_mxc_not_prepare_pty_launch() {
    if !crate::process::exec::handler::shell_available(
        crate::process::exec::shell::Shell::PowerShell,
    ) {
        return;
    }
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = Arc::new(ExecSessionManager::new());
    let host: Arc<dyn qaqh_tool_core::tool_api::ExecSessionHost> =
        Arc::new(MxcToolHost { manager: Arc::clone(&manager) });
    let ctx = qaqh_tool_core::ToolCallContext {
        call_id: "mxc-tool-call".to_string(),
        session_id: "mxc-tool-session".to_string(),
        workspace_root: ws.path().to_path_buf(),
        permission_level: qaqh_tool_core::permission::PermissionLevel::ReadOnly,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: enabled_spec(ws.path()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(60),
        cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: Some(host),
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    };
    let output = super::ExecCommandTool
        .execute(
            &ctx,
            super::ExecCommandArgs {
                cmd: "Write-Output tool-session-ok".to_string(),
                workdir: Some(ws.path().to_string_lossy().into_owned()),
                shell: Some(super::ShellName::Pwsh),
                login: false,
                tty: true,
                yield_time_ms: Some(10_000),
                timeout_ms: None,
                max_output_chars: Some(4000),
                with_escalated_permissions: None,
                justification: None,
            },
        )
        .expect("exec_command with enabled Windows spec must use the MXC piped session");
    let output = finish_tool_output(&manager, output);
    assert_eq!(output.outcome, "completed", "output: {output:?}");
    assert_eq!(output.exit_code, Some(0), "output: {output:?}");
    assert!(
        output.output.contains("tool-session-ok"),
        "output missing: {:?}",
        output.output
    );
    let views = manager.list("mxc-tool-session");
    assert_eq!(views.len(), 1);
    assert!(!views[0].tty, "tool-started MXC session must publish tty=false");
    manager.shutdown();
}

#[test]
fn exec_command_tool_escalated_flag_keeps_conpty_outside_sandbox() {
    if !crate::process::exec::handler::shell_available(
        crate::process::exec::shell::Shell::PowerShell,
    ) {
        return;
    }
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let manager = Arc::new(ExecSessionManager::new());
    let host: Arc<dyn qaqh_tool_core::tool_api::ExecSessionHost> =
        Arc::new(MxcToolHost { manager: Arc::clone(&manager) });
    let ctx = qaqh_tool_core::ToolCallContext {
        call_id: "mxc-escalated-call".to_string(),
        session_id: "mxc-escalated-session".to_string(),
        workspace_root: ws.path().to_path_buf(),
        permission_level: qaqh_tool_core::permission::PermissionLevel::ReadOnly,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: enabled_spec(ws.path()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(60),
        cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: Some(host),
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    };
    let output = super::ExecCommandTool
        .execute(
            &ctx,
            super::ExecCommandArgs {
                cmd: "Write-Output escalated-pty-ok".to_string(),
                workdir: Some(ws.path().to_string_lossy().into_owned()),
                shell: Some(super::ShellName::Pwsh),
                login: false,
                tty: true,
                yield_time_ms: Some(10_000),
                timeout_ms: None,
                max_output_chars: Some(4000),
                with_escalated_permissions: Some(true),
                justification: Some("mxc test".to_string()),
            },
        )
        .expect("explicit escalated session must keep the non-sandbox ConPTY path");
    let output = finish_tool_output(&manager, output);
    assert_eq!(output.outcome, "completed", "output: {output:?}");
    assert_eq!(output.exit_code, Some(0), "output: {output:?}");
    assert!(
        output.output.contains("escalated-pty-ok"),
        "forced ConPTY output missing: {:?}",
        output.output
    );
    let views = manager.list("mxc-escalated-session");
    assert_eq!(views.len(), 1);
    assert!(
        views[0].tty,
        "explicit escalated non-sandbox session must still be a real PTY session"
    );
    manager.shutdown();
}
