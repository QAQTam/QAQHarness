//! 文件类工具调用的折叠标题投影：权威 `ToolArtifactView` 路径优先，
//! 未完成态用 `args` JSON / 流式目标路径兜底，仅展示文件名。

use std::path::Path;
use std::sync::Arc;

use qaqh_protocol::{ToolCallStatus, ToolCallView, ToolCatalog, ToolCatalogEntry};

const MAX_NAME_CHARS: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileToolLabel {
    pub(crate) title: String,
    pub(crate) full_path: Option<String>,
}

pub(crate) fn is_file_tool(name: &str) -> bool {
    matches!(
        name,
        "read" | "read_image" | "edit" | "write" | "apply_patch" | "delete" | "copy_range"
    )
}

pub(crate) fn label(
    catalog: Option<&Arc<ToolCatalog>>,
    tool: &ToolCallView,
    args: Option<&serde_json::Value>,
) -> Option<FileToolLabel> {
    let name = tool.tool_name.as_str();
    if !is_file_tool(name) {
        return None;
    }
    let entry = catalog?.entry(name)?;
    let verb = verb_of(entry, tool.status);
    let target = target_of(tool, args);
    let (Some(verb), Some(target)) = (verb.as_deref(), target) else {
        return None;
    };
    let title = format!("{verb} {}", target.display);
    Some(FileToolLabel {
        title,
        full_path: Some(target.full),
    })
}

pub(crate) fn active_verb(catalog: Option<&Arc<ToolCatalog>>, name: &str) -> Option<String> {
    verb_of(catalog?.entry(name)?, ToolCallStatus::Running)
}

pub(crate) fn streaming_title(
    catalog: Option<&Arc<ToolCatalog>>,
    tool_name: &str,
    target_files: &[String],
) -> Option<String> {
    if !is_file_tool(tool_name) || target_files.is_empty() {
        return None;
    }
    catalog?.entry(tool_name)?;
    display_targets(target_files)
}

pub(crate) fn basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    if trimmed.is_empty() {
        return None;
    }
    let name = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())?
        .trim();
    if name.is_empty() {
        return None;
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MAX_NAME_CHARS {
        return Some(name.to_owned());
    }
    let mut short: String = chars[..MAX_NAME_CHARS - 1].iter().collect();
    short.push('…');
    Some(short)
}

struct Target {
    display: String,
    full: String,
}

fn verb_of(entry: &ToolCatalogEntry, status: ToolCallStatus) -> Option<String> {
    let label = match status {
        ToolCallStatus::Succeeded
        | ToolCallStatus::Failed
        | ToolCallStatus::Cancelled
        | ToolCallStatus::Indeterminate => entry.label_done.as_str(),
        _ => entry.label_active.as_str(),
    };
    let verb = label
        .strip_suffix("文件")
        .or_else(|| label.strip_suffix("图片"))
        .unwrap_or(label)
        .trim_start_matches("已")
        .trim();
    let verb = match (status, verb.starts_with("已")) {
        (
            ToolCallStatus::Succeeded
            | ToolCallStatus::Failed
            | ToolCallStatus::Cancelled
            | ToolCallStatus::Indeterminate,
            false,
        ) => format!("已{verb}"),
        _ => verb.to_owned(),
    };
    (!verb.is_empty()).then_some(verb)
}

fn target_of(tool: &ToolCallView, args: Option<&serde_json::Value>) -> Option<Target> {
    if let Some(path) = tool.view.as_ref().and_then(view_path) {
        return target_from_path(&path);
    }
    if let Some(path) = tool
        .code_delta
        .as_ref()
        .and_then(|delta| delta.file.as_deref())
    {
        return target_from_path(path);
    }
    let args = args?;
    if let Some(paths) = patch_paths(args) {
        return target_from_paths(&paths);
    }
    for key in [
        "file_path",
        "path",
        "target_file",
        "file",
        "target_path",
        "source_path",
    ] {
        if let Some(path) = args.get(key).and_then(serde_json::Value::as_str)
            && let Some(target) = target_from_path(path)
        {
            return Some(target);
        }
    }
    None
}

fn view_path(view: &qaqh_protocol::ToolArtifactView) -> Option<&str> {
    match view {
        qaqh_protocol::ToolArtifactView::FileRead { path, .. }
        | qaqh_protocol::ToolArtifactView::FileMutation { path, .. }
        | qaqh_protocol::ToolArtifactView::ImageArtifact { source: path, .. } => Some(path),
        _ => None,
    }
}

fn patch_paths(args: &serde_json::Value) -> Option<Vec<String>> {
    let input = args
        .get("input")
        .or_else(|| args.get("patch"))
        .and_then(serde_json::Value::as_str)?;
    let paths: Vec<String> = input
        .lines()
        .filter_map(|line| {
            line.strip_prefix("*** Add File: ")
                .or_else(|| line.strip_prefix("*** Update File: "))
                .or_else(|| line.strip_prefix("*** Delete File: "))
                .or_else(|| line.strip_prefix("*** Move to: "))
        })
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn target_from_path(path: &str) -> Option<Target> {
    let display = basename(path)?;
    let full = path.trim().to_owned();
    Some(Target { display, full })
}

fn target_from_paths(paths: &[String]) -> Option<Target> {
    let display = display_targets(paths)?;
    let full = paths.join("\n");
    Some(Target { display, full })
}

fn display_targets(paths: &[String]) -> Option<String> {
    let first = basename(paths.first()?.as_str())?;
    let rest = paths.len().saturating_sub(1);
    Some(if rest > 0 {
        format!("{first} 等 {} 项", paths.len())
    } else {
        first
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{ToolCallId, ToolFileOp};

    fn entry(name: &str, active: &str, done: &str) -> ToolCatalogEntry {
        ToolCatalogEntry {
            name: name.to_string(),
            group: qaqh_protocol::ToolGroup::Read,
            summary: String::new(),
            risk: qaqh_protocol::ToolRiskLevel::ReadOnly,
            icon: qaqh_protocol::ToolIcon::FolderOpen,
            label_active: active.to_string(),
            label_done: done.to_string(),
            constraints: qaqh_protocol::ToolCapabilityConstraints {
                concurrency: qaqh_protocol::ToolConcurrency::Parallel,
                streaming: false,
                idempotent: true,
                workspace_bound: true,
                interactive: false,
                image_output: false,
            },
            origin: qaqh_protocol::ToolOrigin::Builtin,
            availability: qaqh_protocol::ToolAvailability::Available,
        }
    }

    fn catalog() -> Arc<ToolCatalog> {
        Arc::new(ToolCatalog::new(
            qaqh_protocol::ToolMode::Standard,
            vec![
                entry("read", "翻阅文件", "已读取文件"),
                entry("read_image", "查看图片", "已查看图片"),
                entry("edit", "改写文件", "已编辑文件"),
                entry("write", "写入文件", "已写入文件"),
                entry("apply_patch", "打补丁", "已打补丁"),
            ],
        ))
    }

    fn tool(name: &str, status: ToolCallStatus) -> ToolCallView {
        ToolCallView {
            tool_call_id: ToolCallId::new("call-1").expect("call id"),
            turn_id: None,
            tool_name: name.to_string(),
            description: None,
            status,
            started_at_ms: 0,
            finished_at_ms: None,
            args: None,
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: Vec::new(),
            view: None,
            failure: None,
        }
    }

    fn render(
        catalog: &Arc<ToolCatalog>,
        tool: &ToolCallView,
        args: &serde_json::Value,
    ) -> Option<String> {
        label(Some(catalog), tool, Some(args)).map(|l| l.title)
    }

    #[test]
    fn strips_directory_and_keeps_basename_only() {
        assert_eq!(
            basename("D:\\qaqh-wt-lts-v27.10\\src\\timeline.rs").as_deref(),
            Some("timeline.rs")
        );
        assert_eq!(
            basename("core/crates/qaqh-tool-fs/src/v2.rs").as_deref(),
            Some("v2.rs")
        );
        assert_eq!(basename("Cargo.toml").as_deref(), Some("Cargo.toml"));
        assert_eq!(basename("   "), None);
    }

    #[test]
    fn truncates_long_names_with_ellipsis() {
        let name = basename("path/to/very_long_file_name_exceeding_limit.rs").expect("name");
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
        assert!(name.ends_with('…'));
        assert!(!name.contains('/'));
    }

    #[test]
    fn uses_artifact_view_path_before_args() {
        let catalog = catalog();
        let mut call = tool("edit", ToolCallStatus::Succeeded);
        call.view = Some(qaqh_protocol::ToolArtifactView::FileMutation {
            path: "D:\\workspace\\src\\lib.rs".into(),
            op: ToolFileOp::Patched,
            lines_added: 2,
            lines_removed: 1,
            diff: qaqh_protocol::ContentRef::Inline {
                text: String::new(),
            },
        });
        let args = serde_json::json!({"file_path": "old.rs"});
        let result = label(Some(&catalog), &call, Some(&args)).expect("label");
        assert_eq!(result.title, "已编辑 lib.rs");
        assert_eq!(
            result.full_path.as_deref(),
            Some("D:\\workspace\\src\\lib.rs")
        );
    }

    #[test]
    fn falls_back_to_args_for_running_and_failed_calls() {
        let catalog = catalog();
        let mut call = tool("write", ToolCallStatus::Running);
        let args = serde_json::json!({"path": "/tmp/notes.md", "content": "hi"});
        assert_eq!(
            render(&catalog, &call, &args).as_deref(),
            Some("写入 notes.md")
        );
        call.status = ToolCallStatus::Failed;
        assert_eq!(
            render(&catalog, &call, &args).as_deref(),
            Some("已写入 notes.md")
        );
    }

    #[test]
    fn read_image_uses_image_verb() {
        let catalog = catalog();
        let call = tool("read_image", ToolCallStatus::Succeeded);
        let args = serde_json::json!({"path": "C:\\Users\\QAQTam\\Pictures\\shot.png"});
        assert_eq!(
            render(&catalog, &call, &args).as_deref(),
            Some("已查看 shot.png")
        );
    }

    #[test]
    fn apply_patch_shows_first_file_and_count() {
        let catalog = catalog();
        let call = tool("apply_patch", ToolCallStatus::Succeeded);
        let args = serde_json::json!({
            "input": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+X\n*** Add File: src/b.rs\n+new\n*** End Patch"
        });
        let result = label(Some(&catalog), &call, Some(&args)).expect("label");
        assert_eq!(result.title, "已打补丁 a.rs 等 2 项");
        assert!(result.full_path.unwrap().contains("src/b.rs"));
    }

    #[test]
    fn streaming_title_uses_basename_and_count() {
        let catalog = catalog();
        let files = vec![
            "D:\\repo\\src\\timeline.rs".into(),
            "D:\\repo\\src\\lib.rs".into(),
        ];
        assert_eq!(
            streaming_title(Some(&catalog), "edit", &files).as_deref(),
            Some("timeline.rs 等 2 项")
        );
    }

    #[test]
    fn missing_target_falls_back_to_catalog_label() {
        let catalog = catalog();
        let call = tool("edit", ToolCallStatus::Succeeded);
        assert_eq!(
            label(Some(&catalog), &call, Some(&serde_json::json!({}))),
            None
        );
    }
}
