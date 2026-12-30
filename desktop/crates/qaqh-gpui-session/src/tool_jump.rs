//! 时间线工具行点击：跳到 Overview，而不是在原地展开输出。
//!
//! `exec_command` / `write_stdin` 打开 Background 里对应执行会话的输出尾。
//! `read` 在「文件」页打开只读预览。`write` / `edit` / `apply_patch` 打开 Git 改动并选中目标文件。
//! 目标还解析不出来（会话未建、路径未闭合）时点击无操作，也不展开。

use gpui_kit::Context;
use qaqh_protocol::{ExecSessionId, ToolArtifactView, ToolCallId, ToolCallView};

use crate::code_panel::{DrawerTab, open_background, open_tab};
use crate::git_state::is_untracked;
use crate::store::SessionStore;
use crate::workspace_fs::normalize_rel_path;

pub(crate) fn is_nav_tool(name: &str) -> bool {
    nav_kind(name).is_some()
}

/// 导航类工具吃掉点击。目标齐了才打开 Overview；目标缺失时返回 `true` 且不改展开态。
pub(crate) fn consume_click(
    store: &mut SessionStore,
    call_id: &ToolCallId,
    cx: &mut Context<SessionStore>,
) -> bool {
    let Some(name) = tool_name(store, call_id).map(str::to_owned) else {
        return false;
    };
    let Some(kind) = nav_kind(&name) else {
        return false;
    };
    match kind {
        NavKind::Exec => {
            if let Some(id) = exec_target(store, call_id) {
                open_background(store, Some(id), cx);
            }
        }
        NavKind::Preview => {
            if let Some(path) = primary_path(store, call_id) {
                store.overview.fs_editor = None;
                store.git_state.selected_is_untracked = false;
                store
                    .workspace_fs
                    .open_file(&store.session_id, &path, false, &store.requests);
                open_tab(store, DrawerTab::Files, cx);
            }
        }
        NavKind::Git => {
            if let Some(path) = primary_path(store, call_id) {
                let untracked = store.git_state.status.as_ref().is_some_and(|status| {
                    status
                        .files
                        .iter()
                        .find(|file| paths_equal(&file.path, &path))
                        .is_some_and(is_untracked)
                });
                store.select_git_file(path, untracked);
                store.refresh_git_view();
                open_tab(store, DrawerTab::Git, cx);
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
enum NavKind {
    Exec,
    Preview,
    Git,
}

fn nav_kind(name: &str) -> Option<NavKind> {
    match name {
        "exec_command" | "write_stdin" => Some(NavKind::Exec),
        "read" => Some(NavKind::Preview),
        "write" | "edit" | "apply_patch" => Some(NavKind::Git),
        _ => None,
    }
}

fn tool_name<'a>(store: &'a SessionStore, call_id: &ToolCallId) -> Option<&'a str> {
    store
        .tools
        .iter()
        .find(|tool| &tool.tool_call_id == call_id)
        .map(|tool| tool.tool_name.as_str())
        .or_else(|| {
            store
                .arg_stream
                .iter()
                .find(|stream| &stream.call_id == call_id)
                .map(|stream| stream.tool_name.as_str())
        })
}

fn exec_target(store: &SessionStore, call_id: &ToolCallId) -> Option<ExecSessionId> {
    let tool = store
        .tools
        .iter()
        .find(|tool| &tool.tool_call_id == call_id);
    if let Some(id) = tool.and_then(|tool| tool.exec_session_id.clone())
        && session_live(store, &id)
    {
        return Some(id);
    }
    if let Some(exec) = store
        .exec_sessions
        .iter()
        .find(|exec| exec.origin_call_id.as_ref() == Some(call_id))
    {
        return Some(exec.exec_session_id.clone());
    }
    if let Some(ToolArtifactView::ExecOutput {
        exec_session_id: Some(raw),
        ..
    }) = tool.and_then(|tool| tool.view.as_ref())
        && let Ok(id) = ExecSessionId::new(raw)
        && session_live(store, &id)
    {
        return Some(id);
    }
    let args = args_object(store, call_id)?;
    let raw = args.get("exec_session_id")?.as_str()?;
    let id = ExecSessionId::new(raw).ok()?;
    session_live(store, &id).then_some(id)
}

fn session_live(store: &SessionStore, id: &ExecSessionId) -> bool {
    store
        .exec_sessions
        .iter()
        .any(|exec| &exec.exec_session_id == id)
}

fn primary_path(store: &SessionStore, call_id: &ToolCallId) -> Option<String> {
    let paths = file_paths(store, call_id);
    let listed: Vec<&str> = store
        .git_state
        .status
        .as_ref()
        .map(|status| status.files.iter().map(|file| file.path.as_str()).collect())
        .unwrap_or_default();
    paths
        .iter()
        .find(|path| listed.iter().any(|file| paths_equal(file, path)))
        .cloned()
        .or_else(|| paths.into_iter().next())
}

fn file_paths(store: &SessionStore, call_id: &ToolCallId) -> Vec<String> {
    let cwd = store
        .settings
        .as_ref()
        .and_then(|settings| settings.cwd.as_deref());
    let tool = store
        .tools
        .iter()
        .find(|tool| &tool.tool_call_id == call_id);
    let mut raw = Vec::new();
    if let Some(tool) = tool {
        raw.extend(paths_from_view(tool));
        if let Some(file) = tool
            .code_delta
            .as_ref()
            .and_then(|delta| delta.file.clone())
        {
            raw.push(file);
        }
    }
    if let Some(stream) = store
        .arg_stream
        .iter()
        .find(|stream| &stream.call_id == call_id)
    {
        raw.extend(stream.target_files.iter().cloned());
    }
    if let Some(args) = args_object(store, call_id) {
        for key in ["path", "file_path", "target_file", "file", "target_path"] {
            if let Some(path) = args.get(key).and_then(|value| value.as_str()) {
                raw.push(path.to_owned());
            }
        }
    }
    if let Some(summary) = tool.and_then(|tool| tool.target_summary.as_deref()) {
        raw.extend(closed_summary(summary));
    } else if let Some(stream) = store
        .arg_stream
        .iter()
        .find(|stream| &stream.call_id == call_id)
        && stream.args_complete
        && let Some(summary) = stream.target_summary.as_deref()
    {
        raw.extend(closed_summary(summary));
    }
    let mut out = Vec::new();
    for path in raw {
        if let Some(rel) = workspace_rel(&path, cwd)
            && !out
                .iter()
                .any(|existing: &String| paths_equal(existing, &rel))
        {
            out.push(rel);
        }
    }
    out
}

fn paths_from_view(tool: &ToolCallView) -> Vec<String> {
    match tool.view.as_ref() {
        Some(ToolArtifactView::FileRead { path, .. }) => split_paths(path),
        Some(ToolArtifactView::FileMutation { path, .. }) => split_paths(path),
        _ => Vec::new(),
    }
}

fn split_paths(path: &str) -> Vec<String> {
    path.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 流式 `target_summary` 在字符串闭合前可能是半截路径，截断摘要也不能当路径。
fn closed_summary(summary: &str) -> Option<String> {
    let summary = summary.trim();
    if summary.is_empty()
        || summary.contains('…')
        || summary.contains(" 等 ")
        || summary.contains('·')
        || summary.contains('\n')
    {
        None
    } else {
        Some(summary.to_owned())
    }
}

fn args_object(
    store: &SessionStore,
    call_id: &ToolCallId,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let from_tool = store
        .tools
        .iter()
        .find(|tool| &tool.tool_call_id == call_id)
        .and_then(|tool| tool.args.as_ref())
        .map(|content| store.content_text(content))
        .and_then(|text| parse_args_object(&text));
    if from_tool.is_some() {
        return from_tool;
    }
    let text = store
        .arg_stream
        .iter()
        .find(|stream| &stream.call_id == call_id && stream.args_complete)
        .map(|stream| stream.text.as_str())?;
    parse_args_object(text)
}

fn parse_args_object(text: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .as_object()
        .cloned()
}

fn paths_equal(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

pub(crate) fn workspace_rel(raw: &str, cwd: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let slash = trimmed.replace('\\', "/");
    let mut rest = slash.as_str();
    if let Some(cwd) = cwd {
        let cwd = cwd.trim().replace('\\', "/");
        let cwd = cwd.trim_end_matches('/');
        if !cwd.is_empty()
            && rest.len() >= cwd.len()
            && rest[..cwd.len()].eq_ignore_ascii_case(cwd)
            && (rest.len() == cwd.len() || rest.as_bytes()[cwd.len()] == b'/')
        {
            rest = rest[cwd.len()..].trim_start_matches('/');
        }
    }
    if looks_absolute(rest) {
        return None;
    }
    let rel = normalize_rel_path(rest);
    (!rel.is_empty()).then_some(rel)
}

fn looks_absolute(path: &str) -> bool {
    path.starts_with('/')
        || (path.len() >= 3
            && path.as_bytes()[1] == b':'
            && (path.as_bytes()[2] == b'/' || path.as_bytes()[2] == b'\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_tools_are_only_exec_and_file_jumps() {
        assert!(is_nav_tool("exec_command"));
        assert!(is_nav_tool("write_stdin"));
        assert!(is_nav_tool("read"));
        assert!(is_nav_tool("write"));
        assert!(is_nav_tool("edit"));
        assert!(is_nav_tool("apply_patch"));
        assert!(!is_nav_tool("grep"));
        assert!(!is_nav_tool("delete"));
    }

    #[test]
    fn workspace_rel_strips_cwd_and_rejects_foreign_absolute() {
        let cwd = Some(r"D:\QAQHarness");
        assert_eq!(
            workspace_rel(r"D:\QAQHarness\desktop\a.rs", cwd),
            Some("desktop/a.rs".into())
        );
        assert_eq!(
            workspace_rel("desktop/a.rs", cwd),
            Some("desktop/a.rs".into())
        );
        assert_eq!(workspace_rel(r"C:\other\a.rs", cwd), None);
        assert_eq!(workspace_rel("/etc/passwd", cwd), None);
    }

    #[test]
    fn closed_summary_rejects_truncated_and_multi_file_labels() {
        assert_eq!(closed_summary("src/lib.rs"), Some("src/lib.rs".into()));
        assert_eq!(closed_summary("src/lib.rs 等 3 项"), None);
        assert_eq!(closed_summary("src/li…"), None);
    }
}
