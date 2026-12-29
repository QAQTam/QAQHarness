
use serde::{Deserialize, Serialize};

use qaqh_protocol::ContentHash;

use crate::tool_api::OutputBudget;
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use super::fold::{fold_exec_output, fold_file_read, fold_text, project_mutation_diff};

pub const DEFAULT_INLINE_TEXT_LIMIT: usize = 16 * 1024;

pub trait ArtifactBlobStore: Send + Sync {

    fn put(&self, bytes: &[u8], media_type: &str) -> Result<ContentRef2, ToolFailure>;

    fn get(&self, hash: &ContentHash) -> Result<Vec<u8>, ToolFailure>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentRef2 {

    Inline { text: String },

    Blob { hash: ContentHash, len: u64 },
}

impl ContentRef2 {

    pub fn len(&self) -> u64 {
        match self {
            Self::Inline { text } => text.len() as u64,
            Self::Blob { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Default)]
pub struct InMemoryBlobStore {
    blobs: std::sync::Mutex<std::collections::HashMap<ContentHash, (Vec<u8>, String)>>,
}

impl ArtifactBlobStore for InMemoryBlobStore {
    fn put(&self, bytes: &[u8], media_type: &str) -> Result<ContentRef2, ToolFailure> {
        let hash = ContentHash::from_bytes(qaqh_config_schema::sha256_bytes(bytes));
        let len = bytes.len() as u64;
        self.blobs
            .lock()
            .map_err(|_| blob_fault("blob store mutex poisoned"))?
            .insert(hash, (bytes.to_vec(), media_type.to_owned()));
        Ok(ContentRef2::Blob { hash, len })
    }

    fn get(&self, hash: &ContentHash) -> Result<Vec<u8>, ToolFailure> {
        self.blobs
            .lock()
            .map_err(|_| blob_fault("blob store mutex poisoned"))?
            .get(hash)
            .cloned()
            .map(|(bytes, _)| bytes)
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorStage::Execution,
                    ToolErrorCode::resource_missing(),
                    ErrorDetail::ResourceMissing {
                        path: format!("blob:{}", hex::encode(hash.as_bytes())),
                    },
                )
            })
    }
}

fn blob_fault(reason: &str) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::blob_store_fault(),
        ErrorDetail::BlobStoreFault {
            reason: reason.to_owned(),
        },
    )
}

pub fn extern_text_if_large(
    text: String,
    store: &dyn ArtifactBlobStore,
) -> Result<ContentRef2, ToolFailure> {
    if text.len() > DEFAULT_INLINE_TEXT_LIMIT {
        store.put(text.as_bytes(), "text/plain; charset=utf-8")
    } else {
        Ok(ContentRef2::Inline { text })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileOp {

    Created,

    Updated,

    Patched,

    Deleted,

    RangeCopy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchOutcomeMeta {
    pub truncated: bool,
    pub deadline_hit: bool,
    pub cancelled_hit: bool,
    pub files_scanned: Option<u64>,
    pub files_searched: Option<u64>,
    #[serde(default)]
    pub scope_path: Option<String>,
    #[serde(default)]
    pub glob: Option<String>,
    #[serde(default)]
    pub context_lines: Option<u32>,
    #[serde(default)]
    pub files_only: bool,
    #[serde(default)]
    pub file_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub line: Option<u64>,
    pub excerpt: String,
    #[serde(default)]
    pub is_context: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubagentOpKind {
    Spawned,
    Messaged,
    Waited,
    Listed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskBoardOpKind {
    Created,
    Claimed,
    Updated,
    Closed,
    Listed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeOpKind {
    Listed,
    Created,
    Bound,
    Unbound,
    Removed,
}

pub use qaqh_protocol::{TodoItemView, TodoStatus};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerCatalog {
    pub server: String,
    pub tools: Vec<McpToolInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,

    #[serde(default)]
    pub params: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreLangCount {
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreEntry {
    pub path: String,
    pub lines: u32,
    pub refs: u32,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolArtifact {

    FileRead {
        path: String,
        content: ContentRef2,
        line_count: Option<u64>,
    },

    FileMutation {
        path: String,
        op: FileOp,
        lines_added: u64,
        lines_removed: u64,
        diff: ContentRef2,
    },

    ImageArtifact {
        source: String,

        mime: String,
        image: ContentRef2,
    },

    SearchHits {
        query: String,
        hits: Vec<SearchHit>,
        total_matches: Option<u64>,
        #[serde(default)]
        meta: SearchOutcomeMeta,
    },

    ExecOutput {
        exit_code: Option<i32>,
        output: ContentRef2,
        exec_session_id: Option<String>,

        #[serde(default)]
        yielded: bool,

        #[serde(default)]
        log_path: Option<String>,

        #[serde(default)]
        line_count: Option<u64>,

        #[serde(default)]
        output_bytes: Option<u64>,
    },

    SubagentOp {
        op: SubagentOpKind,
        session_id: String,
        name: Option<String>,
        summary: String,

        #[serde(default)]
        task_text: Option<String>,
    },

    TaskBoardOp {
        op: TaskBoardOpKind,
        task_id: String,
        summary: String,
    },

    WorktreeOp {
        op: WorktreeOpKind,
        worktree_id: Option<String>,
        branch: Option<String>,
        summary: String,
    },

    GoalState { status: String, summary: String },

    TodoSnapshot { items: Vec<TodoItemView> },

    AskCard {
        question_count: u32,
        document_preview: String,
    },

    WebDocument { url: String, content: ContentRef2 },

    SkillListing {
        names: Vec<String>,
        resources: Vec<String>,

        #[serde(default)]
        entries: Vec<String>,
    },

    SurfaceAck { surface_id: String, revision: u64 },

    McpCatalog { servers: Vec<McpServerCatalog> },

    ControlAck { tool: String, message: String },

    ExploreMap {
        root: String,
        query: Option<String>,
        files_scanned: u32,
        files_parsed: u32,
        total_bytes: u64,
        truncated: bool,
        languages: Vec<ExploreLangCount>,
        manifests: Vec<ExploreEntry>,
        hotspots: Vec<ExploreEntry>,
        model_summary: String,
    },

    External {
        server: String,
        tool: String,
        payload: ContentRef2,
        preview: String,
    },
}

impl ToolArtifact {

    pub fn kind(&self) -> &'static str {
        match self {
            Self::FileRead { .. } => "file_read",
            Self::FileMutation { .. } => "file_mutation",
            Self::ImageArtifact { .. } => "image_artifact",
            Self::SearchHits { .. } => "search_hits",
            Self::ExecOutput { .. } => "exec_output",
            Self::SubagentOp { .. } => "subagent_op",
            Self::TaskBoardOp { .. } => "task_board_op",
            Self::WorktreeOp { .. } => "worktree_op",
            Self::GoalState { .. } => "goal_state",
            Self::TodoSnapshot { .. } => "todo_snapshot",
            Self::AskCard { .. } => "ask_card",
            Self::WebDocument { .. } => "web_document",
            Self::SkillListing { .. } => "skill_listing",
            Self::SurfaceAck { .. } => "surface_ack",
            Self::McpCatalog { .. } => "mcp_catalog",
            Self::ControlAck { .. } => "control_ack",
            Self::ExploreMap { .. } => "explore_map",
            Self::External { .. } => "external",
        }
    }

    pub fn blob_refs(&self) -> Vec<(ContentHash, u64)> {
        let mut refs = Vec::new();
        let collect = |r: &ContentRef2, refs: &mut Vec<(ContentHash, u64)>| {
            if let ContentRef2::Blob { hash, len } = r {
                refs.push((*hash, *len));
            }
        };
        match self {
            Self::FileRead { content, .. } => collect(content, &mut refs),
            Self::FileMutation { diff, .. } => collect(diff, &mut refs),
            Self::ImageArtifact { image, .. } => collect(image, &mut refs),
            Self::ExecOutput { output, .. } => collect(output, &mut refs),
            Self::WebDocument { content, .. } => collect(content, &mut refs),
            Self::External { payload, .. } => collect(payload, &mut refs),
            _ => {}
        }
        refs
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldPolicy {

    pub model_chars: usize,
}

impl FoldPolicy {
    pub const DEFAULT_MODEL_CHARS: usize = 24_000;
}

impl Default for FoldPolicy {
    fn default() -> Self {
        Self {
            model_chars: Self::DEFAULT_MODEL_CHARS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuation {

    ReadPath { path: String, offset_line: u64 },

    FetchBlob { hash: ContentHash },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelToolOutput {

    pub text: String,

    pub external: Option<ContentRef2>,

    pub continuation: Option<Continuation>,
}

pub fn project_model(
    artifact: &ToolArtifact,
    budget: &OutputBudget,
    fold: &FoldPolicy,
) -> ModelToolOutput {
    project_model_for_tool("read", artifact, budget, fold)
}

pub fn project_model_for_tool(
    tool_name: &str,
    artifact: &ToolArtifact,
    budget: &OutputBudget,
    fold: &FoldPolicy,
) -> ModelToolOutput {
    let budget_chars = budget.model_chars.unwrap_or(fold.model_chars);
    let policy = FoldPolicy {
        model_chars: budget_chars,
    };
    match artifact {
        ToolArtifact::FileRead {
            path,
            content,
            line_count,
        } => match content {
            ContentRef2::Inline { text } => {
                let (text, continuation) =
                    fold_file_read(tool_name, path, text, policy.model_chars, *line_count);
                ModelToolOutput {
                    text,
                    external: None,
                    continuation,
                }
            }
            ContentRef2::Blob { hash, len } => ModelToolOutput {
                text: format!(
                    "[file {path}] full text externalized ({len} bytes); fetch by hash to read."
                ),
                external: Some(content.clone()),
                continuation: Some(Continuation::FetchBlob { hash: *hash }),
            },
        },
        ToolArtifact::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
        } => {
            let header = format!("[{path}] {:?} +{lines_added}/-{lines_removed}", op);
            let (body, continuation) = match diff {
                ContentRef2::Inline { text } => {
                    project_mutation_diff(path, text, policy.model_chars)
                }
                ContentRef2::Blob { hash, len } => (
                    format!("[diff externalized: {len} bytes]"),
                    Some(Continuation::FetchBlob { hash: *hash }),
                ),
            };
            let text = if body.is_empty() {
                header
            } else {
                format!("{header}\n{body}")
            };
            ModelToolOutput {
                text,
                external: None,
                continuation,
            }
        }
        ToolArtifact::ImageArtifact { source, image, .. } => ModelToolOutput {
            text: format!("[image {source} loaded into visual context]"),
            external: Some(image.clone()),
            continuation: None,
        },
        ToolArtifact::SearchHits {
            query,
            hits,
            total_matches,
            meta,
        } => {
            let mut notes: Vec<String> = Vec::new();
            if meta.truncated {
                notes.push("truncated".to_owned());
            }
            if meta.deadline_hit {
                notes.push("deadline_hit".to_owned());
            }
            if meta.cancelled_hit {
                notes.push("cancelled".to_owned());
            }
            let no_matches = *total_matches == Some(0) || hits.iter().all(|h| h.is_context);
            if no_matches {
                if let (Some(scanned), Some(searched)) = (meta.files_scanned, meta.files_searched) {
                    if searched == 0 && scanned > 0 {
                        notes.push(format!("0/{scanned} files matched filter"));
                    } else if scanned == 0 {
                        notes.push("0 files scanned".to_owned());
                    }
                }
            }
            let meta_suffix = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            let header = format!(
                "[search {query}] {} hits{}{meta_suffix}",
                hits.len(),
                total_matches
                    .map(|t| format!(" / {t} total"))
                    .unwrap_or_default()
            );
            let mut full = header;
            for hit in hits {
                full.push('\n');
                match (hit.line, hit.excerpt.is_empty(), hit.is_context) {
                    (Some(line), false, true) => {
                        full.push_str(&format!("{}-{line}- {}", hit.path, hit.excerpt));
                    }
                    (Some(line), true, true) => {
                        full.push_str(&format!("{}-{line}-", hit.path));
                    }
                    (Some(line), false, false) => {
                        full.push_str(&format!("{}:{line}: {}", hit.path, hit.excerpt));
                    }
                    (Some(line), true, false) => {
                        full.push_str(&format!("{}:{line}", hit.path));
                    }
                    (None, false, _) => {
                        full.push_str(&format!("{}: {}", hit.path, hit.excerpt));
                    }
                    (None, true, _) => {
                        full.push_str(&hit.path);
                    }
                }
            }
            let (text, continuation) =
                fold_text(&full, policy.model_chars, |offset_line| Continuation::ReadPath {
                    path: "<search-hits>".to_string(),
                    offset_line,
                });
            ModelToolOutput {
                text,
                external: None,
                continuation,
            }
        }
        ToolArtifact::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            log_path,
            ..
        } => {
            let header = if *yielded {
                let session_part = exec_session_id
                    .as_ref()
                    .map(|id| format!(" session={id}"))
                    .unwrap_or_default();
                format!("[exec] running{session_part}")
            } else {
                format!(
                    "[exec] exit={}",
                    exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".to_string()),
                )
            };
            let (body, continuation) = match output {
                ContentRef2::Inline { text } if text.is_empty() => (
                    if *yielded {
                        "(no new output)".to_string()
                    } else {
                        "(no output)".to_string()
                    },
                    None,
                ),
                ContentRef2::Inline { text } => fold_exec_output(
                    text,
                    *exit_code,
                    *yielded,
                    policy.model_chars,
                    log_path.as_deref(),
                ),
                ContentRef2::Blob { hash, len } => (
                    format!("[output externalized: {len} bytes]"),
                    Some(Continuation::FetchBlob { hash: *hash }),
                ),
            };
            ModelToolOutput {
                text: format!("{header}\n{body}"),
                external: None,
                continuation,
            }
        }
        ToolArtifact::WebDocument { url, content } => match content {
            ContentRef2::Inline { text } => {
                let full = if text.is_empty() {
                    format!("[web] {url}")
                } else {
                    format!("[web] {url}\n{text}")
                };
                let (text, continuation) =
                    fold_text(&full, policy.model_chars, |offset_line| Continuation::ReadPath {
                        path: url.clone(),
                        offset_line,
                    });
                ModelToolOutput {
                    text,
                    external: None,
                    continuation,
                }
            }
            ContentRef2::Blob { hash, len } => ModelToolOutput {
                text: format!("[web] {url} externalized ({len} bytes); fetch by hash to read."),
                external: Some(content.clone()),
                continuation: Some(Continuation::FetchBlob { hash: *hash }),
            },
        },
        ToolArtifact::External {
            server,
            tool,
            payload,
            preview,
        } => ModelToolOutput {
            text: format!("[mcp {server}/{tool}] {preview}"),
            external: Some(payload.clone()),
            continuation: None,
        },
        other => {
            let full = summary_line(other);
            let (text, continuation) =
                fold_text(&full, policy.model_chars, |offset_line| Continuation::ReadPath {
                    path: format!("<{}>", other.kind()),
                    offset_line,
                });
            ModelToolOutput {
                text,
                external: None,
                continuation,
            }
        }
    }
}

fn summary_line(artifact: &ToolArtifact) -> String {
    match artifact {
        ToolArtifact::SubagentOp {
            op,
            session_id,
            name,
            summary,
            ..
        } => format!(
            "[subagent {:?}] {}{}: {summary}",
            op,
            session_id,
            name.as_ref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default()
        ),
        ToolArtifact::TaskBoardOp { op, task_id, summary } => {
            format!("[task {:?}] {task_id}: {summary}", op)
        }
        ToolArtifact::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        } => format!(
            "[worktree {:?}] {}{}: {summary}",
            op,
            worktree_id.as_deref().unwrap_or("-"),
            branch
                .as_ref()
                .map(|b| format!(" @{b}"))
                .unwrap_or_default()
        ),
        ToolArtifact::GoalState { status, summary } => format!("[goal {status}] {summary}"),
        ToolArtifact::TodoSnapshot { items } => {
            let mut out = format!("[todos] {} items", items.len());
            for item in items {
                let marker = match item.status {
                    TodoStatus::Pending => "[ ]",
                    TodoStatus::InProgress => "[~]",
                    TodoStatus::Completed => "[x]",
                    TodoStatus::Cancelled => "[-]",
                };
                out.push_str(&format!("\n- {} {marker} {}", item.id, item.title));
                if !item.description.is_empty() {
                    out.push_str(&format!(" | {}", item.description));
                }
            }
            out
        }
        ToolArtifact::AskCard {
            question_count,
            document_preview,
        } => format!("[ask {question_count}q] {document_preview}"),
        ToolArtifact::SkillListing {
            names,
            resources,
            entries,
        } => {
            if !entries.is_empty() {
                entries.join("\n")
            } else {
                let mut out = format!(
                    "[skills] {} skills / {} resources",
                    names.len(),
                    resources.len()
                );
                if !names.is_empty() {
                    out.push_str(&format!("\nskills: {}", names.join(", ")));
                }
                if !resources.is_empty() {
                    out.push_str(&format!("\nresources:\n{}", resources.join("\n")));
                }
                out
            }
        }
        ToolArtifact::SurfaceAck { surface_id, revision } => {
            if *revision > 0 {
                format!("[a2ui {surface_id}] rev={revision}")
            } else {
                format!("[a2ui {surface_id}] ok")
            }
        }
        ToolArtifact::McpCatalog { servers } => {
            let mut out = format!("[mcp] {} servers", servers.len());
            for server in servers {
                out.push_str(&format!(
                    "\n## {} ({} tools)",
                    server.server,
                    server.tools.len()
                ));
                for tool in &server.tools {
                    let params = tool
                        .params
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .map(|p| format!(" {p}"))
                        .unwrap_or_default();
                    if tool.description.is_empty() {
                        out.push_str(&format!("\n- {}/{}{}", server.server, tool.name, params));
                    } else {
                        out.push_str(&format!(
                            "\n- {}/{}{}: {}",
                            server.server, tool.name, params, tool.description
                        ));
                    }
                }
            }
            out
        }
        ToolArtifact::ControlAck { tool, message } => format!("[{tool}] {message}"),
        ToolArtifact::ExploreMap { model_summary, .. } => model_summary.clone(),
        _ => artifact.kind().to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditResource {
    pub op: AuditResourceOp,
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditResourceOp {
    Read,
    Write,
    Delete,
    Network,
    OpaqueExec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditArtifactFacts {
    pub artifact_kind: &'static str,
    pub resources: Vec<AuditResource>,

    pub blobs: Vec<(ContentHash, u64)>,
    pub preview: String,
    pub total_bytes: u64,
}

pub fn project_audit(artifact: &ToolArtifact) -> AuditArtifactFacts {
    let mut resources = Vec::new();
    let mut preview = String::new();
    match artifact {
        ToolArtifact::FileRead { path, content, .. } => {
            resources.push(AuditResource {
                op: AuditResourceOp::Read,
                key: path.clone(),
            });
            preview = short_preview_of(content);
        }
        ToolArtifact::FileMutation { path, op, .. } => {
            let op = match op {
                FileOp::Deleted => AuditResourceOp::Delete,
                _ => AuditResourceOp::Write,
            };
            resources.push(AuditResource {
                op,
                key: path.clone(),
            });
        }
        ToolArtifact::ImageArtifact { source, .. } => {
            resources.push(AuditResource {
                op: AuditResourceOp::Read,
                key: source.clone(),
            });
        }
        ToolArtifact::WebDocument { url, .. } => {
            resources.push(AuditResource {
                op: AuditResourceOp::Network,
                key: url.clone(),
            });
        }
        ToolArtifact::External { server, tool, .. } => {
            resources.push(AuditResource {
                op: AuditResourceOp::Network,
                key: format!("{server}/{tool}"),
            });
        }
        _ => {}
    }
    let blobs = artifact.blob_refs();
    let total_bytes = blobs.iter().map(|(_, len)| *len).sum();
    AuditArtifactFacts {
        artifact_kind: artifact.kind(),
        resources,
        blobs,
        preview,
        total_bytes,
    }
}

fn short_preview_of(content: &ContentRef2) -> String {
    match content {
        ContentRef2::Inline { text } => text.chars().take(200).collect(),
        ContentRef2::Blob { len, .. } => format!("<blob {len} bytes>"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum V3ToolView {
    FileRead {
        path: String,
        content: ContentRef2,
        line_count: Option<u64>,
    },
    FileMutation {
        path: String,
        op: FileOp,
        lines_added: u64,
        lines_removed: u64,
        diff: ContentRef2,
    },
    ImageArtifact {
        source: String,
        mime: String,
        image: ContentRef2,
    },
    SearchHits {
        query: String,
        #[serde(default)]
        scope_path: Option<String>,
        #[serde(default)]
        glob: Option<String>,
        #[serde(default)]
        context_lines: Option<u32>,
        #[serde(default)]
        files_only: bool,
        hits: Vec<SearchHit>,
        total_matches: Option<u64>,
        #[serde(default)]
        file_count: Option<u64>,
        #[serde(default)]
        files_scanned: Option<u64>,
        #[serde(default)]
        files_searched: Option<u64>,
        #[serde(default)]
        truncated: bool,
    },
    ExecOutput {
        exit_code: Option<i32>,
        output: ContentRef2,
        exec_session_id: Option<String>,
        #[serde(default)]
        yielded: bool,
        #[serde(default)]
        line_count: Option<u64>,
        #[serde(default)]
        output_bytes: Option<u64>,
    },
    SubagentOp {
        op: SubagentOpKind,
        session_id: String,
        name: Option<String>,
        summary: String,
        #[serde(default)]
        task_text: Option<String>,
    },
    TaskBoardOp {
        op: TaskBoardOpKind,
        task_id: String,
        summary: String,
    },
    WorktreeOp {
        op: WorktreeOpKind,
        worktree_id: Option<String>,
        branch: Option<String>,
        summary: String,
    },
    GoalState {
        status: String,
        summary: String,
    },
    TodoSnapshot {
        items: Vec<TodoItemView>,
    },
    AskCard {
        question_count: u32,
        document_preview: String,
    },
    WebDocument {
        url: String,
        content: ContentRef2,
    },
    SkillListing {
        names: Vec<String>,
        resources: Vec<String>,
        #[serde(default)]
        entries: Vec<String>,
    },
    SurfaceAck {
        surface_id: String,
        revision: u64,
    },
    McpCatalog {
        servers: Vec<McpServerCatalog>,
    },
    ControlAck {
        tool: String,
        message: String,
    },
    ExploreMap {
        root: String,
        query: Option<String>,
        files_scanned: u32,
        files_parsed: u32,
        total_bytes: u64,
        truncated: bool,
        languages: Vec<ExploreLangCount>,
        manifests: Vec<ExploreEntry>,
        hotspots: Vec<ExploreEntry>,
    },
    External {
        server: String,
        tool: String,
        payload: ContentRef2,
        preview: String,
    },
}

pub fn project_v3_view(artifact: &ToolArtifact) -> V3ToolView {
    match artifact.clone() {
        ToolArtifact::FileRead {
            path,
            content,
            line_count,
        } => V3ToolView::FileRead {
            path,
            content,
            line_count,
        },
        ToolArtifact::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
        } => V3ToolView::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
        },
        ToolArtifact::ImageArtifact {
            source,
            mime,
            image,
        } => V3ToolView::ImageArtifact {
            source,
            mime,
            image,
        },
        ToolArtifact::SearchHits {
            query,
            hits,
            total_matches,
            meta,
        } => V3ToolView::SearchHits {
            query,
            scope_path: meta.scope_path,
            glob: meta.glob,
            context_lines: meta.context_lines,
            files_only: meta.files_only,
            hits,
            total_matches,
            file_count: meta.file_count,
            files_scanned: meta.files_scanned,
            files_searched: meta.files_searched,
            truncated: meta.truncated,
        },
        ToolArtifact::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            line_count,
            output_bytes,
            ..
        } => V3ToolView::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            line_count,
            output_bytes,
        },
        ToolArtifact::SubagentOp {
            op,
            session_id,
            name,
            summary,
            task_text,
        } => V3ToolView::SubagentOp {
            op,
            session_id,
            name,
            summary,
            task_text,
        },
        ToolArtifact::TaskBoardOp {
            op,
            task_id,
            summary,
        } => V3ToolView::TaskBoardOp { op, task_id, summary },
        ToolArtifact::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        } => V3ToolView::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        },
        ToolArtifact::GoalState { status, summary } => V3ToolView::GoalState { status, summary },
        ToolArtifact::TodoSnapshot { items } => V3ToolView::TodoSnapshot { items },
        ToolArtifact::AskCard {
            question_count,
            document_preview,
        } => V3ToolView::AskCard {
            question_count,
            document_preview,
        },
        ToolArtifact::WebDocument { url, content } => V3ToolView::WebDocument { url, content },
        ToolArtifact::SkillListing {
            names,
            resources,
            entries,
        } => V3ToolView::SkillListing {
            names,
            resources,
            entries,
        },
        ToolArtifact::SurfaceAck { surface_id, revision } => {
            V3ToolView::SurfaceAck { surface_id, revision }
        }
        ToolArtifact::McpCatalog { servers } => V3ToolView::McpCatalog { servers },
        ToolArtifact::ControlAck { tool, message } => V3ToolView::ControlAck { tool, message },
        ToolArtifact::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            manifests,
            hotspots,
            model_summary: _,
        } => V3ToolView::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            manifests,
            hotspots,
        },
        ToolArtifact::External {
            server,
            tool,
            payload,
            preview,
        } => V3ToolView::External {
            server,
            tool,
            payload,
            preview,
        },
    }
}
