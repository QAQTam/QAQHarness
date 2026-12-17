use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use rquickjs::Value;
use serde_json::Value as Json;
use tokio::sync::watch;

use crate::ptc::bridge::{DEFAULT_MAX_SUBCALLS, SubCallRecord, ToolBridge, ToolHost};
use crate::ptc::contract::view_tool_call_error;
use crate::ptc::sandbox::{Sandbox, STATE_GLOBAL};
use crate::ptc::strip::strip_function_body_ts;

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub timeout: Duration,
    pub reset_state: bool,
    pub parent_call_id: String,
    pub pause_depth: Option<Arc<AtomicUsize>>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub max_subcalls: Option<usize>,
    /// Set by the runner when a timeout/cancel interrupts the run. The engine host
    /// observes this to cancel in-flight tool operations; stale results are dropped
    /// via the run epoch.
    pub run_abort: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhandledToolError {
    pub tool: Option<String>,
    pub stage: Option<String>,
    pub code: Option<String>,
    pub retryable: Option<bool>,
    pub detail: Option<Json>,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFailureKind {
    ToolErrorUnhandled,
    JsException,
    Timeout,
    Cancelled,
    OutOfMemory,
    SubcallLimitExceeded,
}

#[derive(Debug)]
pub enum RunOutcome {
    Completed {
        value: Option<Json>,
        state_reset: bool,
    },
    Failed {
        kind: RunFailureKind,
        message: String,
        tool_error: Option<UnhandledToolError>,
        state_reset: bool,
    },
}

#[derive(Debug)]
pub struct RunReport {
    pub outcome: RunOutcome,
    pub subcalls: Vec<SubCallRecord>,
    pub console: Vec<String>,
    pub console_truncated: bool,
    /// Top-level `__qaq_state` keys reassigned/deleted during this run (hint only;
    /// nested mutations are not tracked).
    pub state_dirty_keys: Vec<String>,
    /// Compact `key(type[,len])` listing of current state, when requested by
    /// the run (reset/failure). Bounded in length.
    pub state_summary: Option<String>,
    pub elapsed: Duration,
}

fn sandbox_fault(reason: impl std::fmt::Display) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Sandbox,
        ToolErrorCode::sandbox_blocked(),
        ErrorDetail::SandboxBlocked {
            reason: reason.to_string(),
        },
    )
}

#[allow(clippy::result_large_err)]
pub async fn run_function_body(
    sandbox: &Sandbox,
    host: Arc<dyn ToolHost>,
    user_code: &str,
    options: &RunOptions,
    epoch: Arc<AtomicU64>,
) -> Result<RunReport, ToolFailure> {
    let started = Instant::now();
    let js = strip_function_body_ts(user_code).map_err(|failure| failure.into_tool_failure())?;
    let run_epoch = epoch.fetch_add(1, Ordering::AcqRel) + 1;

    let initialized = sandbox.state_is_initialized().await.map_err(sandbox_fault)?;
    if options.reset_state || !initialized {
        sandbox.reset_state().await.map_err(sandbox_fault)?;
    }
    // Refresh the Proxy and clear the dirty-key log for this run.
    sandbox.install_state_proxy().await.map_err(sandbox_fault)?;
    sandbox.install_console().await.map_err(sandbox_fault)?;

    let max_subcalls = options.max_subcalls.unwrap_or(DEFAULT_MAX_SUBCALLS).max(1);
    let interrupt_flag = Arc::clone(&sandbox.interrupt_flag);
    interrupt_flag.store(false, Ordering::Release);
    let limit_exceeded = Arc::new(AtomicBool::new(false));
    let (abort_tx, abort_rx) = watch::channel(false);

    let bridge = ToolBridge::new(
        host,
        &options.parent_call_id,
        max_subcalls,
        Arc::clone(&interrupt_flag),
        Arc::clone(&limit_exceeded),
        abort_tx.clone(),
        Arc::clone(&epoch),
        run_epoch,
    );
    bridge
        .install(sandbox.context())
        .await
        .map_err(sandbox_fault)?;

    let watchdog_timeout = options.timeout;
    let watchdog_flag = Arc::clone(&interrupt_flag);
    let watchdog_abort = abort_tx;
    let pause_depth = options.pause_depth.clone();
    let cancel_flag = options.cancel.clone();
    let run_abort = options.run_abort.clone();
    let cancelled_by_user = Arc::new(AtomicBool::new(false));
    let cancelled_ref = Arc::clone(&cancelled_by_user);
    let timed_out_by_watchdog = Arc::new(AtomicBool::new(false));
    let timed_out_ref = Arc::clone(&timed_out_by_watchdog);
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let watchdog = std::thread::spawn(move || {
        let tick = Duration::from_millis(25);
        let mut active_elapsed = Duration::ZERO;
        loop {
            if cancel_flag.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled_ref.store(true, Ordering::Release);
                watchdog_flag.store(true, Ordering::Release);
                if let Some(abort) = run_abort.as_ref() {
                    abort.store(true, Ordering::Release);
                }
                let _ = watchdog_abort.send(true);
                break;
            }
            if pause_depth
                .as_ref()
                .is_none_or(|p| p.load(Ordering::Acquire) == 0)
            {
                active_elapsed = active_elapsed.saturating_add(tick);
                if active_elapsed >= watchdog_timeout {
                    timed_out_ref.store(true, Ordering::Release);
                    watchdog_flag.store(true, Ordering::Release);
                    if let Some(abort) = run_abort.as_ref() {
                        abort.store(true, Ordering::Release);
                    }
                    let _ = watchdog_abort.send(true);
                    break;
                }
            }
            match done_rx.recv_timeout(tick) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    });

    let raw = execute_in_vm(sandbox, &js, abort_rx).await;
    let _ = done_tx.send(());
    let _ = watchdog.join();
    interrupt_flag.store(false, Ordering::Release);

    let was_cancelled = cancelled_by_user.load(Ordering::Acquire);
    let was_timed_out = timed_out_by_watchdog.load(Ordering::Acquire);
    let hit_subcall_limit = limit_exceeded.load(Ordering::Acquire);
    let attempted = bridge.attempted_subcalls();
    let outcome = classify_and_finalize(
        sandbox,
        raw,
        was_cancelled,
        was_timed_out,
        hit_subcall_limit,
        max_subcalls,
        attempted,
    )
    .await;
    // Retire the run epoch so any in-flight tool op resolving later is discarded.
    epoch.store(run_epoch.wrapping_add(1), Ordering::Release);
    let subcalls = bridge.take_records();
    let (console, console_truncated) = sandbox.take_console();
    let state_dirty_keys = sandbox.take_dirty_state_keys().await;
    let state_summary = sandbox.describe_state().await;
    Ok(RunReport {
        outcome,
        subcalls,
        console,
        console_truncated,
        state_dirty_keys,
        state_summary,
        elapsed: started.elapsed(),
    })
}

async fn execute_in_vm(
    sandbox: &Sandbox,
    js: &str,
    mut abort_rx: watch::Receiver<bool>,
) -> Result<Option<Json>, rquickjs::Error> {
    let js = js.to_string();
    sandbox
        .context()
        .async_with(async move |js_ctx| {
            js_ctx.eval::<(), String>(js)?;
            let entry: rquickjs::Function = js_ctx.globals().get("__qaq_main__")?;
            let state: Value = js_ctx.globals().get(STATE_GLOBAL)?;
            let tools: Value = js_ctx.globals().get("tools")?;
            let console: Value = js_ctx.globals().get("console")?;
            let returned: Value = entry.call((tools, state, console))?;
            let resolved: Value = match returned.try_into_promise() {
                Ok(promise) => {
                    tokio::select! {
                        biased;
                        _ = abort_rx.wait_for(|aborted| *aborted) => {
                            return Err(rquickjs::Error::Exception);
                        }
                        res = promise.into_future::<Value>() => res?,
                    }
                }
                Err(value) => value,
            };
            value_to_json(&js_ctx, resolved)
        })
        .await
        .map_err(|_job_error| rquickjs::Error::Exception)
        .and_then(|inner| inner)
}

async fn catch_exception(sandbox: &Sandbox) -> (String, Option<UnhandledToolError>) {
    sandbox
        .context()
        .async_with(async |js_ctx| {
            let value = js_ctx.catch();
            let object = value.as_object();
            let name: Option<String> = object.and_then(|o| o.get("name").ok());
            let message: Option<String> = object.and_then(|o| o.get("message").ok());
            let text = match (name, message) {
                (Some(name), Some(message)) => format!("{name}: {message}"),
                (None, Some(message)) => message,
                (Some(name), None) => name,
                (None, None) => format!("exception: {value:?}"),
            };
            (text, view_tool_call_error(&js_ctx, &value).map(to_unhandled))
        })
        .await
        .unwrap_or_else(|_job_error| ("job exception".to_string(), None))
}

fn to_unhandled(view: crate::ptc::contract::ToolCallErrorView) -> UnhandledToolError {
    UnhandledToolError {
        tool: view.tool,
        stage: view.stage,
        code: view.code,
        retryable: view.retryable,
        detail: view.detail,
        hint: view.hint,
    }
}

async fn classify_and_finalize(
    sandbox: &Sandbox,
    result: Result<Option<Json>, rquickjs::Error>,
    was_cancelled: bool,
    was_timed_out: bool,
    hit_subcall_limit: bool,
    max_subcalls: usize,
    attempted_subcalls: u64,
) -> RunOutcome {
    if hit_subcall_limit {
        let _ = sandbox.clear_state().await;
        return RunOutcome::Failed {
            kind: RunFailureKind::SubcallLimitExceeded,
            message: format!(
                "run_code exceeded its limit of {max_subcalls} tool calls (call {attempted_subcalls} was not dispatched); the program may contain an infinite loop — check loop termination or split work into smaller run_code calls"
            ),
            tool_error: None,
            state_reset: true,
        };
    }
    if was_cancelled {
        let _ = sandbox.clear_state().await;
        return RunOutcome::Failed {
            kind: RunFailureKind::Cancelled,
            message: "run_code cancelled".to_string(),
            tool_error: None,
            state_reset: true,
        };
    }
    if was_timed_out {
        let _ = sandbox.clear_state().await;
        return RunOutcome::Failed {
            kind: RunFailureKind::Timeout,
            message: "InternalError: interrupted (timeout)".to_string(),
            tool_error: None,
            state_reset: true,
        };
    }
    match result {
        Ok(value) => RunOutcome::Completed {
            value,
            state_reset: false,
        },
        Err(rquickjs::Error::Exception) => {
            let (text, tool_error) = catch_exception(sandbox).await;
            let kind = if tool_error.is_some() {
                RunFailureKind::ToolErrorUnhandled
            } else if text.contains("interrupted") {
                if was_cancelled {
                    RunFailureKind::Cancelled
                } else {
                    RunFailureKind::Timeout
                }
            } else if text.contains("out of memory") || text.contains("memory") {
                RunFailureKind::OutOfMemory
            } else {
                RunFailureKind::JsException
            };
            // ADR-0071: model-owned state survives JS/tool errors, but OOM is an
            // engine-level failure and still clears state.
            let state_reset = if matches!(kind, RunFailureKind::OutOfMemory) {
                let _ = sandbox.clear_state().await;
                true
            } else {
                false
            };
            RunOutcome::Failed {
                kind,
                message: text,
                tool_error,
                state_reset,
            }
        }
        Err(error) => {
            let _ = sandbox.clear_state().await;
            RunOutcome::Failed {
                kind: RunFailureKind::JsException,
                message: error.to_string(),
                tool_error: None,
                state_reset: true,
            }
        }
    }
}

fn value_to_json<'js>(
    js_ctx: &rquickjs::Ctx<'js>,
    value: Value<'js>,
) -> rquickjs::Result<Option<Json>> {
    if value.is_undefined() {
        return Ok(None);
    }
    match js_ctx.json_stringify(value)? {
        Some(text) => {
            let raw = text.to_string()?;
            Ok(Some(serde_json::from_str(&raw).unwrap_or(Json::Null)))
        }
        None => Ok(Some(Json::Null)),
    }
}
