use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use rquickjs::{AsyncContext, Object, Value};
use tokio::sync::watch;

use crate::ptc::contract::{summarize_detail, throw_tool_call_error};

type ToolFnFuture<'js> = Pin<Box<dyn Future<Output = rquickjs::Result<Value<'js>>> + 'js>>;

fn tool_fn<'js>(
    state: Arc<BridgeState>,
    tool: String,
) -> impl Fn(Value<'js>) -> ToolFnFuture<'js> + 'js {
    move |args: Value<'js>| {
        let state = Arc::clone(&state);
        let tool = tool.clone();
        Box::pin(execute_subcall(state, tool, args))
    }
}

pub trait ToolHost: Send + Sync + 'static {
    fn tool_names(&self) -> Vec<String>;

    fn call(
        &self,
        call_id: &str,
        tool: &str,
        args: serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>>;
}

pub const DEFAULT_MAX_SUBCALLS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubCallRecord {
    pub call_id: String,
    pub tool: String,
    pub ok: bool,
    pub failure_code: Option<String>,
    pub failure_summary: Option<String>,
}

struct BridgeState {
    host: Arc<dyn ToolHost>,
    parent_call_id: String,
    seq: AtomicU64,
    max_subcalls: usize,
    interrupt_flag: Arc<AtomicBool>,
    limit_exceeded: Arc<AtomicBool>,
    abort_tx: watch::Sender<bool>,
    epoch: Arc<AtomicU64>,
    run_epoch: u64,
    records: Mutex<Vec<SubCallRecord>>,
}

impl BridgeState {
    fn epoch_valid(&self) -> bool {
        self.epoch.load(Ordering::Acquire) == self.run_epoch
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn call_id_for(&self, seq: u64) -> String {
        format!("{}:ptc:{}", self.parent_call_id, seq)
    }

    fn record(
        &self,
        call_id: String,
        tool: &str,
        ok: bool,
        failure_code: Option<String>,
        failure_summary: Option<String>,
    ) {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(SubCallRecord {
                call_id,
                tool: tool.to_string(),
                ok,
                failure_code,
                failure_summary,
            });
    }
}

pub struct ToolBridge {
    state: Arc<BridgeState>,
}

impl ToolBridge {
    pub fn new(
        host: Arc<dyn ToolHost>,
        parent_call_id: impl Into<String>,
        max_subcalls: usize,
        interrupt_flag: Arc<AtomicBool>,
        limit_exceeded: Arc<AtomicBool>,
        abort_tx: watch::Sender<bool>,
        epoch: Arc<AtomicU64>,
        run_epoch: u64,
    ) -> Self {
        Self {
            state: Arc::new(BridgeState {
                host,
                parent_call_id: parent_call_id.into(),
                seq: AtomicU64::new(0),
                max_subcalls: max_subcalls.max(1),
                interrupt_flag,
                limit_exceeded,
                abort_tx,
                epoch,
                run_epoch,
                records: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn take_records(&self) -> Vec<SubCallRecord> {
        std::mem::take(&mut self.state.records.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn attempted_subcalls(&self) -> u64 {
        self.state.seq.load(Ordering::Relaxed)
    }

    pub async fn install(&self, ctx: &AsyncContext) -> rquickjs::Result<()> {
        let names = self.state.host.tool_names();
        let state = Arc::clone(&self.state);
        ctx.async_with(async move |js_ctx| {
            let tools: Object = js_ctx.eval("Object.create(null)")?;
            for name in names {
                let state = Arc::clone(&state);
                let tool_name = name.clone();
                let function = rquickjs::Function::new(
                    js_ctx.clone(),
                    rquickjs::function::Async(tool_fn(state, tool_name)),
                )?;
                tools.set(name.as_str(), function)?;
            }
            js_ctx.globals().set("tools", tools)?;
            Ok(())
        })
        .await
        .map_err(|_job_error| rquickjs::Error::Exception)
        .and_then(|inner| inner)
    }
}

async fn execute_subcall<'js>(
    state: Arc<BridgeState>,
    tool: String,
    args: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let ctx = args.ctx().clone();
    let seq = state.next_seq();
    let call_id = state.call_id_for(seq);

    if !state.epoch_valid() {
        let failure = ToolFailure::new(
            ErrorStage::Cancelled,
            ToolErrorCode::cancelled(),
            ErrorDetail::SandboxBlocked {
                reason: "run epoch expired; discarding stale subcall".to_string(),
            },
        );
        return Err(throw_tool_call_error(&ctx, &tool, &failure));
    }

    if seq as usize > state.max_subcalls {
        state.limit_exceeded.store(true, Ordering::Release);
        state.interrupt_flag.store(true, Ordering::Release);
        let _ = state.abort_tx.send(true);
        let failure = ToolFailure::new(
            ErrorStage::Policy,
            ToolErrorCode::policy_denied(),
            ErrorDetail::PolicyDenied {
                reason: format!(
                    "run_code exceeded its limit of {} tool calls (call {seq} was not dispatched); check loop termination or split work into smaller calls",
                    state.max_subcalls
                ),
            },
        );
        return Err(throw_tool_call_error(&ctx, &tool, &failure));
    }

    let args_value: serde_json::Value = if args.is_undefined() || args.is_null() {
        serde_json::json!({})
    } else {
        let raw = match ctx.json_stringify(args.clone())? {
            Some(text) => text.to_string()?,
            None => {
                let failure = ToolFailure::new(
                    ErrorStage::ArgsDecode,
                    ToolErrorCode::field_violation(),
                    ErrorDetail::FieldViolation {
                        field: "args".to_string(),
                        reason: "tool arguments must be a JSON object (e.g. `{ ... }`)".to_string(),
                    },
                );
                state.record(
                    call_id,
                    &tool,
                    false,
                    Some(failure.code.as_str().to_string()),
                    Some(summarize_detail(&failure.detail)),
                );
                return Err(throw_tool_call_error(&ctx, &tool, &failure));
            }
        };
        match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            Ok(_) => {
                let failure = ToolFailure::new(
                    ErrorStage::ArgsDecode,
                    ToolErrorCode::field_violation(),
                    ErrorDetail::FieldViolation {
                        field: "args".to_string(),
                        reason: "tool arguments must be a JSON object (e.g. `{ ... }`)".to_string(),
                    },
                );
                state.record(
                    call_id,
                    &tool,
                    false,
                    Some(failure.code.as_str().to_string()),
                    Some(summarize_detail(&failure.detail)),
                );
                return Err(throw_tool_call_error(&ctx, &tool, &failure));
            }
            Err(error) => {
                let failure = ToolFailure::new(
                    ErrorStage::ArgsDecode,
                    ToolErrorCode::field_violation(),
                    ErrorDetail::FieldViolation {
                        field: "args".to_string(),
                        reason: format!("invalid JSON arguments: {error}"),
                    },
                );
                state.record(
                    call_id,
                    &tool,
                    false,
                    Some(failure.code.as_str().to_string()),
                    Some(summarize_detail(&failure.detail)),
                );
                return Err(throw_tool_call_error(&ctx, &tool, &failure));
            }
        }
    };

    let result = state.host.call(&call_id, &tool, args_value).await;
    if !state.epoch_valid() {
        let failure = ToolFailure::new(
            ErrorStage::Cancelled,
            ToolErrorCode::cancelled(),
            ErrorDetail::SandboxBlocked {
                reason: "run epoch expired; discarding stale tool result".to_string(),
            },
        );
        return Err(throw_tool_call_error(&ctx, &tool, &failure));
    }
    match result {
        Ok(value_json) => {
            state.record(call_id, &tool, true, None, None);
            let text = serde_json::to_string(&value_json).map_err(|error| rquickjs::Error::FromJs {
                from: "json",
                to: "string",
                message: Some(error.to_string()),
            })?;
            ctx.json_parse(text)
        }
        Err(failure) => {
            state.record(
                call_id,
                &tool,
                false,
                Some(failure.code.as_str().to_string()),
                Some(summarize_detail(&failure.detail)),
            );
            Err(throw_tool_call_error(&ctx, &tool, &failure))
        }
    }
}
