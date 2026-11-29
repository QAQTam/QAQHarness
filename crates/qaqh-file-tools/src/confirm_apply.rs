//! `confirm_apply`：dry-run 后的内存直提。
//!
//! 写工具（apply_patch / write）以 `dry_run=true` 通过验证时返回 `pending_id`
//! （参数已暂存在 `pending` 注册表）。模型向用户确认后调本工具：**从注册表取出
//! 参数重放执行路径**——模型不需要重新输出 patch / content（消除二次输出）。
//!
//! - `action=apply`：重放 → 落盘（write 的 expected_hash 校验拦截 dry-run 之后
//!   发生的外部改动；apply_patch 等内容匹配工具天然防漂移）。
//! - `action=discard`：丢弃 pending，不落盘。
//! - pending 一次性（apply 或 discard 都消费）；过期（30 分钟）或不存在 →
//!   `PENDING_NOT_FOUND_OR_EXPIRED`。
//!
//! v4.9 P4-4：重放面直接走内层工具的 inherent `execute`（v1 typed 适配壳
//! 已处决）；内层失败以精确 [`ToolExecutionError`] 上抛，不再压扁成 wire 信封。

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::file_mutate::mutation_error;
use crate::tool_api::{ToolCallContext, ToolExecutionError};

#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmApplyArgs {
    /// Pending ID from dry_run
    pub pending_id: String,
    /// apply or discard
    #[serde(default = "default_confirm_action")]
    pub action: String,
}

fn default_confirm_action() -> String {
    "apply".to_string()
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConfirmApplyOutput {
    pub pending_id: String,
    pub action: String,
    pub status: String,
    pub applied: bool,
    pub discarded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

pub struct ConfirmApplyTool {
    /// 会话私有文件运行时状态（透传给 write / apply_patch 回放；P0-2 实例化）。
    pub files: crate::FileRuntime,
}

impl ConfirmApplyTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 `AsyncTool::run` 桥接）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ConfirmApplyArgs,
    ) -> Result<ConfirmApplyOutput, ToolExecutionError> {
        if args.pending_id.trim().is_empty() {
            return Err(mutation_error(
                "missing_pending_id",
                "confirm_apply requires 'pending_id' (returned by a dry_run of apply_patch / write)",
                None,
                json!({
                    "timeis": crate::now_utc8(),
                    "status": "error",
                    "code": "missing_pending_id",
                    "message": "confirm_apply requires 'pending_id' (returned by a dry_run of apply_patch / write)",
                }),
            ));
        }
        let pending_id = args.pending_id;
        let action = args.action;
        let Some(pending) = crate::pending::take(&pending_id) else {
            return Err(mutation_error(
                "pending_not_found_or_expired",
                format!("pending {pending_id} not found or expired (30 min window; one-shot)"),
                Some("Re-run the write tool with dry_run=true to get a fresh pending_id."),
                json!({
                    "timeis": crate::now_utc8(),
                    "status": "error",
                    "code": "pending_not_found_or_expired",
                    "pending_id": pending_id,
                }),
            ));
        };

        match action.as_str() {
            "apply" => {
                let tool = pending.tool_name.clone();
                let result = match tool.as_str() {
                    "write" => {
                        let typed: crate::file_mutate::WriteArgs =
                            serde_json::from_value(pending.args.clone()).map_err(|error| {
                                mutation_error(
                                    "invalid_pending_args",
                                    format!("pending {pending_id} holds invalid write args: {error}"),
                                    None,
                                    json!({}),
                                )
                            })?;
                        let output =
                            crate::file_mutate::WriteTool { files: self.files.clone() }
                                .execute(ctx, typed)?;
                        serde_json::to_value(&output).unwrap_or(Value::Null)
                    }
                    "apply_patch" => {
                        let typed: crate::apply_patch::ApplyPatchArgs =
                            serde_json::from_value(pending.args.clone()).map_err(|error| {
                                mutation_error(
                                    "invalid_pending_args",
                                    format!(
                                        "pending {pending_id} holds invalid apply_patch args: {error}"
                                    ),
                                    None,
                                    json!({}),
                                )
                            })?;
                        let output =
                            crate::apply_patch::ApplyPatchTool { files: self.files.clone() }
                                .execute(ctx, typed)?;
                        serde_json::to_value(&output).unwrap_or(Value::Null)
                    }
                    other => {
                        return Err(mutation_error(
                            "unknown_pending_tool",
                            format!("pending {pending_id} holds unknown tool '{other}'"),
                            None,
                            json!({
                                "timeis": crate::now_utc8(),
                                "status": "error",
                                "code": "unknown_pending_tool",
                                "pending_id": pending_id,
                            }),
                        ));
                    }
                };
                Ok(ConfirmApplyOutput {
                    pending_id,
                    action,
                    status: "ok".to_string(),
                    applied: true,
                    discarded: false,
                    tool: Some(tool),
                    result: Some(result),
                })
            }
            "discard" => Ok(ConfirmApplyOutput {
                pending_id,
                action,
                status: "ok".to_string(),
                applied: false,
                discarded: true,
                tool: None,
                result: None,
            }),
            other => Err(mutation_error(
                "invalid_action",
                format!("invalid action {other:?} — use \"apply\" or \"discard\""),
                None,
                json!({
                    "timeis": crate::now_utc8(),
                    "status": "error",
                    "code": "invalid_action",
                }),
            )),
        }
    }
}

#[cfg(test)]
fn exec_confirm_apply_in(workspace: &str, args: &Value) -> crate::support::test_wire::TestToolResult {
    let ctx = crate::file_mutate::test_tool_context_in(
        workspace,
        "confirm-apply-compat",
        std::time::Duration::from_secs(60),
    );
    let typed: ConfirmApplyArgs =
        serde_json::from_value(args.clone()).expect("confirm_apply args decode");
    crate::support::test_wire::wire_of(
        || ConfirmApplyTool { files: crate::FileRuntime::default() }.execute(&ctx, typed),
        |out| serde_json::to_string(out).unwrap_or_default(),
    )
}

#[cfg(test)]
fn confirm_with_ctx(ctx: &crate::tool_api::ToolCallContext, args: &Value) -> crate::support::test_wire::TestToolResult {
    let typed: ConfirmApplyArgs =
        serde_json::from_value(args.clone()).expect("confirm_apply args decode");
    crate::support::test_wire::wire_of(
        || ConfirmApplyTool { files: crate::FileRuntime::default() }.execute(ctx, typed),
        |out| serde_json::to_string(out).unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_confirm_in(workspace: &str, id: &str, action: &str) -> serde_json::Value {
        let result = exec_confirm_apply_in(
            workspace,
            &serde_json::json!({
                "pending_id": id,
                "action": action,
            }),
        );
        let data = result.output.clone();
        if data.as_object().is_none_or(|o| o.is_empty()) {
            // v2 错误路径：结构化 error 槽是 code 的单一事实源（v1 信封的
            // JSON 模型面已随 P4-4 处决，model_text 不再是 JSON）。
            if let Some(error) = &result.payload.error {
                return serde_json::json!({
                    "status": "error",
                    "code": error.code,
                    "message": error.message,
                });
            }
            // 无结构化 data → 尝试解析错误 JSON；失败则按状态兜底。
            let raw = result.model_text();
            let mut v = serde_json::from_str::<serde_json::Value>(raw).unwrap_or_default();
            if v.get("code").is_none() {
                v["status"] =
                    serde_json::json!(if matches!(result.payload.status, crate::ToolStatus::Ok) {
                        "ok"
                    } else {
                        "error"
                    });
                v["raw"] = serde_json::json!(raw);
            }
            v
        } else {
            data
        }
    }

    fn run_confirm(id: &str, action: &str) -> serde_json::Value {
        run_confirm_in(".", id, action)
    }

    #[test]
    fn write_dry_run_then_confirm() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("w.txt"), "old\n").unwrap();
        let ws = dir.path().to_string_lossy().to_string();
        let wpath = format!("{}/w.txt", ws.replace('\\', "/"));

        let dry = crate::file_mutate::exec_write_file(&serde_json::json!({
            "path": wpath,
            "content": "new content\n",
            "dry_run": true,
        }));
        let data = dry.output.clone();
        let pending_id = data["pending_id"].as_str().expect("pending_id").to_string();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("w.txt")).unwrap(),
            "old\n"
        );

        let out = run_confirm(&pending_id, "apply");
        assert_eq!(out["status"], "ok", "confirm write failed: {out}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("w.txt")).unwrap(),
            "new content\n"
        );
    }

    #[test]
    fn apply_patch_dry_run_then_confirm() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), "line1\nline2\n").unwrap();
        let ws = dir.path().to_string_lossy().to_string();
        let apath = format!("{}/a.txt", ws.replace('\\', "/"));
        let patch = format!(
            "*** Begin Patch\n*** Update File: {apath}\n@@\n-line2\n+LINE2\n*** End Patch\n"
        );
        let dry = crate::apply_patch::exec_apply_patch_in_ws(
            &crate::FileRuntime::default(),
            &ws,
            &serde_json::json!({
                "patch": patch,
                "dry_run": true,
            }),
        );
        let data = dry.output.clone();
        let pending_id = data["pending_id"].as_str().expect("pending_id").to_string();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nline2\n"
        );

        let out = run_confirm_in(&ws, &pending_id, "apply");
        assert_eq!(out["status"], "ok", "confirm patch failed: {out}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nLINE2\n"
        );
    }

    #[test]
    fn patch_confirm_revalidates_changed_file_and_consumes_pending_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "old\n").expect("write fixture");
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch\n";
        let mut ctx = crate::file_mutate::test_tool_context(
            "patch-preview-revalidate",
            std::time::Duration::from_secs(60),
        );
        ctx.workspace_root = dir.path().to_path_buf();
        let dry = crate::support::test_wire::wire_of(
            || {
                let typed: crate::apply_patch::ApplyPatchArgs = serde_json::from_value(
                    serde_json::json!({"patch": patch, "dry_run": true}),
                )
                .expect("patch args decode");
                crate::apply_patch::ApplyPatchTool { files: crate::FileRuntime::default() }
                    .execute(&ctx, typed)
            },
            |out| {
                format!(
                    "{} file(s): +{} -{}; added {:?}, modified {:?}, deleted {:?}",
                    out.files, out.insertions, out.deletions, out.added, out.modified, out.deleted
                )
            },
        );
        assert!(dry.is_success(), "dry-run: {dry:?}");
        let id = dry.output["pending_id"].as_str().expect("pending id");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\n");
        std::fs::write(&path, "changed externally\n").expect("external change");
        let args = serde_json::json!({"pending_id": id, "action": "apply"});
        let first = confirm_with_ctx(&ctx, &args);
        assert!(
            !first.is_success(),
            "stale patch must not succeed: {first:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "changed externally\n"
        );
        let second = confirm_with_ctx(&ctx, &args);
        assert!(!second.is_success());
        assert_eq!(
            second.payload.error.as_ref().map(|e| e.code.as_str()),
            Some("pending_not_found_or_expired")
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "changed externally\n"
        );
    }

    #[test]
    fn patch_preview_discard_is_one_shot_and_never_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "old\n").expect("write fixture");
        let mut ctx = crate::file_mutate::test_tool_context(
            "preview-discard",
            std::time::Duration::from_secs(60),
        );
        ctx.workspace_root = dir.path().to_path_buf();
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch\n";
        let preview = crate::support::test_wire::wire_of(
            || {
                let typed: crate::apply_patch::ApplyPatchArgs = serde_json::from_value(
                    serde_json::json!({"patch": patch, "dry_run": true}),
                )
                .expect("patch args decode");
                crate::apply_patch::ApplyPatchTool { files: crate::FileRuntime::default() }
                    .execute(&ctx, typed)
            },
            |out| {
                format!(
                    "{} file(s): +{} -{}; added {:?}, modified {:?}, deleted {:?}",
                    out.files, out.insertions, out.deletions, out.added, out.modified, out.deleted
                )
            },
        );
        assert!(preview.is_success());
        let id = preview.output["pending_id"].as_str().expect("pending id");
        let discarded =
            confirm_with_ctx(&ctx, &serde_json::json!({"pending_id": id, "action":"discard"}));
        assert!(discarded.is_success());
        let replay = confirm_with_ctx(&ctx, &serde_json::json!({"pending_id": id, "action":"apply"}));
        assert!(!replay.is_success());
        assert_eq!(
            replay.payload.error.as_ref().map(|e| e.code.as_str()),
            Some("pending_not_found_or_expired")
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old\n");
    }

    #[test]
    fn missing_pending_id_is_error() {
        let out = run_confirm("", "apply");
        assert_eq!(out["code"], "missing_pending_id");
    }
}
