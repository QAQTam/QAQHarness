
use std::path::{Path, PathBuf};

use crate::workspace::ToolRisk;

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
            && let Ok(parsed) = crate::workspace::apply_patch_engine::parse_patch(patch)
        {
            let ws_norm = crate::workspace::permission::normalize_lexically(workspace_root);
            for hunk in &parsed.hunks {
                if let crate::workspace::apply_patch_engine::Hunk::DeleteFile { path } = hunk {
                    let abs_path = if path.is_absolute() {
                        PathBuf::from(path)
                    } else {
                        workspace_root.join(path)
                    };
                    let path_norm = crate::workspace::permission::normalize_lexically(&abs_path);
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

pub fn call_in_workspace(
    args: &serde_json::Value,
    workspace_root: &Path,
    risk: &ToolRisk,
    category: crate::permission::ToolCategory,
) -> bool {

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

        let ws_norm = crate::workspace::permission::normalize_lexically(ws);
        let path_norm = crate::workspace::permission::normalize_lexically(&abs_path);
        path_norm.starts_with(&ws_norm)
    } else {

        !(matches!(risk, ToolRisk::Destructive)
            && matches!(category, crate::permission::ToolCategory::Write))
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
                crate::permission::ToolCategory::Write,
            )
        };

        assert!(in_ws("src/main.rs"));
        assert!(in_ws(ws.join("src/main.rs").to_str().unwrap()));

        assert!(!in_ws(tmp.path().join("ws-proj-backup/x").to_str().unwrap()));

        assert!(!in_ws("../outside.txt"));
        assert!(!in_ws("a/../../outside.txt"));
    }

    #[test]
    fn destructive_tool_without_path_is_treated_as_outside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-proj");
        std::fs::create_dir_all(&ws).unwrap();
        let no_path = serde_json::json!({});
        let write_cat = crate::permission::ToolCategory::Write;
        assert!(
            !call_in_workspace(&no_path, &ws, &ToolRisk::Destructive, write_cat),
            "文件型 Destructive 工具缺 path 必须判为工区外（fail-closed）"
        );

        assert!(call_in_workspace(&no_path, &ws, &ToolRisk::Write, write_cat));
        assert!(call_in_workspace(
            &no_path,
            &ws,
            &ToolRisk::ReadOnly,
            crate::permission::ToolCategory::Read
        ));

        assert!(matches!(
            SafetyPolicy::evaluate(
                ToolRisk::Destructive,
                call_in_workspace(&no_path, &ws, &ToolRisk::Destructive, write_cat)
            ),
            SafetyVerdict::Block(_)
        ));

        assert!(call_in_workspace(
            &serde_json::json!({ "command": "rm -rf /tmp/x" }),
            &ws,
            &ToolRisk::Destructive,
            crate::permission::ToolCategory::Exec
        ));
    }
}
