//! 工具调用折叠态标题与 `SearchHits` 视图单源投影（零白名单、零 `args` JSON 解析）。

use std::sync::Arc;

use qaqh_protocol::{
    ToolArtifactView, ToolCallStatus, ToolCallView, ToolCatalog, ToolCatalogEntry,
};

const MAX_NAME_CHARS: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileToolLabel {
    pub(crate) title: String,
    pub(crate) full_path: Option<String>,
}

pub(crate) fn label(
    catalog: Option<&Arc<ToolCatalog>>,
    tool: &ToolCallView,
) -> Option<FileToolLabel> {
    let entry = catalog?.entry(tool.tool_name.as_str())?;
    let verb = verb_of(entry, tool.status);
    let target = target_of(tool)?;
    Some(FileToolLabel {
        title: format!("{verb} {}", target.display),
        full_path: Some(target.full),
    })
}

pub(crate) fn active_verb(catalog: Option<&Arc<ToolCatalog>>, name: &str) -> Option<String> {
    catalog?.entry(name).map(|entry| entry.label_active.clone())
}

pub(crate) fn streaming_title(
    target_summary: Option<&str>,
    target_files: &[String],
) -> Option<String> {
    if let Some(summary) = target_summary.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(display_summary(summary));
    }
    display_targets(target_files)
}

pub(crate) fn basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    if trimmed.is_empty() {
        return None;
    }
    let name = trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())?
        .trim();
    if name.is_empty() {
        return None;
    }
    Some(cap_chars(name, MAX_NAME_CHARS))
}

pub(crate) fn search_hits_output_text(view: &ToolArtifactView) -> Option<String> {
    let ToolArtifactView::SearchHits { hits, .. } = view else {
        return None;
    };
    let mut out = String::new();
    for hit in hits {
        match (hit.line, hit.excerpt.is_empty()) {
            (Some(line), false) => out.push_str(&format!("{}:{line}: {}\n", hit.path, hit.excerpt)),
            (Some(line), true) => out.push_str(&format!("{}:{line}\n", hit.path)),
            (None, false) => out.push_str(&format!("{}: {}\n", hit.path, hit.excerpt)),
            (None, true) => out.push_str(&format!("{}\n", hit.path)),
        }
    }
    Some(out)
}

pub(crate) fn search_hits_detail_lines(view: &ToolArtifactView) -> Option<Vec<(String, String)>> {
    let ToolArtifactView::SearchHits {
        query,
        scope_path,
        glob,
        context_lines,
        files_only,
        hits,
        total_matches,
        file_count,
        files_scanned,
        files_searched,
        truncated,
    } = view
    else {
        return None;
    };
    let mut lines = Vec::new();
    lines.push(("查询".into(), query.clone()));
    if let Some(scope) = scope_path.as_deref().filter(|s| !s.is_empty()) {
        lines.push(("范围".into(), scope.to_owned()));
    }
    if let Some(pattern) = glob.as_deref().filter(|s| !s.is_empty()) {
        lines.push(("过滤".into(), pattern.to_owned()));
    }
    if let Some(ctx) = context_lines {
        lines.push(("上下文".into(), format!("{ctx} 行")));
    }
    if *files_only {
        lines.push(("模式".into(), "仅文件".into()));
    }
    let total = total_matches
        .map(|n| n.to_string())
        .unwrap_or_else(|| hits.len().to_string());
    let mut match_summary = if total_matches.is_some_and(|t| t > hits.len() as u64) {
        format!("{} / {total} 条", hits.len())
    } else {
        format!("{total} 条")
    };
    if let Some(files) = file_count {
        match_summary.push_str(&format!(" · {files} 文件"));
    }
    if *truncated {
        match_summary.push_str(" · 截断");
    }
    if *total_matches == Some(0) {
        if let (Some(scanned), Some(searched)) = (files_scanned, files_searched) {
            if *scanned == 0 {
                match_summary.push_str(" · 未扫描到文件");
            } else if *searched == 0 {
                match_summary.push_str(&format!(" · 0/{scanned} 文件匹配过滤"));
            } else {
                match_summary.push_str(&format!(" · 已搜 {searched}/{scanned} 文件"));
            }
        }
    } else if let (Some(scanned), Some(searched)) = (files_scanned, files_searched) {
        lines.push(("扫描".into(), format!("{searched}/{scanned} 文件")));
    }
    lines.push(("命中".into(), match_summary));
    Some(lines)
}

pub(crate) fn exec_output_scale_line(
    line_count: Option<u64>,
    output_bytes: Option<u64>,
) -> Option<(String, String)> {
    let mut parts = Vec::new();
    if let Some(lines) = line_count {
        parts.push(format!("{lines} 行"));
    }
    if let Some(bytes) = output_bytes {
        parts.push(format!("{bytes} B"));
    }
    (!parts.is_empty()).then(|| ("规模".into(), parts.join(" · ")))
}

struct Target {
    display: String,
    full: String,
}

fn verb_of(entry: &ToolCatalogEntry, status: ToolCallStatus) -> &str {
    match status {
        ToolCallStatus::Succeeded
        | ToolCallStatus::Failed
        | ToolCallStatus::Cancelled
        | ToolCallStatus::Indeterminate => entry.label_done.as_str(),
        _ => entry.label_active.as_str(),
    }
}

fn target_of(tool: &ToolCallView) -> Option<Target> {
    if let Some(view) = tool.view.as_ref()
        && let Some(target) = target_from_view(view)
    {
        return Some(target);
    }
    if let Some(summary) = tool
        .target_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(Target {
            display: display_summary(summary),
            full: summary.to_owned(),
        });
    }
    if let Some(path) = tool
        .code_delta
        .as_ref()
        .and_then(|delta| delta.file.as_deref())
    {
        return target_from_path(path);
    }
    None
}

fn target_from_view(view: &ToolArtifactView) -> Option<Target> {
    match view {
        ToolArtifactView::FileRead { path, .. }
        | ToolArtifactView::FileMutation { path, .. }
        | ToolArtifactView::ImageArtifact { source: path, .. } => target_from_path(path),
        ToolArtifactView::SearchHits {
            query,
            scope_path,
            glob,
            ..
        } => {
            let full = format_search_display(query, scope_path.as_deref(), glob.as_deref())?;
            Some(Target {
                display: full.clone(),
                full,
            })
        }
        ToolArtifactView::WebDocument { url, .. } => {
            let trimmed = url.trim();
            (!trimmed.is_empty()).then(|| Target {
                display: trimmed.to_owned(),
                full: trimmed.to_owned(),
            })
        }
        _ => None,
    }
}

fn format_search_display(
    query: &str,
    scope_path: Option<&str>,
    glob: Option<&str>,
) -> Option<String> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let scope = scope_path.map(str::trim).filter(|s| !s.is_empty());
    let glob = glob.map(str::trim).filter(|s| !s.is_empty());
    Some(match (scope, glob) {
        (Some(scope), Some(glob)) => format!("{query} · {scope} ({glob})"),
        (Some(scope), None) => format!("{query} · {scope}"),
        (None, Some(glob)) => format!("{query} ({glob})"),
        (None, None) => query.to_owned(),
    })
}

fn display_summary(summary: &str) -> String {
    summary.trim().to_owned()
}

fn target_from_path(path: &str) -> Option<Target> {
    let full = path.trim();
    if full.is_empty() {
        return None;
    }
    Some(Target {
        display: full.to_owned(),
        full: full.to_owned(),
    })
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

fn cap_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut short: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        short.push('…');
        short
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use qaqh_protocol::{ToolCallId, ToolFileOp, ToolSearchHitView};

    fn entry(name: &str, active: &str, done: &str) -> ToolCatalogEntry {
        ToolCatalogEntry {
            name: name.to_string(),
            group: qaqh_protocol::ToolGroup::Read,
            summary: String::new(),
            risk: qaqh_protocol::ToolRiskLevel::ReadOnly,
            icon: qaqh_protocol::ToolIcon::Search,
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
                entry("edit", "改写文件", "已编辑文件"),
                entry("write", "写入文件", "已写入文件"),
                entry("grep", "搜索内容", "已搜索内容"),
                entry("glob", "查找文件", "已查找文件"),
            ],
        ))
    }

    fn tool(name: &str, status: ToolCallStatus) -> ToolCallView {
        ToolCallView {
            tool_call_id: ToolCallId::new("call-1").expect("call id"),
            turn_id: None,
            tool_name: name.to_string(),
            description: None,
            target_summary: None,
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

    #[test]
    fn uses_artifact_view_before_target_summary() {
        let catalog = catalog();
        let mut call = tool("edit", ToolCallStatus::Succeeded);
        call.target_summary = Some("old.rs".into());
        call.view = Some(ToolArtifactView::FileMutation {
            path: "D:\\workspace\\src\\lib.rs".into(),
            op: ToolFileOp::Patched,
            lines_added: 2,
            lines_removed: 1,
            diff: qaqh_protocol::ContentRef::Inline {
                text: String::new(),
            },
        });
        let result = label(Some(&catalog), &call).expect("label");
        assert_eq!(result.title, "已编辑文件 D:\\workspace\\src\\lib.rs");
        assert_eq!(
            result.full_path.as_deref(),
            Some("D:\\workspace\\src\\lib.rs")
        );
    }

    #[test]
    fn search_title_keeps_the_full_scope_path() {
        let catalog = catalog();
        let scope = r"D:\QAQHarness\core\crates\qaqh-protocol\src";
        let query = "struct ImageContent|enum ContentBlock";
        let mut call = tool("grep", ToolCallStatus::Succeeded);
        call.view = Some(ToolArtifactView::SearchHits {
            query: query.into(),
            scope_path: Some(scope.into()),
            glob: None,
            context_lines: None,
            files_only: false,
            hits: vec![],
            total_matches: Some(0),
            file_count: Some(0),
            files_scanned: Some(1),
            files_searched: Some(1),
            truncated: false,
        });
        let result = label(Some(&catalog), &call).expect("label");
        assert_eq!(result.title, format!("已搜索内容 {query} · {scope}"));
        assert!(result.title.contains(scope), "{}", result.title);
        assert!(!result.title.contains('…'), "{}", result.title);
    }

    #[test]
    fn command_summary_keeps_windows_path() {
        let catalog = Arc::new(qaqh_protocol::ToolCatalog::new(
            qaqh_protocol::ToolMode::Standard,
            vec![entry("exec_command", "运行命令", "已执行命令")],
        ));
        let cmd = r"rg -n foo D:\QAQHarness\core\crates\qaqh-protocol\src\tool_view.rs";
        let mut call = tool("exec_command", ToolCallStatus::Succeeded);
        call.target_summary = Some(cmd.into());
        let result = label(Some(&catalog), &call).expect("label");
        assert_eq!(result.title, format!("已执行命令 {cmd}"));
        assert_eq!(result.full_path.as_deref(), Some(cmd));
    }

    #[test]
    fn search_hits_renders_query_scope_glob_and_outcome_distinctions() {
        let catalog = catalog();
        let mut call = tool("grep", ToolCallStatus::Succeeded);
        call.view = Some(ToolArtifactView::SearchHits {
            query: "ToolCallView".into(),
            scope_path: Some("core/".into()),
            glob: Some("*.rs".into()),
            context_lines: Some(2),
            files_only: false,
            hits: vec![ToolSearchHitView {
                path: "core/src/stream.rs".into(),
                line: Some(252),
                excerpt: "pub struct ToolCallView {".into(),
            }],
            total_matches: Some(1),
            file_count: Some(1),
            files_scanned: Some(10),
            files_searched: Some(4),
            truncated: false,
        });
        let result = label(Some(&catalog), &call).expect("label");
        assert_eq!(result.title, "已搜索内容 ToolCallView · core/ (*.rs)");
        assert_eq!(
            result.full_path.as_deref(),
            Some("ToolCallView · core/ (*.rs)")
        );
        let text = search_hits_output_text(call.view.as_ref().unwrap()).unwrap();
        assert!(text.contains("core/src/stream.rs:252: pub struct ToolCallView {"));
        let details = search_hits_detail_lines(call.view.as_ref().unwrap()).unwrap();
        assert!(details.iter().any(|(k, v)| k == "范围" && v == "core/"));
        assert!(details.iter().any(|(k, v)| k == "过滤" && v == "*.rs"));
        assert!(
            details
                .iter()
                .any(|(k, v)| k == "命中" && v.contains("1 文件"))
        );
    }

    #[test]
    fn running_call_uses_backend_target_summary_without_args_json() {
        let catalog = catalog();
        let mut call = tool("glob", ToolCallStatus::Running);
        call.target_summary = Some("**/*.rs · desktop/".into());
        let result = label(Some(&catalog), &call).expect("label");
        assert_eq!(result.title, "查找文件 **/*.rs · desktop/");
    }

    #[test]
    fn streaming_title_prefers_target_summary_then_files() {
        assert_eq!(
            streaming_title(Some("needle · core/ (*.rs)"), &[]).as_deref(),
            Some("needle · core/ (*.rs)")
        );
        let files = vec![
            "D:\\repo\\src\\timeline.rs".into(),
            "D:\\repo\\src\\lib.rs".into(),
        ];
        assert_eq!(
            streaming_title(None, &files).as_deref(),
            Some("timeline.rs 等 2 项")
        );
    }

    #[test]
    fn search_hits_distinguishes_filter_empty_from_no_match() {
        let view = ToolArtifactView::SearchHits {
            query: "needle".into(),
            scope_path: None,
            glob: Some("*.py".into()),
            context_lines: None,
            files_only: false,
            hits: vec![],
            total_matches: Some(0),
            file_count: Some(0),
            files_scanned: Some(8),
            files_searched: Some(0),
            truncated: false,
        };
        let details = search_hits_detail_lines(&view).unwrap();
        assert!(
            details
                .iter()
                .any(|(k, v)| k == "命中" && v.contains("0/8 文件匹配过滤")),
            "{details:?}"
        );
    }
}
