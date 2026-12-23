//! 从会话消息与工具输出被动提取 GitHub 引用（纯前端，零后端协议侵入）。

use std::collections::HashSet;

use qaqh_protocol::{BlockKind, BlockView, ContentRef, ToolCallView};

use super::parser::parse_url;
use super::types::{GitHubCacheKey, GitHubKind, GitHubRef};

pub const MAX_BOUND_REFS: usize = 20;

fn content_ref_text(content: &ContentRef) -> Option<&str> {
    match content {
        ContentRef::Inline { text } => Some(text.as_str()),
        ContentRef::Windowed { preview, .. } => Some(preview.as_str()),
        ContentRef::Blob { .. } => None,
    }
}

fn kind_priority(kind: GitHubKind) -> u8 {
    match kind {
        GitHubKind::Pull => 0,
        GitHubKind::ActionRun => 1,
        GitHubKind::Issue => 2,
        GitHubKind::Release => 3,
        GitHubKind::Commit => 4,
    }
}

/// 从文本中抽取所有通过严格校验的 GitHub URL，去掉常见尾部标点。
pub fn extract_refs_from_text(text: &str, out: &mut Vec<GitHubRef>, seen: &mut HashSet<GitHubCacheKey>) {
    let mut cursor = 0usize;
    while cursor < text.len() {
        let slice = &text[cursor..];
        let next_https = slice.find("https://");
        let next_http = slice.find("http://");
        let rel_start = match (next_https, next_http) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let start = cursor + rel_start;
        let rest = &text[start..];
        let raw_end = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | ')' | ']' | '}')
            })
            .unwrap_or(rest.len());
        let candidate = rest[..raw_end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if let Some(gh_ref) = parse_url(candidate) {
            let key = gh_ref.cache_key();
            if seen.insert(key) {
                out.push(gh_ref);
            }
        }
        cursor = start + raw_end.max(1);
    }
}

/// 扫描会话已加载的时间线块与工具调用，按 PR > Actions > Issue > Release > Commit 排序并限流。
pub fn scan_session(entries: &[BlockView], tools: &[ToolCallView]) -> Vec<GitHubRef> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    for entry in entries.iter().rev() {
        if matches!(entry.kind, BlockKind::Reasoning) {
            continue;
        }
        if let Some(text) = content_ref_text(&entry.content) {
            extract_refs_from_text(text, &mut found, &mut seen);
        }
    }
    for tool in tools.iter().rev() {
        if let Some(desc) = tool.description.as_deref() {
            extract_refs_from_text(desc, &mut found, &mut seen);
        }
        if let Some(args) = tool.args.as_ref().and_then(content_ref_text) {
            extract_refs_from_text(args, &mut found, &mut seen);
        }
        if let Some(output) = tool.output.as_ref().and_then(content_ref_text) {
            extract_refs_from_text(output, &mut found, &mut seen);
        }
    }

    found.sort_by_key(|r| kind_priority(r.kind));
    found.truncate(MAX_BOUND_REFS);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_deduplicated_github_refs_and_trims_punctuation() {
        let sample = "\
            Created PR: https://github.com/QAQTam/QAQHarness/pull/42.\n\
            Check CI (https://github.com/QAQTam/QAQHarness/actions/runs/98765/job/11), \
            same PR again [link](https://github.com/qaqtam/qaqharness/pull/42/files#diff-1), \
            issue: \"https://github.com/QAQTam/QAQHarness/issues/9\", \
            bad: https://github.com/../../evil/pull/1";
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        extract_refs_from_text(sample, &mut out, &mut seen);

        assert_eq!(out.len(), 3);
        assert_eq!(out[0].kind, GitHubKind::Pull);
        assert_eq!(out[1].kind, GitHubKind::ActionRun);
        assert_eq!(out[2].kind, GitHubKind::Issue);
    }
}
