
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::process::tool_api::ToolExecutionError;
use crate::process::{ExecOutputStream, ExecProgressSender};

use super::truncate::{clean_pty_model_text, char_truncate};

const POLL_TICK: std::time::Duration = std::time::Duration::from_millis(50);

#[allow(clippy::too_many_arguments)]
pub(crate) fn pty_exec(
    argv: &[String],
    env: Option<&[(String, String)]>,
    cwd: Option<&str>,
    max_output_chars: u32,
    timeout_secs: u64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: &str,
    sandbox: Option<&qaqh_sandbox::SandboxSpec>,
) -> Result<super::direct::ExecOutput, ToolExecutionError> {
    let start_time = std::time::Instant::now();
    let display_name = if argv.len() > 1 {
        format!("{} ...", argv[0])
    } else {
        argv[0].clone()
    };

    let Some(spec) = sandbox else {

        return Ok(failure_output(
            &display_name,
            "SANDBOX SPEC MISSING: tty path requires a sandbox spec",
        ));
    };
    #[cfg(windows)]
    if spec.enabled {
        // ADR-0080 §6: MXC ProcessContainer has no PTY. Never launch a bare
        // ConPTY for an enabled sandbox spec.
        return Err(windows_sandbox_tty_error(&display_name));
    }
    let mut child_env = super::direct::minimal_child_env();
    if !child_env.iter().any(|(key, _)| key == "TERM") {
        child_env.push(("TERM".to_string(), "xterm-256color".to_string()));
    }
    child_env.extend(crate::process::exec::env_overlay::snapshot());
    if let Some(env) = env {
        child_env.extend(env.iter().cloned());
    }
    child_env.extend(super::direct::forced_child_env());

    let launch = match qaqh_sandbox::prepare_pty_launch(argv, cwd, &child_env, spec) {
        Ok(launch) => launch,
        Err(error) => {
            let code = if error.contains("unavailable") || error.contains("not found") {
                "sandbox_unavailable"
            } else {
                "sandbox_policy_rejected"
            };
            return Err(crate::file::file_mutate::mutation_error_with_retryable(
                code,
                error.clone(),
                Some(false),
                Some("The command was not run outside the sandbox. Fix the sandbox backend/policy/environment issue, or request explicit escalated execution."),
                serde_json::json!({
                    "sandbox": {"stage": "prepare", "code": code, "message": error}
                }),
            ));
        }
    };
    let sandbox_backend = launch.backend;
    let payload_path = launch.payload_path.clone();

    let mut session_spec = qaqh_tool_pty::SessionSpec::new(launch.argv);
    session_spec.cols = 160;
    // B3: outer PTY wrapper gets ONLY the fixed minimal whitelist when present.
    session_spec.env = launch.wrapper_env.unwrap_or(child_env);
    session_spec.cwd = cwd.map(std::path::PathBuf::from);

    let session = match qaqh_tool_pty::spawn_pty(&session_spec) {
        Ok(session) => session,
        Err(error) => {
            if let Some(path) = &payload_path {
                let _ = std::fs::remove_file(path);
            }
            return Ok(failure_output(&display_name, &format!("SPAWN FAILED: {error}")));
        }
    };
    let (io, mut handle) = session.into_parts();
    if let Err(error) = handle.set_pty_writer_nonblocking() {
        let _ = handle.kill_group();
        let _ = handle.wait();
        if let Some(path) = &payload_path {
            let _ = std::fs::remove_file(path);
        }
        return Ok(failure_output(
            &display_name,
            &format!("PTY NONBLOCK FAILED: {error}"),
        ));
    }

    let proc_id = crate::process::process_registry::ProcessRegistry::register(&display_name);

    crate::process::process_registry::ProcessRegistry::attach_pty_session(proc_id, handle.pid, io.writer);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<PumpOutcome>();
    let reader_tool_call_id = tool_call_id.to_string();
    let reader_seq = Arc::new(AtomicU64::new(0));
    let _reader_handle = std::thread::spawn(move || {
        pump_pty_output(
            io.reader,
            progress_tx,
            reader_tool_call_id,
            reader_seq,
            done_tx,
        )
    });

    let deadline = start_time + std::time::Duration::from_secs(timeout_secs);
    let mut exit_code: Option<i32> = None;
    let mut timed_out = false;
    let mut cancelled = false;
    loop {
        match handle.try_wait() {
            Ok(Some(exit)) => {
                exit_code = exit.code;
                break;
            }
            Ok(None) => {
                if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    let _ = handle.kill_group();
                    let _ = handle.wait();
                    cancelled = true;
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = handle.kill_group();
                    let _ = handle.wait();
                    timed_out = true;
                    break;
                }
                // ALLOW-POLL: portable_pty 子进程 try_wait 退出/取消巡检，无阻塞可取消 wait
                std::thread::sleep(POLL_TICK);
            }
            Err(error) => {
                log::warn!("[exec:pty] try_wait failed: {error}");
                let _ = handle.kill_group();
                let _ = handle.wait();
                break;
            }
        }
    }

    handle.close_terminal();

    let join_deadline = std::time::Instant::now() + super::pipe::SEAL_JOIN_BUDGET;
    let outcome = recv_pump(&done_rx, join_deadline).unwrap_or_default();
    let hard_trunc = !outcome.saw_eof;

    crate::process::process_registry::ProcessRegistry::mark_exited(proc_id, exit_code.unwrap_or(-1));

    let injected_secrets: Vec<String> = env
        .map(|pairs| {
            pairs
                .iter()
                .map(|(_, value)| value.clone())
                .filter(|value| value.chars().count() >= 8)
                .collect()
        })
        .unwrap_or_default();
    let cleaned = clean_pty_model_text(&outcome.text, session_spec.cols);
    qaqh_sandbox::record_denial_if_any(
        sandbox_backend,
        exit_code,
        &cleaned,
        tool_call_id,
        &display_name,
        &injected_secrets,
    );
    if hard_trunc {
        log::warn!(
            "[exec:pty] WARN reader did not reach EOF — proc_id={proc_id}, cmd={display_name}, \
             saw_eof={}, captured_bytes={}, omitted_bytes={}, protocol_dropped_bytes={}, \
             exit_code={}, timed_out={timed_out}, cancelled={cancelled} — \
             grandchild holding the PTY slave?; output may be incomplete",
            outcome.saw_eof,
            outcome.bytes,
            outcome.omitted,
            outcome.protocol_dropped,
            exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "none".to_string()),
        );
    }
    let total_chars = cleaned.chars().count();

    let (output_str, truncated) =
        if total_chars > max_output_chars as usize || hard_trunc || outcome.omitted > 0 {
            (char_truncate(&cleaned, max_output_chars), true)
        } else {
            (cleaned.clone(), false)
        };

    let status = if cancelled { "cancelled" } else { "completed" };
    Ok(super::direct::ExecOutput {
        status: status.to_string(),
        command: display_name,
        exit_code,
        output: output_str,

        stdout: outcome.text,
        stderr: String::new(),
        truncated,
        timed_out,
        cancelled,
        process_id: Some(proc_id),
        output_omitted_bytes: outcome.omitted as u64,
        protocol_dropped_bytes: outcome.protocol_dropped,
    })
}

#[cfg(windows)]
fn windows_sandbox_tty_error(display_name: &str) -> ToolExecutionError {
    crate::file::file_mutate::mutation_error_with_retryable(
        super::mxc_support::CODE_SANDBOX_TTY_UNSUPPORTED,
        format!(
            "tty=true is not available for MXC-sandboxed execution ({display_name}): the Windows MXC ProcessContainer backend exposes pipes only"
        ),
        Some(false),
        Some(
            "Retry with tty=false to run inside the MXC sandbox, or request explicit escalated (unsandboxed) execution for a real ConPTY session.",
        ),
        serde_json::json!({
            "sandbox": {"stage": "prepare", "code": "pty_unsupported", "tty": true}
        }),
    )
}

fn failure_output(command: &str, message: &str) -> super::direct::ExecOutput {
    super::direct::ExecOutput {
        status: "completed".to_string(),
        command: command.to_string(),
        exit_code: Some(-1),
        output: message.to_string(),
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
        cancelled: false,
        process_id: None,
        output_omitted_bytes: 0,
        protocol_dropped_bytes: 0,
    }
}

#[derive(Default)]
struct PumpOutcome {
    saw_eof: bool,

    text: String,

    bytes: usize,

    omitted: usize,

    protocol_dropped: u64,
}

fn recv_pump(
    rx: &std::sync::mpsc::Receiver<PumpOutcome>,
    deadline: std::time::Instant,
) -> Option<PumpOutcome> {
    let now = std::time::Instant::now();
    if now >= deadline {
        return None;
    }
    rx.recv_timeout(deadline - now).ok()
}

const FRAME_FLUSH_BYTES: usize = 64 * 1024;

const FRAME_FLUSH_WINDOW: std::time::Duration = std::time::Duration::from_millis(50);

fn pump_pty_output(
    mut reader: Box<dyn std::io::Read + Send>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: String,
    seq: Arc<AtomicU64>,
    done_tx: std::sync::mpsc::Sender<PumpOutcome>,
) {
    let mut capture = super::head_tail::HeadTailBuffer::default();
    let mut pending_utf8 = Vec::new();
    let mut frame: Vec<u8> = Vec::with_capacity(FRAME_FLUSH_BYTES);
    let mut window_start: Option<std::time::Instant> = None;
    let mut saw_eof = false;

    let mut flush_frame = |frame: &mut Vec<u8>, window_start: &mut Option<std::time::Instant>| {
        if frame.is_empty() {
            return;
        }
        super::pipe::forward_progress(
            &mut pending_utf8,
            frame,
            progress_tx.as_ref(),
            &tool_call_id,
            ExecOutputStream::Stdout,
            &seq,
            None,
        );
        frame.clear();
        *window_start = None;
    };

    let mut buf = vec![0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                saw_eof = true;
                break;
            }
            Ok(n) => {
                capture.push_bytes(&buf[..n]);
                frame.extend_from_slice(&buf[..n]);
                if frame.len() >= FRAME_FLUSH_BYTES {
                    flush_frame(&mut frame, &mut window_start);
                } else {
                    let start = *window_start.get_or_insert_with(std::time::Instant::now);
                    if start.elapsed() >= FRAME_FLUSH_WINDOW {
                        flush_frame(&mut frame, &mut window_start);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    flush_frame(&mut frame, &mut window_start);
    if !pending_utf8.is_empty() {
        let tail = String::from_utf8_lossy(&pending_utf8).into_owned();
        super::pipe::send_progress(
            progress_tx.as_ref(),
            &tool_call_id,
            ExecOutputStream::Stdout,
            &seq,
            tail.clone(),
        );
    }
    let protocol_dropped = progress_tx
        .as_ref()
        .map(|tx| tx.dropped_bytes())
        .unwrap_or(0);
    let _ = done_tx.send(PumpOutcome {
        saw_eof,
        text: capture.to_text(),
        bytes: capture.total_bytes(),
        omitted: capture.omitted_bytes(),
        protocol_dropped,
    });
}
