
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::time::Duration;

use crate::file::apply_patch_engine::EngineError;
use crate::file::file_mutate::mutation_error;
use crate::file::tool_api::{ToolCallContext, ToolExecutionError};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPatchArgs {

    /// Codex patch text.
    #[serde(alias = "patch")]
    pub input: String,
    /// Preview only.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPatchPreviewArgs {

    /// Codex patch text to preflight without writing files.
    #[serde(alias = "patch")]
    pub input: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ApplyPatchOutput {
    pub timeis: String,
    pub status: String,
    pub format: String,
    pub dry_run: bool,
    pub files: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overwritten: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub touched: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_id: Option<String>,
}

pub struct ApplyPatchTool {

    pub files: crate::file::FileRuntime,
}

impl ApplyPatchTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ApplyPatchArgs,
    ) -> Result<ApplyPatchOutput, ToolExecutionError> {
        use crate::file::apply_patch_engine::{apply_patch_engine, dry_run_patch_engine};

        if args.input.is_empty() {
            return Err(mutation_error(
                "parse_error",
                "apply_patch: missing 'patch'",
                Some(
                    "Provide a Codex-format patch: '*** Begin Patch' ... '*** End Patch' (call skill_list name='qaqh-apply-patch' for syntax).",
                ),
                json!({}),
            ));
        }

        let patch = args.input;
        let dry_run = args.dry_run;
        let outcome = if dry_run {
            dry_run_patch_engine(&patch, &ctx.workspace_root)
        } else {
            apply_patch_engine(&patch, &ctx.workspace_root)
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                let (code, hint) = error_code_and_hint(&error);
                return Err(mutation_error(
                    code,
                    error.to_string(),
                    Some(&hint),
                    json!({}),
                ));
            }
        };

        let mut insertions = 0usize;
        let mut deletions = 0usize;

        for delta in &outcome.deltas {
            let operation = if delta.old.is_none() {
                "add"
            } else if delta.new.is_none() {
                "delete"
            } else {
                "update"
            };
            let (added, removed) = match (&delta.old, &delta.new) {
                (None, Some(new)) => (new.lines().count(), 0usize),
                (Some(old), None) => (0usize, old.lines().count()),
                (Some(old), Some(new)) => {
                    let (added, removed, _) = crate::file::file_shared::diff_stats_between(old, new);
                    (added as usize, removed as usize)
                }
                (None, None) => (0usize, 0usize),
            };
            insertions += added;
            deletions += removed;

            if !dry_run {
                if let Some(new) = &delta.new {

                    self.files.record_write(&delta.resolved_path, new);
                }
                crate::file::journal::record_change(
                    &ctx.session_id,
                    "",
                    "apply_patch",
                    &delta.path,
                    operation,
                    delta.old.as_deref(),
                    delta.new.as_deref(),
                    "ok",
                );
            }
        }

        let files = outcome.affected.added.len()
            + outcome.affected.modified.len()
            + outcome.affected.deleted.len();
        let overwritten: Vec<String> = Vec::new();
        let touched: Vec<String> = if dry_run {
            outcome
                .deltas
                .iter()
                .map(|delta| delta.path.clone())
                .collect()
        } else {
            Vec::new()
        };
        let pending_id = if dry_run {
            Some(crate::file::pending::store("apply_patch", &json!({"input": patch})))
        } else {
            None
        };

        Ok(ApplyPatchOutput {
            timeis: crate::file::now_utc8(),
            status: "ok".to_string(),
            format: "codex".to_string(),
            dry_run,
            files,
            insertions,
            deletions,
            added: outcome.affected.added,
            modified: outcome.affected.modified,
            deleted: outcome.affected.deleted,
            overwritten,
            touched,
            pending_id,
        })
    }
}

fn error_code_and_hint(error: &EngineError) -> (&'static str, String) {
    match error {
        EngineError::Partial { error, .. } => {
            let (code, hint) = error_code_and_hint(error);
            (
                code,
                format!(
                    "{hint} NOTE: hunks are applied one at a time and are NOT atomic — the already-applied files keep their changes. Fix and re-send ONLY the failed part, or verify them with `git diff`/read first."
                ),
            )
        }
        EngineError::Parse(_) => (
            "parse_error",
            "The patch does not follow the Codex apply-patch format: start with '*** Begin Patch', end with '*** End Patch'; hunk lines start with '+' (add), '-' (remove), ' ' (context); '@@' starts a chunk (optionally with a context line).".to_string(),
        ),
        EngineError::Compute(_) => (
            "no_match",
            "The engine could not find the expected lines in the target file (4-tier matching: exact → trailing-whitespace → trimmed → typographic-punctuation-normalised; does not normalise NFC/NFD or fullwidth characters). Check the 'old' lines against the file; use '@@ <context>' to anchor the chunk, or '*** End of File' for end-of-file hunks.".to_string(),
        ),
        EngineError::EmptyPatch => (
            "empty_patch",
            "The patch parsed to zero hunks; at least one '*** Add File: / *** Delete File: / *** Update File:' section is required.".to_string(),
        ),
        EngineError::Io { .. } => (
            "io_error",
            "A filesystem operation failed (read/write/remove).".to_string(),
        ),
        EngineError::PathOutsideWorkspace { .. } => (
            "path_outside_workspace",
            "The patch path lexically resolved inside the workspace but escapes it via a symbolic link; such hidden escapes are rejected. Genuinely cross-workspace targets (absolute paths / '..' escapes) are allowed after permission approval at admission.".to_string(),
        ),
        EngineError::SymlinkTarget { .. } => (
            "symlink_target",
            "Patch paths must not be symbolic links: resolve the link and retry with the real target path (links are never replaced or written through).".to_string(),
        ),
        EngineError::WouldOverwrite { .. } => (
            "would_overwrite",
            "'*** Add File:' targets an existing file; refusing to overwrite. Use '*** Update File:' to edit it in place, or use the 'write' tool to replace the file wholesale.".to_string(),
        ),
        EngineError::DuplicatePath { .. } => (
            "duplicate_path",
            "Two or more hunks resolve to the same file (e.g. 'a.txt' and './a.txt', or case-variant spellings on Windows). Merge them into a single '*** Update File:' hunk, or target distinct paths — nothing was written."
                .to_string(),
        ),
    }
}

#[cfg(test)]
pub(super) fn exec_apply_patch_in_ws(
    files: &crate::file::FileRuntime,
    workspace: &str,
    args: &Value,
) -> crate::file::support::test_wire::TestToolResult {
    let ctx = crate::file::file_mutate::test_tool_context_in(
        workspace,
        "apply-patch-compat",
        Duration::from_secs(60),
    );
    let typed: ApplyPatchArgs =
        serde_json::from_value(args.clone()).expect("apply_patch args decode");
    crate::file::support::test_wire::wire_of_with_diff(
        || ApplyPatchTool { files: files.clone() }.execute(&ctx, typed),
        |out| {
            format!(
                "{} file(s): +{} -{}; added {:?}, modified {:?}, deleted {:?}",
                out.files, out.insertions, out.deletions, out.added, out.modified, out.deleted
            )
        },
        |_| None,
    )
}

    #[cfg(test)]
    fn apply_result_in(workspace: &str, patch: &str, dry_run: bool) -> crate::file::support::test_wire::TestToolResult {
        let mut args = serde_json::json!({ "patch": patch });
        if dry_run {
            args["dry_run"] = serde_json::json!(true);
        }
        exec_apply_patch_in_ws(&crate::file::FileRuntime::default(), workspace, &args)
    }

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(dir: &std::path::Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {:?} failed ({}): stdout={} stderr={}",
            args,
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    fn repo_with_commit(files: &[(&str, &str)]) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().expect("temp repo");
        git_ok(dir.path(), &["init"]);
        for (name, content) in files {
            let p = dir.path().join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, content).expect("write fixture");
            git_ok(dir.path(), &["-c", "core.autocrlf=false", "add", "--", name]);
        }
        git_ok(
            dir.path(),
            &[
                "-c",
                "user.name=QAQ-Harness Test",
                "-c",
                "user.email=qaqh-test@local",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        );
        let ws = dir.path().to_str().unwrap().to_string();
        (dir, ws)
    }

    fn run_in(files: &crate::file::FileRuntime, ws: &str, patch: &str, extra: serde_json::Value) -> serde_json::Value {
        let mut args = serde_json::json!({ "patch": patch });
        if let Some(obj) = extra.as_object() {
            for (k, v) in obj {
                args[k] = v.clone();
            }
        }
        let result = exec_apply_patch_in_ws(files, ws, &args);
        if let Some(err) = &result.payload.error {
            return serde_json::json!({
                "status": "error",
                "code": err.code,
                "message": err.message,
                "hint": err.hint,
            });
        }
        let data = result.output.clone();
        if data.as_object().is_some_and(|o| !o.is_empty()) {
            data
        } else {
            let raw = result.model_text();
            match serde_json::from_str::<serde_json::Value>(raw) {
                Ok(v) if v.is_object() => v,
                _ => serde_json::json!({ "status": "error", "raw": raw }),
            }
        }
    }

    #[test]
    fn canonical_input_field_and_legacy_patch_alias_both_parse() {
        let (_dir, ws) = repo_with_commit(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        let files = crate::file::FileRuntime::default();
        let patch_a = "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+ONE\n*** End Patch\n";
        let patch_b = "*** Begin Patch\n*** Update File: b.txt\n@@\n-two\n+TWO\n*** End Patch\n";
        let legacy = exec_apply_patch_in_ws(&files, &ws, &serde_json::json!({ "patch": patch_a }));
        assert!(
            legacy.payload.error.is_none(),
            "alias `patch` must parse: {:?}",
            legacy.payload.error
        );
        let canonical = exec_apply_patch_in_ws(&files, &ws, &serde_json::json!({ "input": patch_b }));
        assert!(
            canonical.payload.error.is_none(),
            "canonical `input` must parse: {:?}",
            canonical.payload.error
        );
    }

    #[test]
    fn codex_format_routes_to_engine_and_writes() {

        let (dir, ws) = repo_with_commit(&[("a.txt", "line1\nline2\nline3\n")]);
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-line2
+LINE2
*** End Patch
";
        let out = run_in(&crate::file::FileRuntime::default(), &ws, patch, serde_json::json!({}));
        assert_eq!(out["status"], "ok", "got: {out}");
        assert_eq!(out["format"], "codex");
        assert_eq!(out["files"], 1);
        assert_eq!(out["insertions"], 1);
        assert_eq!(out["deletions"], 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "line1\nLINE2\nline3\n"
        );
    }

    #[test]
    fn codex_format_dry_run_prechecks_without_writing() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "line1\nline2\n")]);
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-line2
++LINE2
*** End Patch
";
        let out = run_in(&crate::file::FileRuntime::default(), &ws, patch, serde_json::json!({ "dry_run": true }));
        assert_eq!(out["status"], "ok", "got: {out}");
        assert_eq!(out["dry_run"], true);
        assert_eq!(out["files"], 1);
        assert!(out["touched"][0].as_str().unwrap().ends_with("a.txt"));

        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nline2\n"
        );
    }

    #[test]
    fn codex_format_no_match_rejects_with_zero_changes() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "line1\nline2\n")]);
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-never-exists
++NOPE
*** End Patch
";
        let out = run_in(&crate::file::FileRuntime::default(), &ws, patch, serde_json::json!({}));
        assert_eq!(out["status"], "error", "got: {out}");
        assert_eq!(out["code"], "no_match");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nline2\n"
        );
    }

    #[test]
    fn add_file_refuses_existing_path() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "one\ntwo\nthree\nfour\nfive\n")]);
        let patch = "\
*** Begin Patch
*** Add File: a.txt
+clobbered
*** End Patch
";
        let out = run_in(&crate::file::FileRuntime::default(), &ws, patch, serde_json::json!({ "dry_run": true }));
        assert_eq!(out["status"], "error", "got: {out}");
        assert_eq!(out["code"], "would_overwrite", "got: {out}");
        let hint = out["hint"].as_str().unwrap_or_default();
        assert!(
            hint.contains("overwrite"),
            "hint must state the overwrite: {out}"
        );

        assert!(out.get("pending_id").is_none(), "got: {out}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "one\ntwo\nthree\nfour\nfive\n"
        );
    }

    #[test]
    fn add_file_refuses_existing_file_on_real_apply() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "one\ntwo\nthree\nfour\nfive\n")]);
        let patch = "\
*** Begin Patch
*** Add File: a.txt
+clobbered
*** End Patch
";
        let out = run_in(&crate::file::FileRuntime::default(), &ws, patch, serde_json::json!({}));
        assert_eq!(out["status"], "error", "got: {out}");
        assert_eq!(out["code"], "would_overwrite", "got: {out}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "one\ntwo\nthree\nfour\nfive\n"
        );
    }

    #[test]
    fn update_refreshes_file_state_for_followup_edit() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "one\ntwo\n")]);
        let abs = dir.path().canonicalize().unwrap().join("a.txt");
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+updated\n*** End Patch\n";
        let files = crate::file::FileRuntime::default();
        let out = run_in(&files, &ws, patch, serde_json::json!({}));
        assert_eq!(out["status"], "ok", "got: {out}");

        let abs = abs.to_string_lossy().to_string();
        assert_eq!(
            files.last_hash(&abs),
            Some(crate::file::file_shared::content_hash("updated\ntwo\n")),
            "apply_patch must refresh the ledger key for the updated file"
        );

        let ok = crate::file::edit::exec_edit_with(&files, &serde_json::json!({
            "path": abs,
            "old_str": "updated",
            "new_str": "UPDATED",
        }));
        assert!(
            ok.is_success(),
            "follow-up edit must see the new content: {}",
            ok.model_text()
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "UPDATED\ntwo\n"
        );
    }

    #[test]
    fn failed_hunk_aborts_atomically_without_writing_earlier_files() {
        let (dir, ws) = repo_with_commit(&[("a.txt", "alpha\n"), ("b.txt", "beta\n")]);
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-alpha
+ALPHA
*** Update File: b.txt
@@
-THIS LINE IS ABSENT
+whatever
*** End Patch
";
        let result = exec_apply_patch_in_ws(
            &crate::file::FileRuntime::default(),
            &ws,
            &serde_json::json!({ "patch": patch }),
        );
        let envelope = result.payload.render_xml_envelope();
        assert!(
            envelope.contains("error_code=\"no_match\""),
            "got: {envelope}"
        );
        assert!(
            !envelope.contains("already applied:"),
            "atomic precheck must not report partial writes on no_match: {envelope}"
        );

        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "alpha\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "beta\n"
        );
    }

    #[test]
    fn multi_file_no_match_leaves_all_earlier_files_untouched() {
        let mut files: Vec<(String, String)> = (0..20)
            .map(|i| (format!("d{i}.txt"), format!("v{i}\n")))
            .collect();
        files.push(("zz.txt".to_string(), "keep\n".to_string()));
        let owned: Vec<(&str, &str)> = files
            .iter()
            .map(|(n, c)| (n.as_str(), c.as_str()))
            .collect();
        let (dir, ws) = repo_with_commit(&owned);
        let mut patch = String::from("*** Begin Patch\n");
        for i in 0..20 {
            patch.push_str(&format!("*** Update File: d{i}.txt\n@@\n-v{i}\n+V{i}\n"));
        }
        patch.push_str("*** Update File: zz.txt\n@@\n-ABSENT LINE\n+whatever\n*** End Patch\n");
        let result = exec_apply_patch_in_ws(
            &crate::file::FileRuntime::default(),
            &ws,
            &serde_json::json!({ "patch": patch }),
        );
        let envelope = result.payload.render_xml_envelope();
        assert!(envelope.contains("error_code=\"no_match\""), "got: {envelope}");
        assert!(envelope.contains("zz.txt"), "failed path must appear: {envelope}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("d0.txt")).unwrap(),
            "v0\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("d19.txt")).unwrap(),
            "v19\n"
        );
    }

    #[test]
    fn created_file_is_reported_in_the_affected_sets() {
        let (dir, workspace) = repo_with_commit(&[]);
        let patch = "*** Begin Patch\n*** Add File: codex-receipt.txt\n+hello\n*** End Patch\n";
        let result = exec_apply_patch_in_ws(
            &crate::file::FileRuntime::default(),
            &workspace,
            &serde_json::json!({"patch": patch}),
        );
        assert!(result.is_success(), "{}", result.model_text());
        assert_eq!(result.output["files"], serde_json::json!(1));
        assert_eq!(result.output["insertions"], serde_json::json!(1));
        assert_eq!(
            result.output["added"],
            serde_json::json!(["codex-receipt.txt"])
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("codex-receipt.txt")).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn multi_file_patch_reports_and_applies_every_file() {
        let (dir, workspace) =
            repo_with_commit(&[("a.txt", "line1\nline2\nline3\n"), ("c.txt", "gone\n")]);
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-line2
+LINE2
*** Add File: b.txt
+fresh
*** Delete File: c.txt
*** End Patch
";
        let result = apply_result_in(&workspace, patch, false);
        assert!(result.is_success(), "{}", result.model_text());
        assert_eq!(
            result.output["added"],
            serde_json::json!(["b.txt"]),
            "got: {}",
            result.output
        );
        assert_eq!(result.output["modified"], serde_json::json!(["a.txt"]));
        assert_eq!(result.output["deleted"], serde_json::json!(["c.txt"]));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nLINE2\nline3\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "fresh\n"
        );
        assert!(
            !dir.path().join("c.txt").exists(),
            "delete must remove c.txt"
        );
    }

    #[test]
    fn dry_run_preview_writes_nothing_and_returns_a_pending_id() {
        let (dir, workspace) = repo_with_commit(&[("a.txt", "line1\nline2\n")]);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-line2\n+LINE2\n*** End Patch\n";
        let result = apply_result_in(&workspace, patch, true);
        assert!(result.is_success(), "{}", result.model_text());
        assert!(
            result.output["pending_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
            "dry_run must expose a pending_id: {}",
            result.output
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "line1\nline2\n",
            "预览不落盘"
        );
    }

    #[test]
    fn crlf_file_keeps_its_line_endings_and_only_the_edited_line_changes() {
        let (dir, workspace) = repo_with_commit(&[("w.txt", "line1\r\nline2\r\nline3\r\n")]);
        let patch = "*** Begin Patch\n*** Update File: w.txt\n@@\n-line2\n+LINE2\n*** End Patch\n";
        let result = apply_result_in(&workspace, patch, false);
        assert!(result.is_success(), "{}", result.model_text());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("w.txt")).unwrap(),
            "line1\r\nLINE2\r\nline3\r\n",
            "只有被编辑的那一行变化，行尾保持 CRLF"
        );
    }

    #[cfg(unix)]
    #[test]
    fn apply_patch_rejects_symlink_target() {
        let (dir, ws) = repo_with_commit(&[("target.txt", "hello\n")]);
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n@@\n-hello\n+HELLO\n*** End Patch\n",
            link.display()
        );
        let out = run_in(&crate::file::FileRuntime::default(), &ws, &patch, serde_json::json!({}));
        assert_eq!(out["code"], "symlink_target", "got: {out}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello\n");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}
