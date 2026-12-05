use std::sync::{Arc, Mutex};

use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolFailure, project_model_failure};
use rquickjs::{Ctx, Function, Object, Value};
use serde_json::{Value as Json, json};

pub const TOOL_CALL_ERROR_NAME: &str = "ToolCallError";
const MAKE_TOOL_CALL_ERROR_FN: &str = "__qaq_make_tool_error__";

pub fn install_tool_call_error_class<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    ctx.eval::<(), _>(
        r#"
        if (typeof globalThis.ToolCallError !== "function") {
            globalThis.ToolCallError = class ToolCallError extends Error {
                constructor(props) {
                    super(props && typeof props.message === "string" ? props.message : "ToolCallError");
                    this.name = "ToolCallError";
                    if (props && typeof props === "object") {
                        Object.assign(this, props);
                    }
                }
            };
        }
        if (typeof globalThis.__qaq_make_tool_error__ !== "function") {
            Object.defineProperty(globalThis, "__qaq_make_tool_error__", {
                value: (props) => new globalThis.ToolCallError(props),
                writable: false,
                enumerable: false,
                configurable: false
            });
        }
        "#,
    )
}

fn detail_to_json(detail: &ErrorDetail) -> Json {
    use ErrorDetail::*;
    match detail {
        FieldViolation { field, reason } => json!({
            "kind": "field_violation", "field": field, "reason": reason,
        }),
        TextMismatch { path, reason } => json!({
            "kind": "text_mismatch", "path": path, "reason": reason,
        }),
        PathOutsideWorkspace { path } => json!({
            "kind": "path_outside_workspace", "path": path,
        }),
        SandboxBlocked { reason } => json!({ "kind": "sandbox_blocked", "reason": reason }),
        PolicyDenied { reason } => json!({ "kind": "policy_denied", "reason": reason }),
        ProcessExited { exit_code } => json!({
            "kind": "process_exited", "exit_code": exit_code,
        }),
        SkippedAfterFailure { cause_call_id } => json!({
            "kind": "skipped_after_prior_failure", "cause_call_id": cause_call_id,
        }),
        McpFault { server, tool, kind } => json!({
            "kind": "mcp_fault",
            "server": server,
            "tool": tool,
            "mcp_kind": serde_json::to_string(kind).unwrap_or_default().trim_matches('"'),
        }),
        BlobStoreFault { reason } => json!({ "kind": "blob_store_fault", "reason": reason }),
        ResourceMissing { path } => json!({ "kind": "resource_missing", "path": path }),
        IoFault { reason } => json!({ "kind": "io_fault", "reason": reason }),
        ResourceOom {
            scope,
            peak_rss_bytes,
        } => json!({
            "kind": "resource_oom",
            "scope": scope,
            "peak_rss_bytes": peak_rss_bytes,
        }),
    }
}

pub const DEFAULT_CONSOLE_MAX_BYTES: usize = 24 * 1024;
pub const DEFAULT_CONSOLE_MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone)]
pub struct ConsoleSink {
    lines: Vec<String>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    truncated: bool,
}

impl Default for ConsoleSink {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            bytes: 0,
            max_bytes: DEFAULT_CONSOLE_MAX_BYTES,
            max_entries: DEFAULT_CONSOLE_MAX_ENTRIES,
            truncated: false,
        }
    }
}

impl ConsoleSink {
    pub fn push(&mut self, line: String) {
        if self.truncated {
            return;
        }
        if self.lines.len() >= self.max_entries {
            self.truncated = true;
            return;
        }
        let remaining = self.max_bytes.saturating_sub(self.bytes);
        if remaining == 0 {
            self.truncated = true;
            return;
        }
        if line.len() <= remaining {
            self.bytes += line.len();
            self.lines.push(line);
        } else {
            let mut end = remaining;
            while end > 0 && !line.is_char_boundary(end) {
                end -= 1;
            }
            if end > 0 {
                self.bytes += end;
                self.lines.push(line[..end].to_string());
            }
            self.truncated = true;
        }
    }

    pub fn take(&mut self) -> (Vec<String>, bool) {
        let lines = std::mem::take(&mut self.lines);
        let truncated = self.truncated;
        self.bytes = 0;
        self.truncated = false;
        (lines, truncated)
    }
}

pub fn summarize_detail(detail: &ErrorDetail) -> String {
    match detail {
        ErrorDetail::FieldViolation { field, reason } => {
            format!("field `{field}`: {reason}")
        }
        ErrorDetail::TextMismatch { path, reason } => {
            format!("text mismatch at {path}: {reason}")
        }
        ErrorDetail::PathOutsideWorkspace { path } => format!("path outside workspace: {path}"),
        ErrorDetail::SandboxBlocked { reason } => format!("sandbox blocked: {reason}"),
        ErrorDetail::PolicyDenied { reason } => format!("policy denied: {reason}"),
        ErrorDetail::ProcessExited { exit_code } => format!("process exited with code {exit_code}"),
        ErrorDetail::SkippedAfterFailure { cause_call_id } => {
            format!("skipped after failure of {cause_call_id}")
        }
        ErrorDetail::McpFault {
            server,
            tool,
            kind,
        } => format!("mcp fault at {server}/{tool}: {kind:?}"),
        ErrorDetail::BlobStoreFault { reason } => format!("blob store fault: {reason}"),
        ErrorDetail::ResourceMissing { path } => format!("resource missing: {path}"),
        ErrorDetail::ResourceOom {
            scope,
            peak_rss_bytes,
        } => match peak_rss_bytes {
            Some(bytes) => format!(
                "OOM killed (scope={scope}, peak={:.2} GiB)",
                *bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ),
            None => format!("OOM killed (scope={scope})"),
        },
        ErrorDetail::IoFault { reason } => reason.clone(),
    }
}

pub fn throw_tool_call_error<'js>(
    ctx: &Ctx<'js>,
    tool: &str,
    failure: &ToolFailure,
) -> rquickjs::Error {
    let model = project_model_failure(failure);
    let stage = serde_json::to_string(&model.stage).unwrap_or_default();

    let error = match Object::new(ctx.clone()) {
        Ok(object) => object,
        Err(error) => return error,
    };
    if let Err(error) = error.set("name", TOOL_CALL_ERROR_NAME) {
        return error;
    }
    if let Err(error) = error.set("tool", tool) {
        return error;
    }
    if let Err(error) = error.set("stage", stage.trim_matches('"')) {
        return error;
    }
    if let Err(error) = error.set("code", model.code.as_str()) {
        return error;
    }
    if let Err(error) = error.set("retryable", model.retryable) {
        return error;
    }
    let detail_text = serde_json::to_string(&detail_to_json(&model.detail)).unwrap_or_default();
    match ctx.json_parse(detail_text) {
        Ok(value) => {
            if let Err(error) = error.set("detail", value) {
                return error;
            }
        }
        Err(error) => return error,
    }
    let hint_text = model
        .recovery_hint
        .as_deref()
        .filter(|h| !h.is_empty())
        .map(str::to_owned);
    if let Err(error) = error.set("hint", hint_text.clone()) {
        return error;
    }
    let summary = summarize_detail(&model.detail);
    let mut message = format!(
        "tool `{tool}` failed: stage={} code={} ({summary})",
        model.stage.stage_debug(),
        model.code
    );
    if let Some(hint) = hint_text.as_deref() {
        message.push_str(&format!(" — hint: {hint}"));
    }
    if let Err(error) = error.set("message", message) {
        return error;
    }
    let value = if let Ok(make_fn) = ctx.globals().get::<_, Function>(MAKE_TOOL_CALL_ERROR_FN) {
        match make_fn.call::<_, Value>((error.clone(),)) {
            Ok(inst) => inst,
            Err(_) => error.into_value(),
        }
    } else {
        error.into_value()
    };
    ctx.throw(value)
}

pub struct ToolCallErrorView {
    pub tool: Option<String>,
    pub stage: Option<String>,
    pub code: Option<String>,
    pub retryable: Option<bool>,
    pub detail: Option<Json>,
    pub hint: Option<String>,
}

pub fn view_tool_call_error<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> Option<ToolCallErrorView> {
    let object = value.as_object()?;
    let name: Option<String> = object.get("name").ok()?;
    if name.as_deref() != Some(TOOL_CALL_ERROR_NAME) {
        return None;
    }
    let detail = object
        .get::<_, Value<'js>>("detail")
        .ok()
        .and_then(|v| ctx.json_stringify(v).ok().flatten())
        .and_then(|s| s.to_string().ok())
        .and_then(|raw| serde_json::from_str::<Json>(&raw).ok());
    let hint = object
        .get::<_, Option<String>>("hint")
        .ok()
        .flatten()
        .filter(|h| !h.is_empty());
    Some(ToolCallErrorView {
        tool: object.get("tool").ok(),
        stage: object.get("stage").ok(),
        code: object.get("code").ok(),
        retryable: object.get("retryable").ok(),
        detail,
        hint,
    })
}

trait StageDebug {
    fn stage_debug(&self) -> &'static str;
}

impl StageDebug for ErrorStage {
    fn stage_debug(&self) -> &'static str {
        match self {
            ErrorStage::Registry => "Registry",
            ErrorStage::Policy => "Policy",
            ErrorStage::ArgsDecode => "ArgsDecode",
            ErrorStage::Permission => "Permission",
            ErrorStage::Sandbox => "Sandbox",
            ErrorStage::Scheduler => "Scheduler",
            ErrorStage::Execution => "Execution",
            ErrorStage::Timeout => "Timeout",
            ErrorStage::Cancelled => "Cancelled",
            ErrorStage::Transport => "Transport",
            ErrorStage::Resource => "Resource",
        }
    }
}

pub fn console_function<'js>(
    ctx: &Ctx<'js>,
    sink: &Arc<Mutex<ConsoleSink>>,
    level: &'static str,
) -> rquickjs::Result<Function<'js>> {
    let sink = Arc::clone(sink);
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, parts: rquickjs::function::Rest<Value<'js>>| -> rquickjs::Result<()> {
            let mut line = String::new();
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    line.push(' ');
                }
                if let Some(text) = part.as_string() {
                    line.push_str(&text.to_string()?);
                } else if let Some(text) = ctx.json_stringify(part.clone())? {
                    line.push_str(&text.to_string()?);
                } else {
                    line.push_str("<unserializable>");
                }
            }
            sink.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("[{level}] {line}"));
            Ok(())
        },
    )
}
