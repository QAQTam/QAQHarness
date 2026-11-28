//! 强类型 `ToolCallError` 契约（ADR-0049 §决策六·11 + 执行计划 §四.3）：
//! 脚本内 `await tools.xxx(args)` 失败时 reject 的 JS 错误对象字段，**直接投影**
//! 自冻结契约 `qaqh-tool-core::v2::ToolFailure` 的模型面
//! [`ModelToolFailure`]（物理剔除仅审计可见的 `internal_cause_chain`）。
//!
//! JS 只读字段（冻结，模型据此写 `if` 线）：
//! - `name: "ToolCallError"`（判别标识，`instanceof` 不可靠——跨 realm 用名字）；
//! - `tool: string`（失败的工具名）；
//! - `stage: ErrorStage`（10 阶段闭集的 wire 名，如 `"Execution"` / `"ArgsDecode"`）；
//! - `code: string`（稳定 snake_case 机器码，如 `"text_mismatch"`）；
//! - `retryable: boolean`（值不值得重试；不做自动重试）；
//! - `detail: Record<string, JsonValue>`（封闭强类型 `ErrorDetail` 的 JSON 投影）；
//! - `hint?: string`（面向恢复的提示）。
//!
//! 反投影契约（模型 → 宿主侧审计）：JS 侧不得伪造 `ToolCallError` 投入审计面；
//! 审计面记录来自 Rust `ToolFailure` 原件（含 cause chain），JS 对象只是模型面
//! 投影的镜像。

use rquickjs::{Ctx, Function, Object, Value};
use qaqh_tool_core::v2::{project_model_failure, ErrorDetail, ToolFailure};

use serde_json::{json, Value as Json};

/// `ToolCallError.name` 冻结值。
pub const TOOL_CALL_ERROR_NAME: &str = "ToolCallError";

/// `ErrorDetail` → 扁平 JSON 投影（JS 契约 `detail: Record<string, JsonValue>`）。
///
/// 封闭枚举手工展开（`qaqh-tool-core` 不可改）：`kind` = 变体 snake_case 判别名
/// （与 `ToolErrorCode` 一一对应），其余字段平铺；`McpFault.kind` 改名
/// `mcp_kind` 避免与判别名冲突。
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
            "kind": "mcp_fault", "server": server, "tool": tool,
            "mcp_kind": serde_json::to_string(kind).unwrap_or_default().trim_matches('"'),
        }),
        BlobStoreFault { reason } => json!({ "kind": "blob_store_fault", "reason": reason }),
        ResourceMissing { path } => json!({ "kind": "resource_missing", "path": path }),
        IoFault { reason } => json!({ "kind": "io_fault", "reason": reason }),
    }
}

/// 把模型面失败投影为 JS `ToolCallError` 对象（并在 VM 中抛出）。
///
/// 返回 `Error::Exception` 以便桥接函数直接 `Err(..)` 上抛——rquickjs 会把
/// 当前异常对象作为 promise rejection 值继续传播（`Ctx::throw` 的语义）。
pub fn throw_tool_call_error<'js>(
    ctx: &Ctx<'js>,
    tool: &str,
    failure: &ToolFailure,
) -> rquickjs::Error {
    // 模型面投影：内部原因链在此物理剔除。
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
    // detail 扁平化投影：字段名稳定（kind 判别 + 平铺字段），JS 可直接读。
    let detail_text =
        serde_json::to_string(&detail_to_json(&model.detail)).unwrap_or_default();
    match ctx.json_parse(detail_text) {
        Ok(value) => {
            if let Err(error) = error.set("detail", value) {
                return error;
            }
        }
        Err(error) => return error,
    }
    // Option<String>：None → undefined（JS 侧 `err.hint ?? null` 判空）。
    if let Err(error) = error.set("hint", model.recovery_hint) {
        return error;
    }
    if let Err(error) = error.set(
        "message",
        format!("tool `{tool}` failed: stage={} code={}", model.stage.stage_debug(), model.code),
    ) {
        return error;
    }
    ctx.throw(error.into_value())
}

/// 从 JS 值提取 `ToolCallError` 的判别信息（供 Rust 侧结果分类）。
pub struct ToolCallErrorView {
    /// 失败工具名。
    pub tool: Option<String>,
    /// 失败阶段（wire 名）。
    pub stage: Option<String>,
    /// 稳定机器码。
    pub code: Option<String>,
    /// 是否值得重试。
    pub retryable: Option<bool>,
    /// 恢复提示。
    pub hint: Option<String>,
}

/// 判别 JS 异常是否为本契约的 `ToolCallError` 并读取只读字段。
pub fn view_tool_call_error(value: &Value<'_>) -> Option<ToolCallErrorView> {
    let object = value.as_object()?;
    let name: Option<String> = object.get("name").ok()?;
    if name.as_deref() != Some(TOOL_CALL_ERROR_NAME) {
        return None;
    }
    Some(ToolCallErrorView {
        tool: object.get("tool").ok(),
        stage: object.get("stage").ok(),
        code: object.get("code").ok(),
        retryable: object.get("retryable").ok(),
        hint: object.get("hint").ok(),
    })
}

/// `ErrorStage` 的调试名（用于 ToolCallError.message 文案；wire 名由 serde 产）。
trait StageDebug {
    fn stage_debug(&self) -> &'static str;
}

impl StageDebug for qaqh_tool_core::v2::ErrorStage {
    fn stage_debug(&self) -> &'static str {
        match self {
            qaqh_tool_core::v2::ErrorStage::Registry => "Registry",
            qaqh_tool_core::v2::ErrorStage::Policy => "Policy",
            qaqh_tool_core::v2::ErrorStage::ArgsDecode => "ArgsDecode",
            qaqh_tool_core::v2::ErrorStage::Permission => "Permission",
            qaqh_tool_core::v2::ErrorStage::Sandbox => "Sandbox",
            qaqh_tool_core::v2::ErrorStage::Scheduler => "Scheduler",
            qaqh_tool_core::v2::ErrorStage::Execution => "Execution",
            qaqh_tool_core::v2::ErrorStage::Timeout => "Timeout",
            qaqh_tool_core::v2::ErrorStage::Cancelled => "Cancelled",
            qaqh_tool_core::v2::ErrorStage::Transport => "Transport",
        }
    }
}

/// 便捷构造：把 JS 函数注册为 `console` 方法时统一走这里（桥接面复用）。
pub fn console_function<'js>(
    ctx: &Ctx<'js>,
    sink: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    level: &'static str,
) -> rquickjs::Result<Function<'js>> {
    let sink = std::sync::Arc::clone(sink);
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, parts: rquickjs::function::Rest<Value<'js>>| -> rquickjs::Result<()> {
            let mut line = String::new();
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    line.push(' ');
                }
                // console 语义：字符串原样输出，其余 JSON 序列化。
                if let Some(text) = part.as_string() {
                    line.push_str(&text.to_string()?);
                } else if let Some(text) = ctx.json_stringify(part.clone())? {
                    line.push_str(&text.to_string()?);
                } else {
                    line.push_str("<unserializable>");
                }
            }
            sink.lock().expect("console sink poisoned").push(format!("[{level}] {line}"));
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode};

    /// 模型面投影绝不携带 internal_cause_chain（三面分级回归）。
    #[test]
    fn projection_strips_internal_cause_chain() {
        let failure = ToolFailure::new(
            ErrorStage::Execution,
            ToolErrorCode::text_mismatch(),
            ErrorDetail::TextMismatch {
                path: "c.txt".to_string(),
                reason: "anchor not found".to_string(),
            },
        )
        .with_hint("Re-read the file and retry with a fresh anchor.")
        .with_cause("secret host path /home/xxx");
        let rendered = serde_json::to_string(&project_model_failure(&failure))
            .expect("model face must serialize");
        assert!(!rendered.contains("secret host path"), "cause chain must not leak: {rendered}");
        assert!(rendered.contains("text_mismatch"));
        assert!(rendered.contains("Re-read the file"));
    }
}
