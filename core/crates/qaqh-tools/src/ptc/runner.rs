use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use rquickjs::Value;
use serde_json::Value as Json;

use crate::ptc::bridge::{SubCallRecord, ToolBridge, ToolHost};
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhandledToolError {
    pub tool: Option<String>,
    pub stage: Option<String>,
    pub code: Option<String>,
    pub retryable: Option<bool>,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFailureKind {
    ToolErrorUnhandled,
    JsException,
    Timeout,
    Cancelled,
    OutOfMemory,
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
) -> Result<RunReport, ToolFailure> {
    let started = Instant::now();
    let js = strip_function_body_ts(user_code).map_err(|failure| failure.into_tool_failure())?;

    let initialized = sandbox.state_is_initialized().await.map_err(sandbox_fault)?;
    if options.reset_state || !initialized {
        sandbox.reset_state().await.map_err(sandbox_fault)?;
    }
    sandbox.install_console().await.map_err(sandbox_fault)?;

    let bridge = ToolBridge::new(host, &options.parent_call_id);
    bridge
        .install(sandbox.context())
        .await
        .map_err(sandbox_fault)?;

    let interrupt_flag = Arc::clone(&sandbox.interrupt_flag);
    interrupt_flag.store(false, Ordering::Relaxed);

    let watchdog_timeout = options.timeout;
    let watchdog_flag = Arc::clone(&interrupt_flag);
    let pause_depth = options.pause_depth.clone();
    let cancel_flag = options.cancel.clone();
    let cancelled_by_user = Arc::new(AtomicBool::new(false));
    let cancelled_ref = Arc::clone(&cancelled_by_user);
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let watchdog = std::thread::spawn(move || {
        let tick = Duration::from_millis(25);
        let mut active_elapsed = Duration::ZERO;
        loop {
            if cancel_flag.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled_ref.store(true, Ordering::Relaxed);
                watchdog_flag.store(true, Ordering::Relaxed);
                break;
            }
            if pause_depth
                .as_ref()
                .is_none_or(|p| p.load(Ordering::Acquire) == 0)
            {
                active_elapsed = active_elapsed.saturating_add(tick);
                if active_elapsed >= watchdog_timeout {
                    watchdog_flag.store(true, Ordering::Relaxed);
                    break;
                }
            }
            match done_rx.recv_timeout(tick) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    });

    let raw = execute_in_vm(sandbox, &js).await;
    let _ = done_tx.send(());
    let _ = watchdog.join();

    let was_cancelled = cancelled_by_user.load(Ordering::Relaxed);
    let outcome = classify_and_finalize(sandbox, raw, was_cancelled).await;
    let subcalls = bridge.take_records();
    let console = sandbox.take_console();
    Ok(RunReport {
        outcome,
        subcalls,
        console,
        elapsed: started.elapsed(),
    })
}

async fn execute_in_vm(sandbox: &Sandbox, js: &str) -> Result<Option<Json>, rquickjs::Error> {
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
                Ok(promise) => promise.into_future::<Value>().await?,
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
            (text, view_tool_call_error(&value).map(to_unhandled))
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
        hint: view.hint,
    }
}

async fn classify_and_finalize(
    sandbox: &Sandbox,
    result: Result<Option<Json>, rquickjs::Error>,
    was_cancelled: bool,
) -> RunOutcome {
    match result {
        Ok(value) => RunOutcome::Completed {
            value,
            state_reset: false,
        },
        Err(rquickjs::Error::Exception) => {
            let (text, tool_error) = catch_exception(sandbox).await;
            let _ = sandbox.clear_state().await;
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
            RunOutcome::Failed {
                kind,
                message: text,
                tool_error,
                state_reset: true,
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
