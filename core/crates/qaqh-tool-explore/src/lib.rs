#![cfg_attr(not(test), deny(unsafe_code))]

mod lang;
mod manifest;

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ignore::WalkState;
use qaqh_tool_core::v2::{ExploreEntry, ExploreLangCount, FoldPolicy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use qaqh_tool_core::tool_api::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError};
use qaqh_tool_core::walk_limit::{WalkLimit, WalkStop};

use self::lang::{Lang, extract_ast, import_stems, truncate_chars};
use self::manifest::summarize_structured;

const DEFAULT_MAX_DEPTH: usize = 6;
const MIN_MAX_DEPTH: usize = 1;
const MAX_MAX_DEPTH: usize = 12;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_SCAN_FILES: usize = 5_000;
const MAX_PARSE_FILES: usize = 600;
const BINARY_PROBE_BYTES: usize = 4 * 1024;
const MANIFEST_BUDGET_RATIO_NUM: usize = 15;
const MANIFEST_BUDGET_RATIO_DEN: usize = 100;
const STRUCTURE_BUDGET_RATIO_NUM: usize = 25;
const STRUCTURE_BUDGET_RATIO_DEN: usize = 100;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreArgs {
    /// Directory to scan (default ".").
    #[serde(default)]
    pub path: Option<String>,
    /// Optional space-separated keywords to rank matching files and symbols.
    #[serde(default)]
    pub query: Option<String>,
    /// Max directory traversal depth (default 6, clamped 1..=12).
    #[serde(default)]
    pub max_depth: Option<u64>,
}

const MAX_VIEW_MANIFESTS: usize = 8;
const MAX_VIEW_HOTSPOTS: usize = 12;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ExploreOutput {
    pub root: String,
    #[serde(default)]
    pub query: Option<String>,
    pub summary: String,
    pub files_scanned: usize,
    pub files_parsed: usize,
    pub total_bytes: u64,
    pub truncated: bool,
    #[serde(skip)]
    #[schemars(skip)]
    pub languages: Vec<ExploreLangCount>,
    #[serde(skip)]
    #[schemars(skip)]
    pub manifests: Vec<ExploreEntry>,
    #[serde(skip)]
    #[schemars(skip)]
    pub hotspots: Vec<ExploreEntry>,
    #[serde(skip)]
    #[schemars(skip)]
    pub deadline_hit: bool,
    #[serde(skip)]
    #[schemars(skip)]
    pub cancelled_hit: bool,
}

#[derive(Debug)]
struct ScannedFile {
    rel: String,
    abs: PathBuf,
    bytes: u64,
    lang: Option<Lang>,
    is_structured: bool,
}

#[derive(Debug)]
struct AnalyzedFile {
    rel: String,
    lines: usize,
    lang: Option<Lang>,
    symbols: Vec<String>,
    imports: Vec<String>,
    stems: Vec<String>,
    score: usize,
    in_degree: usize,
}

pub struct ExploreTool;

impl ExploreTool {
    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ExploreArgs,
    ) -> Result<ExploreOutput, ToolExecutionError> {
        let max_depth = args
            .max_depth
            .map(|d| d as usize)
            .unwrap_or(DEFAULT_MAX_DEPTH)
            .clamp(MIN_MAX_DEPTH, MAX_MAX_DEPTH);
        let query_terms: Vec<String> = args
            .query
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .filter(|term| !term.is_empty())
            .collect();

        let root_raw = resolve_root(ctx, args.path.as_deref());
        let strip_verbatim = qaqh_config_schema::platform::strip_verbatim;
        let root_canon = root_raw.canonicalize().map_err(|err| {
            explore_error(format!("explore: cannot access '{}': {err}", root_raw.display()))
        })?;
        let root_canon = strip_verbatim(&root_canon);
        if !root_canon.is_dir() {
            return Err(explore_error(format!(
                "explore: '{}' is not a directory",
                root_raw.display()
            )));
        }

        let limit = WalkLimit::from_ctx(ctx);
        let scan_hit_cap = Arc::new(AtomicBool::new(false));
        let deadline_hit = Arc::new(AtomicBool::new(false));
        let cancelled_hit = Arc::new(AtomicBool::new(false));
        let scanned_count = Arc::new(AtomicUsize::new(0));
        let files: Arc<Mutex<Vec<ScannedFile>>> = Arc::new(Mutex::new(Vec::new()));

        let walker = ignore::WalkBuilder::new(&root_canon)
            .standard_filters(true)
            .require_git(false)
            .follow_links(false)
            .max_depth(Some(max_depth))
            .build_parallel();

        walker.run(|| {
            let root = root_canon.clone();
            let limit = limit.clone();
            let scan_hit_cap = Arc::clone(&scan_hit_cap);
            let deadline_hit = Arc::clone(&deadline_hit);
            let cancelled_hit = Arc::clone(&cancelled_hit);
            let scanned_count = Arc::clone(&scanned_count);
            let files = Arc::clone(&files);
            Box::new(move |entry| {
                match limit.stopped() {
                    Some(WalkStop::Cancelled) => {
                        cancelled_hit.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    Some(WalkStop::Deadline) => {
                        deadline_hit.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    None => {}
                }
                let Ok(entry) = entry else {
                    return WalkState::Continue;
                };
                if entry.path_is_symlink() {
                    return WalkState::Continue;
                }
                let Some(ft) = entry.file_type() else {
                    return WalkState::Continue;
                };
                if !ft.is_file() {
                    return WalkState::Continue;
                }
                let abs = entry.path();
                let Ok(rel_path) = abs.strip_prefix(&root) else {
                    return WalkState::Continue;
                };
                let rel = rel_path.to_string_lossy().replace('\\', "/");
                if is_skipped_file(&rel) {
                    return WalkState::Continue;
                }
                let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let idx = scanned_count.fetch_add(1, Ordering::Relaxed);
                if idx >= MAX_SCAN_FILES {
                    scan_hit_cap.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                let lang = Lang::from_path(rel_path);
                let is_structured = is_structured_file(rel_path);
                let mut guard = files.lock().unwrap_or_else(|e| e.into_inner());
                guard.push(ScannedFile {
                    rel,
                    abs: abs.to_path_buf(),
                    bytes,
                    lang,
                    is_structured,
                });
                WalkState::Continue
            })
        });

        let mut scanned = files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect::<Vec<_>>();
        scanned.sort_by(|a, b| a.rel.cmp(&b.rel));

        let mut total_bytes = 0u64;
        let mut lang_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut candidates: Vec<&ScannedFile> = Vec::new();
        for file in &scanned {
            total_bytes = total_bytes.saturating_add(file.bytes);
            if let Some(lang) = file.lang {
                *lang_counts.entry(lang.label()).or_insert(0) += 1;
            }
            let dir_key = parent_dir_key(&file.rel);
            *dir_counts.entry(dir_key).or_insert(0) += 1;
            if (file.lang.is_some() || file.is_structured) && file.bytes <= MAX_FILE_BYTES {
                candidates.push(file);
            }
        }

        // Prioritize non-test / query-matching files before hitting MAX_PARSE_FILES.
        candidates.sort_by(|a, b| {
            let qa = path_query_hits(&a.rel, &query_terms);
            let qb = path_query_hits(&b.rel, &query_terms);
            let ta = usize::from(!is_test_path(&a.rel));
            let tb = usize::from(!is_test_path(&b.rel));
            let ma = usize::from(is_manifest_file(&a.rel));
            let mb = usize::from(is_manifest_file(&b.rel));
            (qb, mb, tb, a.bytes)
                .cmp(&(qa, ma, ta, b.bytes))
                .then_with(|| a.rel.cmp(&b.rel))
        });

        let mut manifests: Vec<(String, Vec<String>)> = Vec::new();
        let mut analyzed: Vec<AnalyzedFile> = Vec::new();
        let mut parsed_count = 0usize;
        let mut parse_hit_cap = false;

        for file in candidates {
            match limit.stopped() {
                Some(WalkStop::Cancelled) => {
                    cancelled_hit.store(true, Ordering::Relaxed);
                    break;
                }
                Some(WalkStop::Deadline) => {
                    deadline_hit.store(true, Ordering::Relaxed);
                    break;
                }
                None => {}
            }
            if parsed_count >= MAX_PARSE_FILES {
                parse_hit_cap = true;
                break;
            }
            let Some(content) = read_safe_utf8(&root_canon, &file.abs) else {
                continue;
            };
            parsed_count += 1;
            let lines = content.lines().count();

            if file.is_structured
                && let Some(items) = summarize_structured(&file.rel, &content)
                && !items.is_empty()
            {
                if is_manifest_file(&file.rel) {
                    manifests.push((file.rel.clone(), items));
                } else {
                    analyzed.push(AnalyzedFile {
                        rel: file.rel.clone(),
                        lines,
                        lang: None,
                        symbols: items,
                        imports: Vec::new(),
                        stems: Vec::new(),
                        score: 0,
                        in_degree: 0,
                    });
                }
                continue;
            }

            if let Some(lang) = file.lang {
                let extracted = extract_ast(lang, &content, &limit);
                if extracted.timed_out && limit.stopped().is_some() {
                    if matches!(limit.stopped(), Some(WalkStop::Cancelled)) {
                        cancelled_hit.store(true, Ordering::Relaxed);
                    } else {
                        deadline_hit.store(true, Ordering::Relaxed);
                    }
                    break;
                }
                let mut stems = Vec::new();
                for imp in &extracted.imports {
                    stems.extend(import_stems(imp));
                }
                analyzed.push(AnalyzedFile {
                    rel: file.rel.clone(),
                    lines,
                    lang: Some(lang),
                    symbols: extracted.symbols,
                    imports: extracted.imports,
                    stems,
                    score: 0,
                    in_degree: 0,
                });
            }
        }

        // RepoMap-lite: boost files whose module/file stem is imported frequently across the scan.
        let mut stem_in_degree: HashMap<String, usize> = HashMap::new();
        for item in &analyzed {
            let mut seen = std::collections::HashSet::new();
            for stem in &item.stems {
                if seen.insert(stem) {
                    *stem_in_degree.entry(stem.clone()).or_insert(0) += 1;
                }
            }
        }

        for item in &mut analyzed {
            let stem = Path::new(&item.rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let in_degree = stem_in_degree
                .get(&stem)
                .copied()
                .unwrap_or(0)
                .saturating_sub(usize::from(item.stems.contains(&stem)));
            let q_path = path_query_hits(&item.rel, &query_terms);
            let q_sym = item
                .symbols
                .iter()
                .map(|sym| path_query_hits(sym, &query_terms))
                .sum::<usize>();
            let src_bonus = usize::from(!is_test_path(&item.rel)) * 2;
            let ast_bonus = usize::from(item.lang.is_some()) * 2;
            let sym_bonus = item.symbols.len().min(6);
            item.in_degree = in_degree;
            item.score = in_degree * 3 + q_path * 8 + q_sym * 10 + src_bonus + ast_bonus + sym_bonus;
        }

        analyzed.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.rel.cmp(&b.rel))
        });

        let display_root = args
            .path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        let budget = FoldPolicy::DEFAULT_MODEL_CHARS;
        let deadline = deadline_hit.load(Ordering::Relaxed);
        let cancelled = cancelled_hit.load(Ordering::Relaxed);
        let truncated_scan = scan_hit_cap.load(Ordering::Relaxed) || parse_hit_cap;

        let (summary, truncated_out) = render_report(
            display_root,
            &query_terms,
            scanned.len(),
            parsed_count,
            total_bytes,
            &lang_counts,
            &dir_counts,
            &mut manifests,
            &analyzed,
            truncated_scan,
            deadline,
            cancelled,
            budget,
        );

        let languages: Vec<ExploreLangCount> = lang_counts
            .iter()
            .map(|(label, count)| ExploreLangCount {
                label: (*label).to_owned(),
                count: (*count).min(u32::MAX as usize) as u32,
            })
            .collect();
        let view_manifests: Vec<ExploreEntry> = manifests
            .iter()
            .take(MAX_VIEW_MANIFESTS)
            .map(|(path, items)| ExploreEntry {
                path: path.clone(),
                lines: 0,
                refs: 0,
                summary: truncate_chars(&items.join(" | "), 120),
            })
            .collect();
        let view_hotspots: Vec<ExploreEntry> = analyzed
            .iter()
            .filter(|item| item.lang.is_some() && !item.symbols.is_empty())
            .take(MAX_VIEW_HOTSPOTS)
            .map(|item| {
                let top_syms = item
                    .symbols
                    .iter()
                    .take(4)
                    .map(|s| s.trim())
                    .collect::<Vec<_>>()
                    .join(" · ");
                ExploreEntry {
                    path: item.rel.clone(),
                    lines: item.lines.min(u32::MAX as usize) as u32,
                    refs: item.in_degree.min(u32::MAX as usize) as u32,
                    summary: truncate_chars(&top_syms, 140),
                }
            })
            .collect();
        let query_clean = (!query_terms.is_empty()).then(|| query_terms.join(" "));

        Ok(ExploreOutput {
            root: display_root.to_owned(),
            query: query_clean,
            summary,
            files_scanned: scanned.len(),
            files_parsed: parsed_count,
            total_bytes,
            truncated: truncated_scan || truncated_out,
            languages,
            manifests: view_manifests,
            hotspots: view_hotspots,
            deadline_hit: deadline,
            cancelled_hit: cancelled,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn render_report(
    display_root: &str,
    query_terms: &[String],
    files_scanned: usize,
    files_parsed: usize,
    total_bytes: u64,
    lang_counts: &BTreeMap<&'static str, usize>,
    dir_counts: &BTreeMap<String, usize>,
    manifests: &mut [(String, Vec<String>)],
    analyzed: &[AnalyzedFile],
    truncated_scan: bool,
    deadline_hit: bool,
    cancelled_hit: bool,
    budget: usize,
) -> (String, bool) {
    let mut notes = Vec::new();
    if truncated_scan {
        notes.push("scan_capped");
    }
    if deadline_hit {
        notes.push("deadline_hit");
    }
    if cancelled_hit {
        notes.push("cancelled");
    }
    let note_str = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join(", "))
    };
    let langs = if lang_counts.is_empty() {
        String::from("none")
    } else {
        lang_counts
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut out = format!(
        "{display_root}: {files_scanned} files ({files_parsed} parsed, {}){note_str} | {langs}",
        format_bytes(total_bytes)
    );
    let mut truncated_out = false;

    manifests.sort_by(|a, b| {
        let qa = path_query_hits(&a.0, query_terms);
        let qb = path_query_hits(&b.0, query_terms);
        let da = a.0.matches('/').count();
        let db = b.0.matches('/').count();
        qb.cmp(&qa).then_with(|| da.cmp(&db)).then_with(|| a.0.cmp(&b.0))
    });
    let manifest_items: Vec<&(String, Vec<String>)> = if query_terms.is_empty() {
        manifests.iter().collect()
    } else {
        manifests
            .iter()
            .filter(|(rel, items)| {
                path_query_hits(rel, query_terms) > 0
                    || items.iter().any(|i| path_query_hits(i, query_terms) > 0)
            })
            .collect()
    };
    if !manifest_items.is_empty() {
        let manifest_limit = (budget * MANIFEST_BUDGET_RATIO_NUM / MANIFEST_BUDGET_RATIO_DEN)
            .max(out.chars().count() + 180);
        out.push_str("\n\nManifests:");
        let mut omitted_manifests = 0usize;
        for (rel, items) in manifest_items {
            let line = format!("\n- {rel}: {}", items.join(" | "));
            if out.chars().count() + line.chars().count() > manifest_limit {
                omitted_manifests += 1;
                truncated_out = true;
                continue;
            }
            out.push_str(&line);
        }
        if omitted_manifests > 0 {
            out.push_str(&format!("\n- ... (+{omitted_manifests} more manifests)"));
        }
    }

    let structure_limit = out.chars().count()
        + (budget * STRUCTURE_BUDGET_RATIO_NUM / STRUCTURE_BUDGET_RATIO_DEN);
    out.push_str("\n\nDirectories:");
    let mut omitted_dirs = 0usize;
    for (dir, count) in dir_counts {
        let line = format!("\n- {dir} ({count})");
        if out.chars().count() + line.chars().count() > structure_limit {
            omitted_dirs += 1;
            continue;
        }
        out.push_str(&line);
    }
    if omitted_dirs > 0 {
        out.push_str(&format!("\n- ... (+{omitted_dirs} more dirs)"));
    }

    let mut omitted_files = 0usize;
    let footer_reserve = 80usize;
    out.push_str("\n\nKey symbols:");
    for item in analyzed {
        if item.symbols.is_empty() && item.imports.is_empty() {
            continue;
        }
        let mut block = if item.in_degree > 0 {
            format!("\n- {} ({}L, refs={})", item.rel, item.lines, item.in_degree)
        } else {
            format!("\n- {} ({}L)", item.rel, item.lines)
        };
        if !item.imports.is_empty() {
            let shown_imps: Vec<&str> = item.imports.iter().take(5).map(String::as_str).collect();
            let more = item.imports.len().saturating_sub(shown_imps.len());
            if more > 0 {
                block.push_str(&format!("\n  imports: {} (+{more})", shown_imps.join(" | ")));
            } else {
                block.push_str(&format!("\n  imports: {}", shown_imps.join(" | ")));
            }
        }
        let max_syms = if item.score >= 10 { 12 } else { 6 };
        for sym in item.symbols.iter().take(max_syms) {
            block.push_str(&format!("\n  {sym}"));
        }
        if item.symbols.len() > max_syms {
            block.push_str(&format!(
                "\n  ... (+{} more)",
                item.symbols.len() - max_syms
            ));
        }

        if out.chars().count() + block.chars().count() + footer_reserve > budget {
            omitted_files += 1;
            truncated_out = true;
            continue;
        }
        out.push_str(&block);
    }
    if omitted_files > 0 {
        out.push_str(&format!(
            "\n\n[truncated: {omitted_files} lower-ranked files omitted; pass query or narrower path]"
        ));
    }

    (truncate_chars(&out, budget), truncated_out)
}

fn read_safe_utf8(root_canon: &Path, path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let canon = path.canonicalize().ok()?;
    let canon = qaqh_config_schema::platform::strip_verbatim(&canon);
    if !canon.starts_with(root_canon) {
        return None;
    }
    let mut file = File::open(&canon).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_FILE_BYTES) as usize);
    file.by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return None;
    }
    let probe_end = buf.len().min(BINARY_PROBE_BYTES);
    if buf.get(..probe_end).is_some_and(|head| head.contains(&0)) {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn resolve_root(ctx: &ToolCallContext, raw_path: Option<&str>) -> PathBuf {
    let raw = raw_path.map(str::trim).unwrap_or_default();
    let root = if raw.is_empty() {
        if ctx.workspace_root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            ctx.workspace_root.clone()
        }
    } else {
        let candidate = Path::new(raw);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            ctx.workspace_root.join(candidate)
        }
    };
    qaqh_tool_core::path_util::normalize_lexically(&root)
}

fn is_skipped_file(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if file_name.starts_with('.') {
        return true;
    }
    matches!(
        file_name,
        "cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "uv.lock"
    ) || [
        ".pem",
        ".key",
        ".pfx",
        ".p12",
        ".p8",
        ".keystore",
        ".jks",
        ".lock",
        ".png",
        ".jpg",
        ".jpeg",
        ".gif",
        ".webp",
        ".svg",
        ".ico",
        ".pdf",
        ".zip",
        ".gz",
        ".tar",
        ".so",
        ".dll",
        ".dylib",
        ".exe",
        ".o",
        ".a",
        ".class",
        ".jar",
    ]
    .iter()
    .any(|ext| file_name.ends_with(ext))
}

fn is_manifest_file(rel: &str) -> bool {
    let name = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "cargo.toml"
            | "package.json"
            | "cmakelists.txt"
            | "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
    )
}

fn is_structured_file(rel: &Path) -> bool {
    let name = rel
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    is_manifest_file(&name) || name.ends_with(".md") || name.ends_with(".json")
}

fn is_test_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.contains("/tests/")
        || lower.starts_with("tests/")
        || lower.contains("/test/")
        || lower.contains("__tests__")
        || lower.ends_with("_test.rs")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".spec.ts")
        || lower.ends_with("test.kt")
        || lower.ends_with("test.java")
}

fn parent_dir_key(rel: &str) -> String {
    match rel.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => "./".to_owned(),
    }
}

fn path_query_hits(text: &str, query_terms: &[String]) -> usize {
    if query_terms.is_empty() {
        return 0;
    }
    let lower = text.to_ascii_lowercase();
    query_terms
        .iter()
        .filter(|term| lower.contains(term.as_str()))
        .count()
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn explore_error(message: impl Into<String>) -> ToolExecutionError {
    ToolExecutionError::Recoverable(ToolError::new(ToolErrorKind::Execution, message))
}

#[cfg(test)]
mod tests;


impl qaqh_tool_core::v2::AsyncTool for ExploreTool {
    type Args = ExploreArgs;

    fn spec(&self) -> qaqh_tool_core::v2::ToolSpec {
        qaqh_tool_core::v2::ToolSpec {
            name: qaqh_tool_core::tool_api::ToolName::new("explore")
                .expect("static tool name must be valid"),
            domain: qaqh_tool_core::v2::ToolDomain::Search,
            description: "Map a directory with AST symbols, imports, and hotspot files (Rust, C/C++, TS/JS, Kotlin/Java, manifests, Markdown).".to_owned(),
            category: qaqh_config_schema::policy::ToolCategory::Read,
            risk: qaqh_tool_core::ToolRisk::ReadOnly,
            capabilities: qaqh_tool_core::tool_api::ToolCapabilities {
                concurrency: qaqh_tool_core::tool_api::Concurrency::Parallel,
                streaming: false,
                cancel_grace: std::time::Duration::from_secs(1),
                idempotent: true,
                workspace_bound: true,
                interactive: false,
                image_output: false,
            },
            output_budget: qaqh_tool_core::tool_api::OutputBudget::default(),
            default_timeout: std::time::Duration::from_secs(30),
        }
    }

    fn resources(&self, args: &Self::Args) -> qaqh_tool_core::v2::ResourceScope {
        match args.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => qaqh_tool_core::v2::ResourceScope::Declared(vec![
                qaqh_tool_core::v2::ResourceAccess::ReadPath {
                    path: path.to_owned(),
                },
            ]),
            None => qaqh_tool_core::v2::ResourceScope::None,
        }
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            ptc_wrapped: true,
            standard_direct: true,
            minimal: true,
            minimal_b: true,
            minimal_c: false,
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Search,
            "探索项目",
            "已探索项目",
        )
    }

    fn run(
        &self,
        ctx: std::sync::Arc<ToolCallContext>,
        args: Self::Args,
    ) -> qaqh_tool_core::v2::BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            ExploreTool
                .execute(&ctx, args)
                .map_err(|e| e.to_v2_failure())
                .map(|output| qaqh_tool_core::v2::ToolArtifact::ExploreMap {
                    root: output.root,
                    query: output.query,
                    files_scanned: output.files_scanned.min(u32::MAX as usize) as u32,
                    files_parsed: output.files_parsed.min(u32::MAX as usize) as u32,
                    total_bytes: output.total_bytes,
                    truncated: output.truncated,
                    languages: output.languages,
                    manifests: output.manifests,
                    hotspots: output.hotspots,
                    model_summary: output.summary,
                })
        })
    }
}
