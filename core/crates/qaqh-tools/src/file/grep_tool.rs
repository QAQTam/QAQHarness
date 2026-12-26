
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(test)]
use std::time::Duration;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::file::tool_api::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError};
use crate::file::walk_limit::{WalkLimit, WalkStop};

const DEFAULT_MAX_RESULTS: usize = 200;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrepArgs {
    /// Regex pattern.
    pub pattern: String,
    /// Target file or directory.
    #[serde(default)]
    pub path: Option<String>,
    /// File glob filter (e.g. "*.rs", "!*.md").
    #[serde(default)]
    pub glob: Option<String>,
    /// Context lines around each match.
    #[serde(default)]
    pub context: Option<u64>,
    /// Return matching file paths only.
    #[serde(default)]
    pub files_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GrepMatch {
    pub path: String,
    pub line: u64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct MatchLine {
    path: String,
    line: u64,
    content: String,
    is_context: bool,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct GrepOutput {
    pub status: String,
    pub matches: Vec<GrepMatch>,
    pub truncated: bool,
    pub count: usize,
    /// walk 因 tool deadline 提前停走——结果不完整。非 wire（skip）。
    #[serde(skip)]
    #[schemars(skip)]
    pub deadline_hit: bool,
    /// walk 因调用被取消而提前停走。非 wire（skip）。
    #[serde(skip)]
    #[schemars(skip)]
    pub cancelled_hit: bool,
    /// walk 扫过的可见文件数（skip；区分"无内容匹配"与"被 -g 筛空"）。
    #[serde(skip)]
    #[schemars(skip)]
    pub files_scanned: usize,
    /// 通过过滤器、实际进入内容搜索的文件数。
    #[serde(skip)]
    #[schemars(skip)]
    pub files_searched: usize,
    /// 与命中相邻的上下文行（仅在显式请求 context 时填充；不计入 count）。
    #[serde(skip)]
    #[schemars(skip)]
    pub context_lines: Vec<GrepMatch>,
    /// 仅返回命中文件路径模式（skip）。
    #[serde(skip)]
    #[schemars(skip)]
    pub files_only: bool,
}

pub struct GrepTool {

    pub files: crate::file::FileRuntime,
}

impl GrepTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: GrepArgs,
    ) -> Result<GrepOutput, ToolExecutionError> {
        let pattern = args.pattern.trim();
        if pattern.is_empty() {
            return Err(grep_error(
                "grep: 'pattern' is required (regex, e.g. \"fn main\" or \"TODO|FIXME\")",
            ));
        }
        let max_results = DEFAULT_MAX_RESULTS;
        let files_only = args.files_only;

        let matcher = RegexMatcherBuilder::new()
            .case_smart(true)
            .build(pattern)
            .map_err(|error| grep_error(format!("grep: invalid regex {pattern:?}: {error}")))?;

        let context_lines_radius = if files_only {
            0
        } else {
            args.context.unwrap_or(0) as usize
        };

        let globs: Vec<String> = args
            .glob
            .into_iter()
            .map(|glob| glob.trim().to_string())
            .filter(|glob| !glob.is_empty())
            .collect();

        for glob in &globs {
            let bare = glob.strip_prefix('!').unwrap_or(glob);
            if bare.is_empty() {
                return Err(grep_error(format!("grep: empty glob filter {glob:?}")));
            }
            if bare.contains(['\n', '\r']) {
                return Err(grep_error(format!(
                    "grep: invalid glob {glob:?}: embedded newline; pass filters like \"*.rs\""
                )));
            }
        }
        let (neg_globs, pos_globs): (Vec<&str>, Vec<&str>) = globs
            .iter()
            .map(String::as_str)
            .partition(|glob| glob.starts_with('!'));
        let compile_glob = |glob: &str| -> Result<globset::GlobMatcher, ToolExecutionError> {
            let bare = glob.strip_prefix('!').unwrap_or(glob);
            globset::GlobBuilder::new(bare)
                .literal_separator(true)
                .build()
                .map_err(|error| grep_error(format!("grep: invalid glob {glob:?}: {error}")))
                .map(|compiled| compiled.compile_matcher())
        };
        let mut pos_matchers: Vec<globset::GlobMatcher> = Vec::new();
        for glob in &pos_globs {
            pos_matchers.push(compile_glob(glob)?);
        }
        let mut neg_matchers: Vec<globset::GlobMatcher> = Vec::new();
        for glob in &neg_globs {
            neg_matchers.push(compile_glob(glob)?);
        }
        let glob_filter: Arc<dyn Fn(&str) -> bool + Send + Sync> = Arc::new(
            move |rel: &str| -> bool {

                let basename = rel.rsplit('/').next().unwrap_or(rel);
                let pos_hit = pos_matchers.is_empty()
                    || pos_matchers
                        .iter()
                        .any(|matcher| matcher.is_match(rel) || matcher.is_match(basename));
                if !pos_hit {
                    return false;
                }
                !neg_matchers
                    .iter()
                    .any(|matcher| matcher.is_match(rel) || matcher.is_match(basename))
            },
        );

        let ws_path = if ctx.workspace_root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            ctx.workspace_root.clone()
        };

        let strip_verbatim = qaqh_config_schema::platform::strip_verbatim;
        let ws_abs = ws_path.canonicalize().unwrap_or_else(|_| ws_path.clone());
        let ws_abs = strip_verbatim(&ws_abs);

        let root = match args
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            None => ws_abs.clone(),
            Some(raw_path) => {
                let path = std::path::Path::new(raw_path);
                let resolved = if path.is_absolute() {
                    crate::file::permission::normalize_lexically(path)
                } else {
                    crate::file::permission::normalize_lexically(&ws_path.join(path))
                };
                std::path::absolute(&resolved).unwrap_or(resolved)
            }
        };

        let matcher = Arc::new(matcher);
        let ws_abs = Arc::new(ws_abs);
        let limit = WalkLimit::from_ctx(ctx);
        let state = Arc::new(SearchState::new(max_results, self.files.clone()));

        if crate::file::sandbox_fs::is_routed(ctx) {
            let (files, walk_truncated) =
                crate::file::sandbox_fs::walk_files_in(ctx, &root, Some(50_000))
                    .map_err(|error| grep_error(format!("grep: {error}")))?;
            if walk_truncated {
                state.truncated.store(true, Ordering::Relaxed);
            }
            let mut searcher = SearcherBuilder::new()
                .line_number(!files_only)
                .after_context(context_lines_radius)
                .before_context(context_lines_radius)
                .binary_detection(BinaryDetection::quit(b'\x00'))
                .build();
            for path in files {
                match limit.stopped() {
                    Some(WalkStop::Cancelled) => {
                        state.cancelled_hit.store(true, Ordering::Relaxed);
                        break;
                    }
                    Some(WalkStop::Deadline) => {
                        state.deadline_hit.store(true, Ordering::Relaxed);
                        break;
                    }
                    None => {}
                }
                state.scanned.fetch_add(1, Ordering::Relaxed);
                let rel = path
                    .strip_prefix(ws_abs.as_path())
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if !glob_filter(&rel) {
                    continue;
                }
                if state.counted.load(Ordering::Acquire) >= state.max {
                    state.truncated.store(true, Ordering::Relaxed);
                    break;
                }
                let Ok(bytes) = crate::file::sandbox_fs::read_bytes_in(ctx, &path, 4 * 1024 * 1024)
                else {
                    continue;
                };
                state.searched.fetch_add(1, Ordering::Relaxed);
                let mut sink = CollectSink {
                    path: rel,
                    abs_path: path.to_string_lossy().into_owned(),
                    matches: Vec::new(),
                    max_matches: state
                        .max
                        .saturating_sub(state.counted.load(Ordering::Relaxed)),
                    truncated: false,
                    files_only,
                    files: state.files.clone(),
                };
                let _ = searcher.search_slice(matcher.as_ref(), &bytes, &mut sink);
                if sink.truncated {
                    state.truncated.store(true, Ordering::Relaxed);
                }
                if !sink.matches.is_empty() {
                    let fresh = sink.matches.iter().filter(|m| !m.is_context).count();
                    let total = {
                        let mut lines = state.lines.lock().unwrap_or_else(|e| e.into_inner());
                        lines.extend(sink.matches.drain(..));
                        state.counted.fetch_add(fresh, Ordering::AcqRel) + fresh
                    };
                    if total >= state.max {
                        state.truncated.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        } else {
            let walker = ignore::WalkBuilder::new(root)
                .standard_filters(true)
                .require_git(false)
                .build_parallel();
            walker.run(|| {
                let matcher = Arc::clone(&matcher);
                let glob_filter = Arc::clone(&glob_filter);
                let ws_abs = Arc::clone(&ws_abs);
                let state = Arc::clone(&state);
                let limit = limit.clone();
                let mut searcher = SearcherBuilder::new()
                    .line_number(!files_only)
                    .after_context(context_lines_radius)
                    .before_context(context_lines_radius)
                    .binary_detection(BinaryDetection::quit(b'\x00'))
                    .build();
                Box::new(move |entry| {
                    match limit.stopped() {
                        Some(WalkStop::Cancelled) => {
                            state.cancelled_hit.store(true, Ordering::Relaxed);
                            return ignore::WalkState::Quit;
                        }
                        Some(WalkStop::Deadline) => {
                            state.deadline_hit.store(true, Ordering::Relaxed);
                            return ignore::WalkState::Quit;
                        }
                        None => {}
                    }
                    let Ok(entry) = entry else {
                        return ignore::WalkState::Continue;
                    };
                    if !entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_file())
                    {
                        return ignore::WalkState::Continue;
                    }
                    state.scanned.fetch_add(1, Ordering::Relaxed);
                    let path = entry.path();
                    let rel = path
                        .strip_prefix(ws_abs.as_path())
                        .unwrap_or(path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    if !glob_filter(&rel) {
                        return ignore::WalkState::Continue;
                    }

                    if state.counted.load(Ordering::Acquire) >= state.max {
                        state.truncated.store(true, Ordering::Relaxed);
                        return ignore::WalkState::Quit;
                    }
                    state.searched.fetch_add(1, Ordering::Relaxed);
                    let mut sink = CollectSink {
                        path: rel,
                        abs_path: path.to_string_lossy().into_owned(),
                        matches: Vec::new(),
                        max_matches: state
                            .max
                            .saturating_sub(state.counted.load(Ordering::Relaxed)),
                        truncated: false,
                        files_only,
                        files: state.files.clone(),
                    };

                    let _ = searcher.search_path(matcher.as_ref(), path, &mut sink);
                    if sink.truncated {
                        state.truncated.store(true, Ordering::Relaxed);
                    }
                    if !sink.matches.is_empty() {
                        let fresh = sink.matches.iter().filter(|m| !m.is_context).count();
                        let total = {
                            let mut lines =
                                state.lines.lock().unwrap_or_else(|e| e.into_inner());
                            lines.extend(sink.matches.drain(..));
                            state.counted.fetch_add(fresh, Ordering::AcqRel) + fresh
                        };
                        if total >= state.max {
                            state.truncated.store(true, Ordering::Relaxed);
                            return ignore::WalkState::Quit;
                        }
                    }
                    ignore::WalkState::Continue
                })
            });
        }

        let mut all_matches =
            std::mem::take(&mut *state.lines.lock().unwrap_or_else(|e| e.into_inner()));
        all_matches.sort_by(|a, b| {
            (&a.path, a.line, a.is_context).cmp(&(&b.path, b.line, b.is_context))
        });
        all_matches.dedup_by(|later, earlier| {
            later.path == earlier.path && later.line == earlier.line
        });
        let mut kept: Vec<MatchLine> = Vec::new();
        let mut match_count = 0usize;
        let mut trimmed = false;
        for line in all_matches {
            if !line.is_context {
                if match_count >= max_results {
                    trimmed = true;
                    break;
                }
                match_count += 1;
            }
            kept.push(line);
        }
        let truncated = trimmed || state.truncated.load(Ordering::Relaxed);
        let mut matches = Vec::new();
        let mut context_lines = Vec::new();
        for m in kept {
            let entry = GrepMatch {
                path: m.path,
                line: m.line,
                content: m.content,
            };
            if m.is_context {
                context_lines.push(entry);
            } else {
                matches.push(entry);
            }
        }
        Ok(GrepOutput {
            status: "ok".to_string(),
            matches,
            truncated,
            count: match_count,
            deadline_hit: state.deadline_hit.load(Ordering::Relaxed),
            cancelled_hit: state.cancelled_hit.load(Ordering::Relaxed),
            files_scanned: state.scanned.load(Ordering::Relaxed),
            files_searched: state.searched.load(Ordering::Relaxed),
            context_lines,
            files_only,
        })
    }

}

fn grep_error(message: impl Into<String>) -> ToolExecutionError {
    ToolExecutionError::Recoverable(ToolError::new(ToolErrorKind::Execution, message))
}

struct SearchState {
    lines: Mutex<Vec<MatchLine>>,

    counted: AtomicUsize,
    truncated: AtomicBool,

    scanned: AtomicUsize,

    searched: AtomicUsize,
    deadline_hit: AtomicBool,
    cancelled_hit: AtomicBool,
    max: usize,

    files: crate::file::FileRuntime,
}

impl SearchState {
    fn new(max: usize, files: crate::file::FileRuntime) -> Self {
        Self {
            lines: Mutex::new(Vec::new()),
            counted: AtomicUsize::new(0),
            truncated: AtomicBool::new(false),
            scanned: AtomicUsize::new(0),
            searched: AtomicUsize::new(0),
            deadline_hit: AtomicBool::new(false),
            cancelled_hit: AtomicBool::new(false),
            max,
            files,
        }
    }
}

struct CollectSink {
    path: String,

    abs_path: String,
    matches: Vec<MatchLine>,
    max_matches: usize,
    truncated: bool,
    files_only: bool,

    files: crate::file::FileRuntime,
}

impl Sink for CollectSink {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.matches.iter().filter(|m| !m.is_context).count() >= self.max_matches {
            self.truncated = true;
            return Ok(false);
        }

        self.files.record_grep(&self.abs_path);
        if self.files_only {
            self.matches.push(MatchLine {
                path: self.path.clone(),
                line: 0,
                content: String::new(),
                is_context: false,
            });
            return Ok(false);
        }
        let content = mat
            .lines()
            .next()
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .unwrap_or_default();
        let content = content.trim_end_matches(['\n', '\r']).to_string();
        self.matches.push(MatchLine {
            path: self.path.clone(),
            line: mat.line_number().unwrap_or(0),
            content,
            is_context: false,
        });
        Ok(true)
    }

    fn context(
        &mut self,
        _searcher: &Searcher,
        context: &SinkContext<'_>,
    ) -> Result<bool, Self::Error> {

        if self.truncated {
            return Ok(false);
        }
        let content = String::from_utf8_lossy(context.bytes())
            .trim_end_matches(['\n', '\r'])
            .to_string();
        self.matches.push(MatchLine {
            path: self.path.clone(),
            line: context.line_number().unwrap_or(0),
            content,
            is_context: true,
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn setup(files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, content) in files {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, content).unwrap();
        }
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn ctx(root: &Path) -> ToolCallContext {
        ToolCallContext {
            call_id: "grep-test".to_string(),
            session_id: "grep-test-session".to_string(),
            workspace_root: root.to_path_buf(),
            permission_level: crate::file::permission::PermissionLevel::ReadOnly,
            sandbox: crate::file::tool_api::SandboxMode::Main,
            sandbox_spec: crate::file::tool_api::SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(60),
            cancellation: crate::file::tool_api::CancellationToken::new(),
                exec_progress: None,
            exec_host: None,
            official_web: None,
            source: crate::file::tool_api::ToolCallSource::Model,
        }
    }

    fn parse_args(args: serde_json::Value) -> GrepArgs {
        serde_json::from_value(args).expect("valid grep args")
    }

    #[allow(clippy::result_large_err)]
    fn run(root: &Path, args: serde_json::Value) -> Result<GrepOutput, ToolExecutionError> {
        GrepTool { files: crate::file::FileRuntime::default() }.execute(&ctx(root), parse_args(args))
    }

    fn error_code(error: ToolExecutionError) -> String {
        match error {
            ToolExecutionError::Recoverable(error) => error.code.as_str().to_string(),
            ToolExecutionError::Fatal(error) => error.code,
        }
    }

    #[test]
    fn basic_search_returns_path_line_content() {
        let (_dir, root) = setup(&[
            ("src/a.rs", "fn alpha() {}\nlet x = 1;\n"),
            ("src/b.rs", "fn beta() {}\n"),
            ("README.md", "no code here\n"),
        ]);
        let output = run(&root, serde_json::json!({ "pattern": "fn \\w+" })).expect("grep");
        assert_eq!(output.status, "ok");
        assert_eq!(output.count, 2);
        assert_eq!(output.matches[0].line, 1);
        assert!(output.matches[0].content.contains("fn "));
    }

    #[test]
    fn path_argument_scopes_search() {
        let (_dir, root) = setup(&[("src/a.rs", "fn alpha() {}\n"), ("b.rs", "fn beta() {}\n")]);
        let single = run(
            &root,
            serde_json::json!({ "pattern": "fn ", "path": "src" }),
        )
        .expect("path scope");
        assert_eq!(single.count, 1);
        assert!(single.matches[0].path.ends_with("a.rs"));
    }

    #[test]
    fn bare_glob_string_is_a_single_filter() {
        let (_dir, root) = setup(&[("a.rs", "target\n"), ("a.md", "target\n")]);
        let output = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "*.rs" }),
        )
        .expect("glob filter");
        assert_eq!(output.count, 1);
        assert!(output.matches[0].path.ends_with("a.rs"));

        let excluded = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "!*.md" }),
        )
        .expect("negated glob filter");
        assert_eq!(excluded.count, 1);
        assert!(excluded.matches[0].path.ends_with("a.rs"));
    }

    #[test]
    fn smart_case_is_insensitive_for_lowercase_and_sensitive_for_uppercase() {
        let (_dir, root) = setup(&[("f.txt", "Hello\nhello\nWORLD\n")]);
        let lower = run(&root, serde_json::json!({ "pattern": "hello" })).expect("grep");
        assert_eq!(lower.count, 2, "all-lowercase pattern matches both cases");
        let upper = run(&root, serde_json::json!({ "pattern": "Hello" })).expect("grep");
        assert_eq!(upper.count, 1, "uppercase pattern is case-sensitive");
        assert_eq!(upper.matches[0].line, 1);
    }

    #[test]
    fn files_only_returns_unique_paths_and_short_circuits() {
        let (_dir, root) = setup(&[
            ("src/a.rs", "needle one\nneedle two\nneedle three\n"),
            ("src/b.rs", "needle here\n"),
            ("src/c.rs", "nothing\n"),
        ]);
        let output = run(
            &root,
            serde_json::json!({ "pattern": "needle", "files_only": true, "context": 2 }),
        )
        .expect("files_only grep");
        assert!(output.files_only);
        assert_eq!(output.count, 2);
        assert_eq!(output.matches.len(), 2);
        assert!(output.context_lines.is_empty());
        let paths: Vec<&str> = output.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, vec!["src/a.rs", "src/b.rs"]);
    }

    #[test]
    fn default_cap_truncates_beyond_200_hits() {
        let lines: String = (0..220).map(|i| format!("hit line {i}\n")).collect();
        let (_dir, root) = setup(&[("many.txt", &lines)]);
        let output = run(&root, serde_json::json!({ "pattern": "hit" })).expect("grep");
        assert_eq!(output.count, DEFAULT_MAX_RESULTS);
        assert!(output.truncated);
        assert_eq!(output.matches.len(), DEFAULT_MAX_RESULTS);
    }

    #[test]
    fn no_match_is_ok_with_zero_count() {
        let (_dir, root) = setup(&[("f.txt", "abc\n")]);
        let output = run(&root, serde_json::json!({ "pattern": "zzz" })).expect("grep");
        assert_eq!(output.status, "ok");
        assert_eq!(output.count, 0);
        assert!(output.matches.is_empty());
    }

    #[test]
    fn invalid_regex_and_empty_pattern_fail_closed() {
        let (_dir, root) = setup(&[("f.txt", "abc\n")]);
        let error = run(&root, serde_json::json!({ "pattern": "(" })).expect_err("invalid regex");
        assert_eq!(error_code(error), "execution");

        let empty = run(&root, serde_json::json!({ "pattern": "   " })).expect_err("empty pattern");
        assert_eq!(error_code(empty), "execution");

        assert!(
            serde_json::from_value::<GrepArgs>(serde_json::json!({})).is_err(),
            "missing pattern must fail schema decode"
        );
    }

    #[test]
    fn context_lines_stay_separate_from_canonical_matches_and_are_returned() {
        let (_dir, root) = setup(&[("f.txt", "a\nTARGET\nc\n")]);
        let output = run(
            &root,
            serde_json::json!({ "pattern": "TARGET", "context": 1 }),
        )
        .expect("grep");
        assert_eq!(output.count, 1);
        assert_eq!(output.matches.len(), 1);
        assert_eq!(output.matches[0].line, 2);
        assert_eq!(output.matches[0].content, "TARGET");

        assert!(
            output
                .matches
                .iter()
                .all(|hit| hit.content != "a" && hit.content != "c"),
            "context lines leaked into canonical matches: {:?}",
            output.matches
        );
        let ctx_lines: Vec<(u64, &str)> = output
            .context_lines
            .iter()
            .map(|hit| (hit.line, hit.content.as_str()))
            .collect();
        assert_eq!(
            ctx_lines,
            vec![(1, "a"), (3, "c")],
            "requested context lines must be preserved for model projection"
        );
    }

    #[test]
    fn path_outside_workspace_is_searched_read_free() {

        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("needle.txt"), "abc\n").unwrap();

        let output = run(
            &ws,
            serde_json::json!({
                "pattern": "abc",
                "path": outside.join("needle.txt").to_string_lossy(),
            }),
        )
        .expect("outside-path grep must succeed (reads are workspace-free)");
        assert_eq!(output.count, 1);
        assert!(output.matches[0].path.contains("needle.txt"));
    }

    #[test]
    fn gitignored_files_are_skipped() {
        let (_dir, root) = setup(&[
            ("keep.txt", "needle\n"),
            (".gitignore", "skip.txt\n"),
            ("skip.txt", "needle\n"),
        ]);
        let output = run(&root, serde_json::json!({ "pattern": "needle" })).expect("grep");
        assert_eq!(output.count, 1);
        assert!(output.matches[0].path.contains("keep.txt"));
    }

    #[test]
    fn grep_schema_is_slim_and_rejects_retired_knobs() {
        let schema = crate::file::tool_api::schema::schema_of::<GrepArgs>();
        let props = schema["properties"].as_object().expect("properties");
        assert_eq!(props.len(), 5, "schema: {schema}");
        for key in ["pattern", "path", "glob", "context", "files_only"] {
            assert!(props.contains_key(key), "missing {key}: {schema}");
        }
        assert_eq!(schema["required"], serde_json::json!(["pattern"]));
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
        for retired in [
            serde_json::json!({ "pattern": "x", "paths": ["src"] }),
            serde_json::json!({ "pattern": "x", "case_sensitive": true }),
            serde_json::json!({ "pattern": "x", "context_before": 1 }),
            serde_json::json!({ "pattern": "x", "context_after": 1 }),
            serde_json::json!({ "pattern": "x", "max_results": 10 }),
        ] {
            assert!(
                serde_json::from_value::<GrepArgs>(retired.clone()).is_err(),
                "retired knob must fail closed: {retired}"
            );
        }
    }

    #[test]
    fn invalid_glob_filter_is_rejected_not_silently_swallowed() {
        let (_dir, root) = setup(&[("a.rs", "target\n")]);
        let error = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "src\n*.rs" }),
        )
        .expect_err("embedded-newline glob must error");
        assert_eq!(error_code(error), "execution");

        let error = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "[" }),
        )
        .expect_err("unclosed glob must error");
        assert_eq!(error_code(error), "execution");

        let output = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "\n\n*.rs\n\n" }),
        )
        .expect("outer whitespace is trimmed, glob stays valid");
        assert_eq!(output.count, 1);
    }

    #[test]
    fn glob_excluding_every_file_says_so_instead_of_no_matches() {
        let (_dir, root) = setup(&[("a.rs", "target\n"), ("b.md", "target\n")]);
        let output = run(
            &root,
            serde_json::json!({ "pattern": "target", "glob": "nope/*.rs" }),
        )
        .expect("grep");
        assert_eq!(output.count, 0);

        assert!(output.files_scanned > 0, "walk must have scanned files");
        assert_eq!(output.files_searched, 0, "glob filter must exclude every file");
    }

    #[test]
    fn grep_deadline_and_cancel_stop_walk_with_marker() {
        let (_dir, root) = setup(&[("a.rs", "target\n"), ("b.rs", "target\n")]);

        let mut tool_ctx = ctx(root.as_path());
        tool_ctx.timeout = Duration::from_nanos(1);
        let output = (GrepTool {
            files: crate::file::FileRuntime::default(),
        })
        .execute(
            &tool_ctx,
            parse_args(serde_json::json!({ "pattern": "target" })),
        )
        .expect("deadline stop returns partial results, not an error");
        assert!(output.deadline_hit, "1ns deadline must trip");

        let tool_ctx = ctx(root.as_path());
        tool_ctx.cancellation.cancel();
        let output = (GrepTool {
            files: crate::file::FileRuntime::default(),
        })
        .execute(
            &tool_ctx,
            parse_args(serde_json::json!({ "pattern": "target" })),
        )
        .expect("cancelled stop returns partial results, not an error");
        assert!(output.cancelled_hit);
    }
}
