//! Safety verdicts for tool invocation.
//!
//! v4.9 P4-4：判定入口从 v1 `prepare_req` 迁到 v2 调度入口
//! （`execution::dispatch_authorized_v2`）——语义不变，事实源从 descriptor
//! 换成 `ToolSpec`（risk）与 v2 category。

use std::path::{Path, PathBuf};

use crate::ToolRisk;

#[derive(Debug, Clone)]
pub enum SafetyVerdict {
    Allow,
    Block(String),
}

pub struct SafetyPolicy;

impl SafetyPolicy {
    pub fn evaluate(risk: ToolRisk, in_workspace: bool) -> SafetyVerdict {
        match (risk, in_workspace) {
            (ToolRisk::ReadOnly, _) => SafetyVerdict::Allow,
            (ToolRisk::Write, _) => SafetyVerdict::Allow,
            (ToolRisk::Destructive, false) => {
                SafetyVerdict::Block("Destructive operation outside workspace is blocked".into())
            }
            (ToolRisk::Destructive, true) => SafetyVerdict::Allow,
            (ToolRisk::Administrative, _) => SafetyVerdict::Allow,
        }
    }

    pub fn evaluate_tool_call(
        tool_name: &str,
        args: &serde_json::Value,
        workspace_root: &Path,
        risk: ToolRisk,
        in_workspace: bool,
    ) -> SafetyVerdict {
        if let SafetyVerdict::Block(reason) = Self::evaluate(risk, in_workspace) {
            return SafetyVerdict::Block(reason);
        }
        if tool_name == "apply_patch"
            && !workspace_root.as_os_str().is_empty()
            && workspace_root != Path::new(".")
            && let Some(patch) = args
                .get("input")
                .or_else(|| args.get("patch"))
                .and_then(|v| v.as_str())
            && let Ok(parsed) = crate::apply_patch_engine::parse_patch(patch)
        {
            let ws_norm = crate::permission::normalize_lexically(workspace_root);
            for hunk in &parsed.hunks {
                if let crate::apply_patch_engine::Hunk::DeleteFile { path } = hunk {
                    let abs_path = if path.is_absolute() {
                        PathBuf::from(path)
                    } else {
                        workspace_root.join(path)
                    };
                    let path_norm = crate::permission::normalize_lexically(&abs_path);
                    if !path_norm.starts_with(&ws_norm) {
                        return SafetyVerdict::Block(
                            "Destructive operation outside workspace is blocked".into(),
                        );
                    }
                }
            }
        }
        SafetyVerdict::Allow
    }
}

/// 判定本次调用的对象是否落在当前工作区内（原 manager `is_path_in_workspace`
/// 的迁移；v2 调度入口在派发前据此跑 [`SafetyPolicy`]）。
///
/// `risk`/`category` 只在 **fail-closed** 路径起作用：文件型 Destructive 工具
/// （`delete`：Destructive + Write）缺 `path` 参数时无法证明目标在工内，
/// 按工区外处理并被 [`SafetyPolicy`] 阻断。Exec/Net 型 Destructive 工具
/// （`exec_command`）本就不声明 path——它们的围栏在权限层，这里保持放行。
pub fn call_in_workspace(
    args: &serde_json::Value,
    workspace_root: &Path,
    risk: &ToolRisk,
    category: qaqh_permission::ToolCategory,
) -> bool {
    // 与 `qaqh_permission::conflict::paths_from_args` 同一拼写口径：漏读
    // `file_path` 会让 containment 检查整段跳过，退化成"无路径即放行"。
    if let Some(path) = ["path", "file_path", "file"]
        .iter()
        .find_map(|key| args.get(*key).and_then(|v| v.as_str()))
    {
        if path.is_empty() || path == "." {
            return true;
        }
        let ws = workspace_root;
        if ws.as_os_str().is_empty() || ws == Path::new(".") {
            return true;
        }
        let abs_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            ws.join(path)
        };
        // M13：组件级比较 + `..` 词法归一化。原先对字符串做 starts_with，
        // sibling 目录（`proj` vs `proj-backup`）与未解析的 `..` 逃逸都会
        // 被误判为在工内，导致 Destructive 出工区阻断被绕过。
        let ws_norm = crate::permission::normalize_lexically(ws);
        let path_norm = crate::permission::normalize_lexically(&abs_path);
        path_norm.starts_with(&ws_norm)
    } else {
        // No `path` arg — assume workspace operation for non-destructive tools
        // (e.g. skills, ask). A **file-scoped** Destructive tool without a
        // `path` fails closed (see doc comment above).
        !(matches!(risk, ToolRisk::Destructive)
            && matches!(category, qaqh_permission::ToolCategory::Write))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_patch_delete_outside_workspace_is_blocked_while_add_stays_allowed() {
        let ws = Path::new("/tmp/qaqh-safety-ws");
        let del_rel = serde_json::json!({
            "input": "*** Begin Patch\n*** Delete File: ../escape.txt\n*** End Patch"
        });
        assert!(matches!(
            SafetyPolicy::evaluate_tool_call("apply_patch", &del_rel, ws, ToolRisk::Write, true),
            SafetyVerdict::Block(_)
        ));

        let del_abs = serde_json::json!({
            "input": "*** Begin Patch\n*** Delete File: /tmp/other/escape.txt\n*** End Patch",
            "dry_run": true
        });
        assert!(matches!(
            SafetyPolicy::evaluate_tool_call("apply_patch", &del_abs, ws, ToolRisk::Write, true),
            SafetyVerdict::Block(_)
        ));

        let del_in = serde_json::json!({
            "input": "*** Begin Patch\n*** Delete File: src/inside.txt\n*** End Patch"
        });
        assert!(matches!(
            SafetyPolicy::evaluate_tool_call("apply_patch", &del_in, ws, ToolRisk::Write, true),
            SafetyVerdict::Allow
        ));

        let add_out = serde_json::json!({
            "input": "*** Begin Patch\n*** Add File: ../outside.txt\n+ok\n*** End Patch"
        });
        assert!(matches!(
            SafetyPolicy::evaluate_tool_call("apply_patch", &add_out, ws, ToolRisk::Write, true),
            SafetyVerdict::Allow
        ));
    }

    /// M13（原 manager m13 反证）：sibling 前缀与 `..` 逃逸不得伪装工区内。
    #[test]
    fn sibling_prefix_and_dotdot_cannot_pose_as_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-proj");
        std::fs::create_dir_all(&ws).unwrap();

        let in_ws = |path: &str| {
            call_in_workspace(
                &serde_json::json!({ "path": path }),
                &ws,
                &ToolRisk::Write,
                qaqh_permission::ToolCategory::Write,
            )
        };
        // 工作区内：相对与绝对路径均通过。
        assert!(in_ws("src/main.rs"));
        assert!(in_ws(ws.join("src/main.rs").to_str().unwrap()));
        // sibling 前缀（ws-proj-backup）不再被字符串前缀误判。
        assert!(!in_ws(tmp.path().join("ws-proj-backup/x").to_str().unwrap()));
        // `..` 逃逸被词法归一化捕获。
        assert!(!in_ws("../outside.txt"));
        assert!(!in_ws("a/../../outside.txt"));
    }

    /// P0-2 反证（原 manager m13）：文件型 Destructive 工具缺 `path`
    /// 必须判为工区外（fail-closed），非 Destructive 不受影响。
    #[test]
    fn destructive_tool_without_path_is_treated_as_outside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-proj");
        std::fs::create_dir_all(&ws).unwrap();
        let no_path = serde_json::json!({});
        let write_cat = qaqh_permission::ToolCategory::Write;
        assert!(
            !call_in_workspace(&no_path, &ws, &ToolRisk::Destructive, write_cat),
            "文件型 Destructive 工具缺 path 必须判为工区外（fail-closed）"
        );
        // 同样的参数形状下，非 Destructive 工具不受影响（不误伤 ask/task/skills）。
        assert!(call_in_workspace(&no_path, &ws, &ToolRisk::Write, write_cat));
        assert!(call_in_workspace(
            &no_path,
            &ws,
            &ToolRisk::ReadOnly,
            qaqh_permission::ToolCategory::Read
        ));
        // 端到端判定：SafetyPolicy 必须把它阻断。
        assert!(matches!(
            SafetyPolicy::evaluate(
                ToolRisk::Destructive,
                call_in_workspace(&no_path, &ws, &ToolRisk::Destructive, write_cat)
            ),
            SafetyVerdict::Block(_)
        ));
        // Exec/Net 型 Destructive 工具（`exec_command`：无 path 参数是设计使然，
        // workdir 缺省 = 工区根）保持放行——它们的围栏在权限层。
        assert!(call_in_workspace(
            &serde_json::json!({ "command": "rm -rf /tmp/x" }),
            &ws,
            &ToolRisk::Destructive,
            qaqh_permission::ToolCategory::Exec
        ));
    }
}
