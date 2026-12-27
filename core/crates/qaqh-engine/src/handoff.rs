#![cfg_attr(not(test), forbid(unsafe_code))]

use std::path::PathBuf;
use std::sync::Arc;

use crate::context_usage::ContextUsage;
use qaqh_config_schema::provider::ProviderUsage;
use qaqh_tool_core::{ToolDef, ToolFunction};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuccessorMetadata {
    pub session_id: String,
    pub turn_id: String,
    pub doc_path: String,
    pub files: Vec<String>,
}

pub type SuccessorHook = Arc<dyn Fn(SuccessorMetadata) + Send + Sync>;

pub const TOOL_NAME: &str = "handoff";

pub const FIELD_DOC: &str = "handoff_doc";

pub const FIELD_SUMMARY: &str = "work_summary";

pub const FIELD_AUTO_CONTINUE: &str = "auto_continue";

pub const FORK_DELAY_MS: u64 = 10_000;

#[must_use]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNote {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    pub handoff_doc: String,
    pub work_summary: String,

    pub auto_continue: bool,
}

fn tool_description() -> String {
    "Hand off to a fresh session when context is full; terminates current session."
        .to_string()
}

#[must_use]
pub fn tool_def() -> ToolDef {
    ToolDef {
        call_type: "function".to_string(),
        function: ToolFunction {
            name: TOOL_NAME.to_string(),
            description: tool_description(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    FIELD_DOC: {
                        "type": "string",
                        "description": "Self-contained handoff Markdown"
                    },
                    FIELD_SUMMARY: {
                        "type": "string",
                        "description": "One-line summary"
                    },
                    FIELD_AUTO_CONTINUE: {
                        "type": "boolean",
                        "description": "Auto-open next session (default true)"
                    }
                },
                "required": [FIELD_DOC, FIELD_SUMMARY]
            }),
        },
    }
}

pub fn ensure_declared(tools: &mut Option<Vec<ToolDef>>) {
    match tools {
        Some(list) => {
            if !list.iter().any(|tool| tool.function.name == TOOL_NAME) {
                list.push(tool_def());
            }
        }
        None => *tools = Some(vec![tool_def()]),
    }
}

fn field<'a>(input: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    match input.get(key) {
        None => Err(format!("handoff 缺少 `{key}` 字段")),
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => Ok(text),
        Some(serde_json::Value::String(_)) => Err(format!("handoff 的 `{key}` 不能为空")),
        Some(_) => Err(format!("handoff 的 `{key}` 必须是字符串")),
    }
}

pub fn parse_doc(input: &serde_json::Value) -> Result<Doc, String> {

    let auto_continue = match input.get(FIELD_AUTO_CONTINUE) {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Err(format!("handoff 的 `{FIELD_AUTO_CONTINUE}` 必须是布尔值")),
    };
    Ok(Doc {
        handoff_doc: field(input, FIELD_DOC)?.to_string(),
        work_summary: field(input, FIELD_SUMMARY)?.to_string(),
        auto_continue,
    })
}

#[must_use]
pub fn mirror_dir(session_id: &str) -> PathBuf {
    qaqh_config_schema::platform::data_dir()
        .join("sessions")
        .join(session_id)
        .join("handoff")
}

#[must_use]
pub fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        + 8 * 3600;

    match i64::try_from(secs)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
    {
        Some(dt) => dt.format("%m-%d-%H%M%S").to_string(),
        None => chrono::DateTime::<chrono::Utc>::MAX_UTC
            .format("%m-%d-%H%M%S")
            .to_string(),
    }
}

pub fn write_mirror(
    session_id: &str,
    turn_id: &str,
    doc: &Doc,
    files: &[FileNote],
    context: Option<ContextUsage>,
) -> Result<PathBuf, String> {
    let dir = mirror_dir(session_id);
    let path = dir.join(format!("handoff-{}.md", stamp()));
    let body = render_markdown(session_id, turn_id, doc, files, context);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("建交接目录失败 {}: {error}", dir.display()))?;
    std::fs::write(&path, body)
        .map_err(|error| format!("写交接文档失败 {}: {error}", path.display()))?;
    Ok(path)
}

fn render_markdown(
    session_id: &str,
    turn_id: &str,
    doc: &Doc,
    files: &[FileNote],
    context: Option<ContextUsage>,
) -> String {
    let mut out = String::from("# 交接文档\n\n");
    out.push_str(&format!(
        "- 来源会话：`{session_id}`\n- 来源回合：`{turn_id}`\n"
    ));
    out.push_str(&format!("- 时间：{}\n", qaqh_config_schema::platform::now_utc8()));
    if let Some(usage) = context {
        out.push_str(&format!(
            "- 交接时上下文占用：{} / {} tokens（{}%）\n",
            usage.used_tokens,
            usage.window_tokens,
            usage.used_pct()
        ));
    }
    out.push_str(&format!("\n## 工作简述\n\n{}\n", doc.work_summary));
    out.push_str("\n## 交接文档\n\n");
    out.push_str(&doc.handoff_doc);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\n## 本会话已修改文件（系统实测，非模型复述）\n\n");
    if files.is_empty() {
        out.push_str("（无记录）\n");
    } else {
        for file in files {
            out.push_str(&format!(
                "- `{}` +{}/-{}\n",
                file.path, file.added, file.removed
            ));
        }
    }
    out.push_str(
        "\n## 给下一个会话的话\n\n\
         这份文档是你唯一的上下文来源：工具调用轨迹、思考和 system 环境块都没有跟过来。\
         待决清单里没写的事，等于没交代。\n",
    );
    out
}

#[must_use]
pub fn success_output(
    session_id: &str,
    turn_id: &str,
    doc: &Doc,
    mirror: &std::path::Path,
    files: &[FileNote],
    context: Option<ContextUsage>,
    sealed_at_ms: i64,
) -> String {
    let report = serde_json::json!({
        "handed_off": true,
        "from_session_id": session_id,
        "turn_id": turn_id,
        "work_summary": doc.work_summary,
        "handoff_doc": doc.handoff_doc,
        "handoff_path": mirror.display().to_string(),
        "modified_files": files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>(),
        "context_used_tokens": context.map(|usage| usage.used_tokens),
        "context_window_tokens": context.map(|usage| usage.window_tokens),

        "sealed_at_ms": sealed_at_ms,

        "planned_open_at_ms": sealed_at_ms.saturating_add(FORK_DELAY_MS as i64),
        "auto_continue": doc.auto_continue,
        "handoff_state": if doc.auto_continue { "scheduled" } else { "paused" },
        "next": "客户端用 session.create 建新会话（继承 cwd/model_selection/tool_mode/custom_tools），\
                 再以 conversation.send_message 把 handoff_doc 作为新会话第一条输入投进去",
        "loop": "本会话 loop 已终止；不会再有下一次模型请求",
    });
    format!("已封箱交接。本会话到此为止，余下的路由到新开的那条线去谈。\n\n```json\n{report}\n```")
}

#[must_use]
pub fn duplicate_output(session_id: &str) -> String {
    format!("这一回合已经交接过了（{session_id}），不再重复封箱。")
}

pub fn aggregate_file_notes<'a>(
    deltas: impl IntoIterator<Item = &'a qaqh_protocol::CodeDeltaView>,
) -> Vec<FileNote> {
    let mut notes: Vec<FileNote> = Vec::new();
    for delta in deltas {
        let Some(path) = delta.file.as_ref() else {
            continue;
        };
        let added = usize::try_from(delta.lines_added).unwrap_or(usize::MAX);
        let removed = usize::try_from(delta.lines_removed).unwrap_or(usize::MAX);
        match notes.iter_mut().find(|note| &note.path == path) {
            Some(note) => {
                note.added = note.added.saturating_add(added);
                note.removed = note.removed.saturating_add(removed);
            }
            None => notes.push(FileNote {
                path: path.clone(),
                added,
                removed,
            }),
        }
    }
    notes.sort_by(|a, b| a.path.cmp(&b.path));
    notes
}

#[must_use]
pub fn format_successor_message(
    from_session_id: &str,
    doc: &str,
    files: &[FileNote],
    handoff_path: Option<&str>,
) -> String {
    let mut out = format!(
        "[Session handoff · from `{from_session_id}`]\n\
         Continuing work from the sealed session above. Verified facts and locked decisions below \
         are authoritative; do not re-audit completed work unless files changed or tests fail. \
         System rules and workspace instructions are already loaded fresh in this session.\n\n"
    );
    out.push_str(doc.trim());
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !files.is_empty() {
        out.push_str("\n## Modified files (system-measured)\n");
        for file in files {
            out.push_str(&format!(
                "- `{}` +{}/-{}\n",
                file.path, file.added, file.removed
            ));
        }
    }
    if let Some(path) = handoff_path.map(str::trim).filter(|value| !value.is_empty()) {
        out.push_str(&format!("\nArchive: `{path}`\n"));
    }
    out
}

pub const HANDOFF_TEMPLATE: &str = "\
Required `handoff_doc` sections:\n\
1. Goal & Constraints — objective, acceptance criteria, and explicit user rules verbatim (never drop upstream constraints).\n\
2. Progress & Verification — Done / In Progress / Blocked with exact commands, test names, and results (mark unrun items `unverified`).\n\
3. Decisions & Pitfalls — locked decisions + rationale, rejected options, errors encountered, and root-cause fixes.\n\
4. Pending & Next Steps — ordered list starting with the next executable action; carry forward all unresolved upstream items unchanged.\n\
5. Critical References — branch/worktree/commit, key file paths + lines/symbols, exact error snippets or IDs.\n\
Omit `AGENTS.md`/system rules (reloaded fresh) and the full modified-file list (kernel attaches it).";

#[must_use]
pub fn soft_handoff_reminder(
    used_tokens: u32,
    window_tokens: u32,
    soft_handoff_tokens: u32,
) -> Option<String> {
    if soft_handoff_tokens == 0 {
        return None;
    }
    let usage = ContextUsage::new(used_tokens, window_tokens)?;
    if usage.used_tokens < soft_handoff_tokens {
        return None;
    }
    Some(format!(
        "[Context notice] Used {}k/{}k tokens ({}%), reaching your soft handoff threshold ({}k). \
         Consider calling `handoff` at the next clean milestone.\n{HANDOFF_TEMPLATE}",
        usage.used_tokens / 1000,
        usage.window_tokens / 1000,
        usage.used_pct(),
        soft_handoff_tokens / 1000,
    ))
}

#[must_use]
pub fn threshold_pct(auto_compact_threshold: f64) -> Option<u16> {
    if !auto_compact_threshold.is_finite() || auto_compact_threshold <= 0.0 {
        return None;
    }
    Some((auto_compact_threshold * 100.0).round().clamp(1.0, 100.0) as u16)
}

pub const ERR_MISSING_DOC: &str = "handoff_missing";

pub const FOLD_NOTE: &str =
    "[Tool result folded to reserve space for handoff; full output remains archived in session storage]";

#[must_use]
pub fn forced_reminder(folded: usize, usage: ContextUsage, threshold_pct: u16) -> String {
    let fold_note = if folded > 0 {
        format!(" {folded} prior tool results were folded to reserve space for this turn.")
    } else {
        String::new()
    };
    format!(
        "[SYSTEM · HANDOFF REQUIRED] Context usage reached {}% ({} / {} tokens; threshold {}%).{fold_note} \
         MANDATORY ACTION: Call `handoff` NOW to write the handoff document. \
         Do NOT call any other tool or reply with a prose summary. \
         Failure to call `handoff` on this turn will immediately terminate the session—the next request will be rejected.\n{HANDOFF_TEMPLATE}",
        usage.used_pct(),
        usage.used_tokens,
        usage.window_tokens,
        threshold_pct,
    )
}

#[must_use]
pub fn total_input(usage: &ProviderUsage) -> u32 {
    let cached = usage
        .prompt_cache_hit_tokens
        .saturating_add(usage.prompt_cache_miss_tokens);
    if cached > 0 {
        cached
    } else {
        usage.prompt_tokens
    }
}

#[must_use]
pub fn occupancy(usage: &ProviderUsage, window_tokens: u32) -> Option<ContextUsage> {
    ContextUsage::new(total_input(usage), window_tokens)
}

#[must_use]
pub fn is_context_overflow(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "context_length_exceeded",
        "context length",
        "maximum context",
        "too many tokens",
        "input tokens exceed",
        "prompt is too long",
        "context window",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

static OBSERVED: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), u32>>,
> = std::sync::OnceLock::new();

fn observed_table()
-> std::sync::MutexGuard<'static, std::collections::HashMap<(String, String), u32>> {
    OBSERVED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[must_use]
pub fn effective_window(base_url: &str, model: &str, declared: u32) -> u32 {
    observed_table()
        .get(&(base_url.to_string(), model.to_string()))
        .copied()
        .unwrap_or(declared)
}

pub fn note_accepted(base_url: &str, model: &str, used: u32, declared: u32) {
    let mut table = observed_table();
    let key = (base_url.to_string(), model.to_string());
    let current = table.get(&key).copied().unwrap_or(declared);
    if used <= current {
        return;
    }
    table.insert(key, used);
    log::warn!("[COMPACT] 窗口实测上抬 {base_url} {model}: {current} → {used}（请求已被接受）");
}

pub fn note_overflow(base_url: &str, model: &str, declared: u32) {
    let mut table = observed_table();
    let key = (base_url.to_string(), model.to_string());
    let current = table.get(&key).copied().unwrap_or(declared);
    let conservative = match table.get(&key).copied() {
        Some(max_accepted) => max_accepted,
        None => declared / 2,
    };
    if conservative >= current {

        log::error!(
            "[COMPACT] 判超限但无更低依据 {base_url} {model}: current={current} declared={declared}"
        );
        return;
    }
    table.insert(key, conservative);
    log::warn!(
        "[COMPACT] 窗口实测下压 {base_url} {model}: {current} → {conservative}（上游判超限）"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_doc_rejects_missing_and_empty() {
        let missing = serde_json::json!({ FIELD_SUMMARY: "x" });
        assert!(parse_doc(&missing).unwrap_err().contains(FIELD_DOC));
        let empty = serde_json::json!({ FIELD_DOC: "  ", FIELD_SUMMARY: "x" });
        assert!(parse_doc(&empty).unwrap_err().contains("不能为空"));
        let ok = serde_json::json!({ FIELD_DOC: "d", FIELD_SUMMARY: "s" });
        assert_eq!(
            parse_doc(&ok).expect("合法入参"),
            Doc {
                handoff_doc: "d".into(),
                work_summary: "s".into(),
                auto_continue: true,
            }
        );

        let paused =
            serde_json::json!({ FIELD_DOC: "d", FIELD_SUMMARY: "s", FIELD_AUTO_CONTINUE: false });
        assert!(!parse_doc(&paused).expect("合法入参").auto_continue);
        let wrong =
            serde_json::json!({ FIELD_DOC: "d", FIELD_SUMMARY: "s", FIELD_AUTO_CONTINUE: "no" });
        assert!(parse_doc(&wrong).unwrap_err().contains(FIELD_AUTO_CONTINUE));
    }

    #[test]
    fn ensure_declared_is_idempotent_and_survives_empty_catalog() {
        let mut tools: Option<Vec<ToolDef>> = None;
        ensure_declared(&mut tools);
        ensure_declared(&mut tools);
        let list = tools.expect("控制面工具必须无条件存在");
        assert_eq!(
            list.iter()
                .filter(|tool| tool.function.name == TOOL_NAME)
                .count(),
            1
        );
    }

    #[test]
    fn soft_handoff_reminder_fires_only_at_or_above_configured_threshold() {
        assert!(soft_handoff_reminder(400_000, 1_048_576, 0).is_none());
        assert!(soft_handoff_reminder(350_000, 1_048_576, 400_000).is_none());
        assert!(soft_handoff_reminder(400_000, 0, 400_000).is_none());
        let msg = soft_handoff_reminder(400_000, 1_048_576, 400_000)
            .expect("must fire once soft threshold is reached");
        assert!(msg.contains("400k/1048k"), "{msg}");
        assert!(msg.contains("handoff"), "{msg}");
        assert!(msg.contains("Goal & Constraints"), "{msg}");
        assert!(msg.contains("Pending & Next Steps"), "{msg}");
    }

    #[test]
    fn threshold_pct_and_forced_reminder_are_strict_english() {
        assert_eq!(threshold_pct(0.0), None);
        assert_eq!(threshold_pct(-0.5), None);
        assert_eq!(threshold_pct(f64::NAN), None);
        assert_eq!(threshold_pct(0.75), Some(75));
        assert_eq!(threshold_pct(0.58), Some(58));
        assert_eq!(threshold_pct(1.5), Some(100));

        let usage = ContextUsage::new(800, 1000).unwrap();
        let with_fold = forced_reminder(12, usage, 75);
        assert!(with_fold.contains("[SYSTEM · HANDOFF REQUIRED]"));
        assert!(with_fold.contains("80% (800 / 1000 tokens; threshold 75%)"));
        assert!(with_fold.contains("12 prior tool results were folded"));
        assert!(with_fold.contains("MANDATORY ACTION: Call `handoff` NOW"));
        assert!(with_fold.contains("Decisions & Pitfalls"));
        assert!(with_fold.contains("Critical References"));

        let no_fold = forced_reminder(0, usage, 75);
        assert!(!no_fold.contains("prior tool results were folded"));
    }

    #[test]
    fn format_successor_message_uses_neutral_prefix_and_measured_facts() {
        let files = vec![FileNote {
            path: "src/main.rs".into(),
            added: 12,
            removed: 3,
        }];
        let rendered = format_successor_message(
            "ses_parent",
            "## Goal\nFinish slice",
            &files,
            Some("/tmp/handoff.md"),
        );
        assert!(rendered.contains("[Session handoff · from `ses_parent`]"));
        assert!(!rendered.contains("Another language model"));
        assert!(rendered.contains("## Goal\nFinish slice"));
        assert!(rendered.contains("## Modified files (system-measured)"));
        assert!(rendered.contains("- `src/main.rs` +12/-3"));
        assert!(rendered.contains("Archive: `/tmp/handoff.md`"));
    }

    #[test]
    fn aggregate_file_notes_merges_and_sorts_by_path() {
        let deltas = [
            qaqh_protocol::CodeDeltaView {
                file: Some("b.rs".into()),
                lines_added: 2,
                lines_removed: 1,
                files_created: 0,
                files_deleted: 0,
            },
            qaqh_protocol::CodeDeltaView {
                file: Some("a.rs".into()),
                lines_added: 5,
                lines_removed: 0,
                files_created: 1,
                files_deleted: 0,
            },
            qaqh_protocol::CodeDeltaView {
                file: Some("b.rs".into()),
                lines_added: 3,
                lines_removed: 4,
                files_created: 0,
                files_deleted: 0,
            },
        ];
        assert_eq!(
            aggregate_file_notes(&deltas),
            vec![
                FileNote {
                    path: "a.rs".into(),
                    added: 5,
                    removed: 0,
                },
                FileNote {
                    path: "b.rs".into(),
                    added: 5,
                    removed: 5,
                },
            ]
        );
    }

    #[test]
    fn window_converges_only_on_real_signals() {

        const RAISE: &str = "https://unit-raise.example";
        const HALF: &str = "https://unit-half.example";

        note_accepted(RAISE, "m1", 500_000, 383_000);
        assert_eq!(effective_window(RAISE, "m1", 383_000), 500_000);

        note_overflow(RAISE, "m1", 383_000);
        assert_eq!(effective_window(RAISE, "m1", 383_000), 500_000);

        note_overflow(HALF, "m2", 200_000);
        assert_eq!(effective_window(HALF, "m2", 200_000), 100_000);
        assert!(is_context_overflow(
            "HTTP 400: This model's maximum context length is 200000 tokens"
        ));
        assert!(!is_context_overflow("HTTP 429: rate limited"));
    }


}
