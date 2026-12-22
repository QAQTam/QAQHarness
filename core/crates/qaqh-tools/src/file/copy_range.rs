
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::time::Duration;

use crate::file::file_mutate::{mutation_error, resolve_mutation_path};
use crate::file::tool_api::{ToolCallContext, ToolExecutionError};

const MODES: &[&str] = &["insert_after", "insert_before", "append", "prepend"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    InsertAfter,
    InsertBefore,
    Append,
    Prepend,
}

impl Mode {
    fn parse(s: &str) -> Option<Mode> {
        match s {
            "insert_after" => Some(Mode::InsertAfter),
            "insert_before" => Some(Mode::InsertBefore),
            "append" => Some(Mode::Append),
            "prepend" => Some(Mode::Prepend),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::InsertAfter => "insert_after",
            Mode::InsertBefore => "insert_before",
            Mode::Append => "append",
            Mode::Prepend => "prepend",
        }
    }
}

struct RangeResult {
    copied: Vec<String>,

    range: (usize, usize),

    insert_at: usize,
    mode: Mode,
    target_before: String,
    target_after: String,
}

fn locate_exact(lines: &[String], anchor: &str) -> Vec<usize> {
    let anchor = anchor.trim_end();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim_end() == anchor)
        .map(|(index, _)| index)
        .collect()
}

fn ambiguous_error(kind: &str, anchor: &str, hits: &[usize]) -> ToolExecutionError {
    let locations: Vec<String> = hits
        .iter()
        .take(5)
        .map(|&index| format!("L{}", index + 1))
        .collect();
    mutation_error(
        kind,
        format!(
            "{kind}: anchor {anchor:?} matches {} locations: {}",
            hits.len(),
            locations.join(", ")
        ),
        Some(
            "Make the anchor a longer/more unique line fragment, or add neighboring context in the anchor text (anchors match a WHOLE line).",
        ),
        json!({
            "timeis": crate::file::now_utc8(),
            "status": "error",
            "code": kind,
            "candidates": hits.iter().take(5).map(|&index| index + 1).collect::<Vec<usize>>(),
        }),
    )
}

fn not_found_error(kind: &str, anchor: &str) -> ToolExecutionError {
    mutation_error(
        kind,
        format!(
            "{kind}: anchor {anchor:?} not found — check the exact line content (whitespace at line ends is tolerated; leading whitespace is significant)"
        ),
        None,
        json!({
            "timeis": crate::file::now_utc8(),
            "status": "error",
            "code": kind,
            "anchor": anchor,
        }),
    )
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
fn run_copy_range(
    src: &Path,
    tgt: &Path,
    target_display: &str,
    session_id: &str,
    start_anchor: &str,
    end_anchor: Option<&str>,
    target_anchor: Option<&str>,
    mode: Mode,
) -> Result<RangeResult, ToolExecutionError> {
    let src_content = std::fs::read_to_string(src).map_err(|error| {
        mutation_error(
            "source_read_error",
            format!(
                "source_read_error: failed to read source {}: {error}",
                src.to_string_lossy()
            ),
            None,
            json!({
                "timeis": crate::file::now_utc8(),
                "status": "error",
                "code": "source_read_error",
                "path": src.to_string_lossy(),
            }),
        )
    })?;
    let (src_lf, _) = crate::file::file_shared::normalize_newlines(&src_content);
    let mut src_lines: Vec<String> = src_lf.split('\n').map(String::from).collect();
    if src_lines.last().is_some_and(|line| line.is_empty()) {
        src_lines.pop();
    }

    let start_hits = locate_exact(&src_lines, start_anchor);
    if start_hits.is_empty() {
        return Err(not_found_error("source_start_not_found", start_anchor));
    }
    if start_hits.len() > 1 {
        return Err(ambiguous_error(
            "source_start_ambiguous",
            start_anchor,
            &start_hits,
        ));
    }
    let start_idx = start_hits[0];

    let end_idx = match end_anchor {
        Some(end_anchor) => {

            let end_hits: Vec<usize> = src_lines
                .iter()
                .enumerate()
                .skip(start_idx)
                .filter(|(_, line)| line.trim_end() == end_anchor.trim_end())
                .map(|(index, _)| index)
                .collect();
            match end_hits.first() {
                Some(&index) => index,
                None => return Err(not_found_error("source_end_not_found", end_anchor)),
            }
        }
        None => start_idx,
    };

    let copied: Vec<String> = src_lines[start_idx..=end_idx].to_vec();
    let range = (start_idx + 1, end_idx + 1);

    let target_before = std::fs::read_to_string(tgt).map_err(|error| {
        mutation_error(
            "target_read_error",
            format!(
                "target_read_error: failed to read target {}: {error}",
                tgt.to_string_lossy()
            ),
            None,
            json!({
                "timeis": crate::file::now_utc8(),
                "status": "error",
                "code": "target_read_error",
                "path": tgt.to_string_lossy(),
            }),
        )
    })?;
    let (tgt_lf, endings) = crate::file::file_shared::normalize_newlines(&target_before);
    let mut tgt_lines: Vec<String> = tgt_lf.split('\n').map(String::from).collect();
    if tgt_lines.last().is_some_and(|line| line.is_empty()) {
        tgt_lines.pop();
    }

    let insert_at = match mode {
        Mode::Append => tgt_lines.len(),
        Mode::Prepend => 0,
        Mode::InsertAfter | Mode::InsertBefore => {
            let anchor = target_anchor.ok_or_else(|| {
                mutation_error(
                    "missing_target_anchor",
                    format!(
                        "missing_target_anchor: mode={:?} requires 'target_anchor'",
                        mode.name()
                    ),
                    None,
                    json!({
                        "timeis": crate::file::now_utc8(),
                        "status": "error",
                        "code": "missing_target_anchor",
                    }),
                )
            })?;
            let hits = locate_exact(&tgt_lines, anchor);
            if hits.is_empty() {
                return Err(not_found_error("target_anchor_not_found", anchor));
            }
            if hits.len() > 1 {
                return Err(ambiguous_error("target_anchor_ambiguous", anchor, &hits));
            }
            match mode {
                Mode::InsertAfter => hits[0] + 1,
                _ => hits[0],
            }
        }
    };

    let same_file = src.canonicalize().ok() == tgt.canonicalize().ok();
    if same_file && insert_at > start_idx && insert_at <= end_idx {

        return Err(mutation_error(
            "insert_inside_range",
            format!(
                "insert_inside_range: source and target are the same file and the insertion point (after line {}) lies inside the copied range L{}-L{} — copy would shift the range",
                insert_at, range.0, range.1
            ),
            Some(
                "Insert before the range start, after the range end, or use a different target file.",
            ),
            json!({
                "timeis": crate::file::now_utc8(),
                "status": "error",
                "code": "insert_inside_range",
            }),
        ));
    }

    let eol = endings.preferred.as_str();
    tgt_lines.splice(insert_at..insert_at, copied.iter().cloned());
    let mut target_after = tgt_lines.join(eol);

    if !target_after.is_empty() && !target_after.ends_with('\n') {
        target_after.push_str(eol);
    }

    let tgt_str = tgt.to_string_lossy();
    if let Err(guard) = crate::file::file_shared::ensure_writable_regular_target(&tgt_str) {
        let code = guard.code();
        return Err(mutation_error(
            code,
            format!("{code}: {}", guard.message()),
            guard.hint().as_deref(),
            json!({
                "timeis": crate::file::now_utc8(),
                "status": "error",
                "code": code,
            }),
        ));
    }
    std::fs::write(tgt, &target_after).map_err(|error| {
        mutation_error(
            "target_write_error",
            format!(
                "target_write_error: failed to write target {}: {error}",
                tgt.to_string_lossy()
            ),
            None,
            json!({
                "timeis": crate::file::now_utc8(),
                "status": "error",
                "code": "target_write_error",
                "path": tgt.to_string_lossy(),
            }),
        )
    })?;

    crate::file::journal::record_change(
        session_id,
        "",
        "copy_range",
        target_display,
        mode.name(),
        Some(&target_before),
        Some(&target_after),
        "ok",
    );

    Ok(RangeResult {
        copied,
        range,
        insert_at,
        mode,
        target_before,
        target_after,
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyRangeArgs {
    /// Source file
    pub source_path: String,
    /// Start anchor line (exact)
    pub source_start: String,
    /// End anchor inclusive; omit=single line
    #[serde(default)]
    pub source_end: Option<String>,
    /// Target file
    pub target_path: String,
    /// Anchor for insert_after/before
    #[serde(default)]
    pub target_anchor: Option<String>,
    /// Insert position (default append)
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "append".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CopyRangeOutput {
    pub timeis: String,
    pub status: String,
    pub copied_lines: usize,
    pub source_range: [usize; 2],
    pub source_path: String,
    pub target_path: String,
    pub mode: String,
    pub insert_at: usize,
    pub lines_added: u32,
    pub lines_removed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_changed_line: Option<u32>,
}

pub struct CopyRangeTool {

    pub files: crate::file::FileRuntime,
}

impl CopyRangeTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: CopyRangeArgs,
    ) -> Result<CopyRangeOutput, ToolExecutionError> {
        let mode = Mode::parse(&args.mode).ok_or_else(|| {
            mutation_error(
                "invalid_mode",
                format!(
                    "invalid_mode: invalid mode — use one of: {}",
                    MODES.join(" | ")
                ),
                None,
                json!({}),
            )
        })?;
        let source_path = args.source_path;
        let target_path = args.target_path;
        let workspace = ctx.workspace_root.clone();
        let src =
            crate::file::apply_patch_engine::resolve_workspace_path(&workspace, Path::new(&source_path))
                .map_err(|error| {
                    mutation_error(
                        "path_outside_workspace",
                        format!("path_outside_workspace: {error}"),
                        None,
                        json!({}),
                    )
                })?;
        let tgt =
            crate::file::apply_patch_engine::resolve_workspace_path(&workspace, Path::new(&target_path))
                .map_err(|error| {
                    mutation_error(
                        "path_outside_workspace",
                        format!("path_outside_workspace: {error}"),
                        None,
                        json!({}),
                    )
                })?;

        let result = run_copy_range(
            &src,
            &tgt,
            &target_path,
            &ctx.session_id,
            &args.source_start,
            args.source_end.as_deref(),
            args.target_anchor.as_deref(),
            mode,
        )?;

        let ledger_key = resolve_mutation_path(ctx, &target_path);
        if let Ok(content) = std::fs::read_to_string(&tgt) {
            self.files.record_write(&ledger_key, &content);
        }

        let copied_lines = result.copied.len();
        let (before_lf, _) = crate::file::file_shared::normalize_newlines(&result.target_before);
        let (after_lf, _) = crate::file::file_shared::normalize_newlines(&result.target_after);
        let has_diff = before_lf != after_lf;
        let (lines_added, lines_removed, first_line) =
            crate::file::file_shared::diff_stats_between(&before_lf, &after_lf);

        Ok(CopyRangeOutput {
            timeis: crate::file::now_utc8(),
            status: "ok".to_string(),
            copied_lines,
            source_range: [result.range.0, result.range.1],
            source_path,
            target_path,
            mode: result.mode.name().to_string(),
            insert_at: result.insert_at,
            lines_added,
            lines_removed,
            first_changed_line: has_diff.then_some(first_line),
        })
    }
}

#[cfg(test)]
fn exec_copy_range_with_ws(
    files: &crate::file::FileRuntime,
    workspace: &str,
    args: &Value,
) -> crate::file::support::test_wire::TestToolResult {
    let ctx = crate::file::file_mutate::test_tool_context_in(
        workspace,
        "copy-range-compat",
        Duration::from_secs(60),
    );
    let typed: CopyRangeArgs =
        serde_json::from_value(args.clone()).expect("copy_range args decode");
    crate::file::support::test_wire::wire_of(
        || CopyRangeTool { files: files.clone() }.execute(&ctx, typed),
        |out| {
            format!(
                "[OK] copy_range — {} line(s) L{}-L{} copied: {} → {} ({} @{})",
                out.copied_lines,
                out.source_range[0],
                out.source_range[1],
                out.source_path,
                out.target_path,
                out.mode,
                out.insert_at
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, content) in files {
            let p = dir.path().join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, content).unwrap();
        }
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    fn run(
        files: &crate::file::FileRuntime,
        dir: &std::path::Path,
        src: &str,
        start: &str,
        end: Option<&str>,
        tgt: &str,
        anchor: Option<&str>,
        mode: &str,
    ) -> Result<String, String> {
        let mut args = serde_json::json!({
            "source_path": src,
            "source_start": start,
            "target_path": tgt,
            "mode": mode,
        });
        if let Some(e) = end {
            args["source_end"] = serde_json::json!(e);
        }
        if let Some(a) = anchor {
            args["target_anchor"] = serde_json::json!(a);
        }
        let result = exec_copy_range_with_ws(files, &dir.to_string_lossy(), &args);
        if result.is_success() {
            Ok(result.model_text().to_string())
        } else {
            Err(result.model_text().to_string())
        }
    }

    #[test]
    fn copies_range_to_append() {
        let (dir, ws) = setup(&[
            (
                "src.rs",
                "fn a() {}\nfn target() {\n    body\n}\nfn c() {}\n",
            ),
            ("dst.rs", "// header\n"),
        ]);
        let out = run(
            &crate::file::FileRuntime::default(),
            &ws,
            "src.rs",
            "fn target() {",
            Some("}"),
            "dst.rs",
            None,
            "append",
        )
        .unwrap();
        assert!(out.starts_with("[OK] copy_range"));
        assert!(out.contains("3 line(s)"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "// header\nfn target() {\n    body\n}\n"
        );
    }

    #[test]
    fn copies_single_line_without_source_end() {
        let (dir, ws) = setup(&[
            ("src.rs", "keep\nfn marker() {}\nkeep2\n"),
            ("dst.rs", "a\nb\n"),
        ]);
        run(
            &crate::file::FileRuntime::default(),
            &ws,
            "src.rs",
            "fn marker() {}",
            None,
            "dst.rs",
            None,
            "append",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "a\nb\nfn marker() {}\n"
        );
    }

    #[test]
    fn insert_after_anchor() {
        let (dir, ws) = setup(&[
            ("src.rs", "line1\nline2\nline3\n"),
            ("dst.rs", "head\nmid\ntail\n"),
        ]);
        run(
            &crate::file::FileRuntime::default(),
            &ws,
            "src.rs",
            "line2",
            None,
            "dst.rs",
            Some("mid"),
            "insert_after",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "head\nmid\nline2\ntail\n"
        );
    }

    #[test]
    fn insert_before_anchor() {
        let (dir, ws) = setup(&[("src.rs", "X1\nX2\n"), ("dst.rs", "a\nb\nc\n")]);
        run(
            &crate::file::FileRuntime::default(),
            &ws,
            "src.rs",
            "X1",
            Some("X2"),
            "dst.rs",
            Some("b"),
            "insert_before",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "a\nX1\nX2\nb\nc\n"
        );
    }

    #[test]
    fn prepend_to_file() {
        let (dir, ws) = setup(&[("src.rs", "HEADER\n"), ("dst.rs", "body\n")]);
        run(&crate::file::FileRuntime::default(), &ws, "src.rs", "HEADER", None, "dst.rs", None, "prepend").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "HEADER\nbody\n"
        );
    }

    #[test]
    fn ambiguous_source_start_rejected_with_candidates() {
        let (_dir, ws) = setup(&[("src.rs", "dup\nx\ndup\ny\n"), ("dst.rs", "out\n")]);
        let err = run(&crate::file::FileRuntime::default(), &ws, "src.rs", "dup", None, "dst.rs", None, "append").unwrap_err();
        assert!(err.contains("source_start_ambiguous"), "got: {err}");
        assert!(err.contains("L1"), "candidates expected, got: {err}");
        assert!(err.contains("L3"), "candidates expected, got: {err}");
    }

    #[test]
    fn end_anchor_missing_rejected() {
        let (_dir, ws) = setup(&[("src.rs", "start\nbody\n"), ("dst.rs", "out\n")]);
        let err = run(
            &crate::file::FileRuntime::default(),
            &ws,
            "src.rs",
            "start",
            Some("nope"),
            "dst.rs",
            None,
            "append",
        )
        .unwrap_err();
        assert!(err.contains("source_end_not_found"), "got: {err}");
    }

    #[test]
    fn same_file_insert_inside_range_rejected() {
        let (_dir, ws) = setup(&[("f.rs", "a\nb\nc\nd\n")]);
        let err = run(
            &crate::file::FileRuntime::default(),
            &ws,
            "f.rs",
            "b",
            Some("c"),
            "f.rs",
            Some("b"),
            "insert_after",
        )
        .unwrap_err();
        assert!(err.contains("insert_inside_range"), "got: {err}");
    }

    #[test]
    fn same_file_insert_after_range_allowed() {
        let (dir, ws) = setup(&[("f.rs", "a\nb\nc\nd\n")]);
        run(
            &crate::file::FileRuntime::default(),
            &ws,
            "f.rs",
            "b",
            Some("c"),
            "f.rs",
            Some("d"),
            "insert_before",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.rs")).unwrap(),
            "a\nb\nc\nb\nc\nd\n"
        );
    }

    #[test]
    fn crlf_target_uses_crlf_for_inserted_lines() {
        let (dir, ws) = setup(&[("src.rs", "s1\ns2\n"), ("dst.rs", "h1\r\nh2\r\n")]);
        run(&crate::file::FileRuntime::default(), &ws, "src.rs", "s1", Some("s2"), "dst.rs", None, "append").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dst.rs")).unwrap(),
            "h1\r\nh2\r\ns1\r\ns2\r\n"
        );
    }

    #[test]
    fn copy_range_ledger_key_matches_resolved_absolute_path() {

        let (dir, ws) = setup(&[("src.rs", "copied\n"), ("dst.rs", "head\n")]);
        let raw_src = "src.rs";
        let raw_tgt = "dst.rs";
        let files = crate::file::FileRuntime::default();
        run(&files, &ws, raw_src, "copied", None, raw_tgt, None, "append").unwrap();

        let expected_key = crate::permission::resolve_workspace_path(&ws.to_string_lossy(), raw_tgt);
        assert!(
            std::path::Path::new(&expected_key).is_absolute(),
            "resolve_workspace_path must yield an absolute key, got {expected_key}"
        );
        assert!(
            !expected_key.contains(r"\\\\?\\"),
            "ledger key must not carry a verbatim \\\\?\\ prefix: {expected_key}"
        );
        let wrote = std::fs::read_to_string(dir.path().join(raw_tgt)).unwrap();
        let expected_hash =
            crate::file::file_shared::content_hash(&crate::file::file_shared::normalize_newlines(&wrote).0);
        assert_eq!(
            files.last_hash(&expected_key),
            Some(expected_hash.clone()),
            "ledger key must be the resolved absolute path"
        );

        assert_eq!(
            files.last_hash(raw_tgt),
            None,
            "raw relative path must NOT be used as the ledger key"
        );
    }

    #[test]
    fn stale_file_check_sees_copy_range_write() {

        let (dir, ws) = setup(&[("src.rs", "copied\n"), ("dst.rs", "head\n")]);
        let raw_src = "src.rs";
        let raw_tgt = "dst.rs";

        let abs_tgt = std::path::Path::new(ws.to_string_lossy().as_ref())
            .join(raw_tgt)
            .to_string_lossy()
            .to_string();

        let files = crate::file::FileRuntime::default();
        let ws_str = ws.to_string_lossy().to_string();

        let read_result =
            crate::file::file_query::exec_read_with(&files, &serde_json::json!({"path": abs_tgt}));
        assert!(
            read_result.is_success(),
            "read failed: {}",
            read_result.model_text()
        );
        let baseline =
            crate::file::file_shared::content_hash(&crate::file::file_shared::normalize_newlines("head\n").0);
        assert_eq!(
            files.last_hash(&abs_tgt),
            Some(baseline.clone()),
            "read establishes the ledger baseline on the absolute key"
        );

        let result = exec_copy_range_with_ws(
            &files,
            &ws_str,
            &serde_json::json!({
                "source_path": raw_src,
                "source_start": "copied",
                "target_path": raw_tgt,
                "mode": "append",
            }),
        );
        assert!(
            result.is_success(),
            "copy_range failed: {}",
            result.model_text()
        );
        let after_copy = std::fs::read_to_string(dir.path().join(raw_tgt)).unwrap();
        assert_eq!(after_copy.replace("\r\n", "\n"), "head\ncopied\n");

        let disk_lf = crate::file::file_shared::normalize_newlines(&after_copy).0;
        assert_eq!(
            files.last_hash(&abs_tgt),
            Some(crate::file::file_shared::content_hash(&disk_lf)),
            "copy_range must refresh the ledger so STALE_FILE sees its write"
        );
        assert_ne!(
            files.last_hash(&abs_tgt),
            Some(baseline.clone()),
            "ledger key still holds the pre-copy fingerprint"
        );

        std::fs::write(dir.path().join(raw_tgt), "external edit\n").unwrap();
        let stale = crate::file::file_mutate::exec_write_file_with(&files, &serde_json::json!({
            "path": abs_tgt,
            "content": "clobbered\n",
        }));
        assert!(
            !stale.is_success(),
            "write after external change must be rejected as STALE_FILE via refreshed ledger"
        );
        assert!(
            stale.model_text().contains("stale_file"),
            "expected STALE_FILE, got: {}",
            stale.model_text()
        );
    }

    #[test]
    fn missing_anchor_when_mode_requires_it() {
        let (_dir, ws) = setup(&[("src.rs", "s\n"), ("dst.rs", "t\n")]);
        let err = run(&crate::file::FileRuntime::default(), &ws, "src.rs", "s", None, "dst.rs", None, "insert_after").unwrap_err();
        assert!(err.contains("missing_target_anchor"), "got: {err}");
    }
}
