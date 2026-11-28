//! 封闭强类型事实枚举 [`ToolArtifact`] —— 工具产出的唯一事实源
//! （ADR-0049 §决策一），外加 Blob 外置边界与三端纯投影。
//!
//! - 全部内置工具域一变体一事实；动态外部结果统一
//!   [`ToolArtifact::External`]；全链路禁 `serde_json::Value` 穿投影边界；
//! - 大载荷（默认 > [`DEFAULT_INLINE_TEXT_LIMIT`] 的文本/diff 与全部图片
//!   原始字节）在产出阶段外置内容寻址 Blob，artifact 只持
//!   `ContentRef`（`qaqh-core-vocab` 单源，与 V3 同型）+ 轻量预览；
//! - 三端投影 = 3 个无副作用纯函数：[`project_model`] / [`project_v3_view`]
//!   / [`project_audit`]。

use serde::{Deserialize, Serialize};
use sha2::Digest;

use qaqh_core_vocab::ContentHash;

use crate::tool_api::OutputBudget;
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

/// 文本/diff 内联阈值：超过即外置 Blob（ADR-0049 §决策一·3）。
pub const DEFAULT_INLINE_TEXT_LIMIT: usize = 16 * 1024;

// ── Blob 外置边界 ────────────────────────────────────────────────────────

/// 内容寻址 Blob 存储抽象（生产实现由宿主注入；`v4.9` 内核只定契约）。
pub trait ArtifactBlobStore: Send + Sync {
    /// 写入原始字节，返回内容寻址引用（sha256）。
    fn put(&self, bytes: &[u8], media_type: &str) -> Result<ContentRef2, ToolFailure>;
    /// 按哈希取回原文。
    fn get(&self, hash: &ContentHash) -> Result<Vec<u8>, ToolFailure>;
}

/// Blob 通道引用（内联/外置二态；`Inline` 承载小全文，`Blob` 只持哈希与长度）。
///
/// 命名 `ContentRef2` 以避免与 `qaqh_core_vocab::ContentRef`（V3 线缆三态：
/// Inline/Windowed/Blob）混淆；投影到 V3 时经 [`project_v3_view`] 映射。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentRef2 {
    /// 小内容内联全文。
    Inline { text: String },
    /// 内容寻址外置（前端/审计按哈希取全文；`len` 用于预算与进度）。
    Blob { hash: ContentHash, len: u64 },
}

impl ContentRef2 {
    /// 字节长度（内联按 UTF-8 字节数，外置按登记长度）。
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

/// 内存 Blob 实现（P4-1 内存自闭环；生产接宿主 V3 BlobTransfer 通道）。
#[derive(Default)]
pub struct InMemoryBlobStore {
    blobs: std::sync::Mutex<std::collections::HashMap<ContentHash, (Vec<u8>, String)>>,
}

impl ArtifactBlobStore for InMemoryBlobStore {
    fn put(&self, bytes: &[u8], media_type: &str) -> Result<ContentRef2, ToolFailure> {
        let hash = ContentHash::from_bytes(sha2::Sha256::digest(bytes).into());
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

/// 文本外置判定：超阈值转 Blob（含轻量预览由调用方拼装），否则内联。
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

// ── 工具域载荷 ───────────────────────────────────────────────────────────

/// 文件变更类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileOp {
    /// 新建。
    Created,
    /// 原位更新。
    Updated,
    /// 结构化补丁合入。
    Patched,
    /// 删除（回收站）。
    Deleted,
    /// 行区间拷贝。
    RangeCopy,
    /// dry_run 预览（未落盘）。
    Preview,
}

/// 单条检索命中。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub line: Option<u64>,
    pub excerpt: String,
}

/// 子代理操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubagentOpKind {
    Spawned,
    Messaged,
    Waited,
    Listed,
    Interrupted,
}

/// 任务板操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskBoardOpKind {
    Created,
    Claimed,
    Updated,
    Closed,
    Listed,
}

/// worktree 操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeOpKind {
    Listed,
    Created,
    Bound,
    Unbound,
    Removed,
}

/// todo 单项视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItemView {
    pub status: String,
    pub title: String,
    pub description: Option<String>,
}

/// MCP Server 工具清单（`mcp_list` 产出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerCatalog {
    pub server: String,
    pub tools: Vec<McpToolInfo>,
}

/// MCP 单工具紧凑条目（完整第三方 schema 不进模型面）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    /// 紧凑参数规则摘要（如 `"{query*: string, limit?: integer}"`）。
    #[serde(default)]
    pub params: Option<String>,
}

/// 封闭强类型事实枚举：工具产出的唯一事实源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolArtifact {
    /// 文件读取（read/read_image 之外的文本读取）。
    FileRead {
        path: String,
        content: ContentRef2,
        line_count: Option<u64>,
    },
    /// 文件变更（write/edit/apply_patch/copy_range/delete/confirm_apply）。
    FileMutation {
        path: String,
        op: FileOp,
        lines_added: u64,
        lines_removed: u64,
        diff: ContentRef2,
        pending_id: Option<String>,
    },
    /// 图片（read_image；原始字节恒外置）。
    ImageArtifact {
        source: String,
        /// 媒体类型（read_image 的 v1 事实；P4-3 迁移期补齐的契约缺口）。
        mime: String,
        image: ContentRef2,
    },
    /// 检索命中（grep/glob）。
    SearchHits {
        query: String,
        hits: Vec<SearchHit>,
        total_matches: Option<u64>,
    },
    /// 进程执行（exec_command/write_stdin；全文外置 append-only）。
    ExecOutput {
        exit_code: Option<i32>,
        output: ContentRef2,
        exec_session_id: Option<String>,
        /// 会话仍在后台运行（`ToolCallOutcome::Yielded`）。
        #[serde(default)]
        yielded: bool,
    },
    /// 子代理协作。
    SubagentOp {
        op: SubagentOpKind,
        session_id: String,
        name: Option<String>,
        summary: String,
        /// `Spawned` 时携带任务原文，供 runtime 发出 `SubagentSpawned` effect。
        #[serde(default)]
        task_text: Option<String>,
    },
    /// 共享任务板。
    TaskBoardOp {
        op: TaskBoardOpKind,
        task_id: String,
        summary: String,
    },
    /// worktree。
    WorktreeOp {
        op: WorktreeOpKind,
        worktree_id: Option<String>,
        branch: Option<String>,
        summary: String,
    },
    /// 目标状态。
    GoalState { status: String, summary: String },
    /// todo 快照。
    TodoSnapshot { items: Vec<TodoItemView> },
    /// 用户提问卡（ask）。
    AskCard {
        question_count: u32,
        document_preview: String,
    },
    /// 外部文档（web_fetch/search）。
    WebDocument { url: String, content: ContentRef2 },
    /// 技能目录（skill_list）。
    SkillListing {
        names: Vec<String>,
        resources: Vec<String>,
        /// 模型可读的目录描述或技能资源正文行。
        #[serde(default)]
        entries: Vec<String>,
    },
    /// 可视化指令受理（visualize）。
    VisualizationAck { widget: String, message: String },
    /// MCP 目录（mcp_list）。
    McpCatalog { servers: Vec<McpServerCatalog> },
    /// 控制面回执（handoff/session_title/tool_search/todo 之外的确认类）。
    ControlAck { tool: String, message: String },
    /// 动态外部结果（mcp_call 等）：payload 永远经 Blob/Inline 引用承载，
    /// 全链路禁裸 JSON 值穿过 V3 边界。
    External {
        server: String,
        tool: String,
        payload: ContentRef2,
        preview: String,
    },
}

impl ToolArtifact {
    /// 事实种类的稳定名（审计 `artifact_kind`）。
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
            Self::VisualizationAck { .. } => "visualization_ack",
            Self::McpCatalog { .. } => "mcp_catalog",
            Self::ControlAck { .. } => "control_ack",
            Self::External { .. } => "external",
        }
    }

    /// 事实携带的全部 Blob 引用（审计存证零拷贝）。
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

// ── 三端纯投影 ───────────────────────────────────────────────────────────

/// 模型面折叠策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldPolicy {
    /// 模型可见文本字符上限（超出即截断 + 精确续读指引）。
    pub model_chars: usize,
}

impl Default for FoldPolicy {
    fn default() -> Self {
        Self {
            model_chars: 12_000,
        }
    }
}

/// 精确续读指引（ADR-0049：行号区间、字节偏移或检索参数）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuation {
    /// 按行续读（文件读取截断）。
    ReadPath { path: String, offset_line: u64 },
    /// 按哈希取回外置全文（Blob 通道）。
    FetchBlob { hash: ContentHash },
}

/// 模型消费面投影。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelToolOutput {
    /// 模型可见文本（已按预算裁剪）。
    pub text: String,
    /// 外置引用（模型侧通常为 `None`；全文在前端/审计通道）。
    pub external: Option<ContentRef2>,
    /// 被裁剪时必附的精确续读指引。
    pub continuation: Option<Continuation>,
}

/// 截断并生成行号续读指引；返回 (可见文本, 续读)。
fn fold_text(text: &str, budget: usize, next: impl FnOnce(u64) -> Continuation) -> (String, Option<Continuation>) {
    if text.chars().count() <= budget {
        return (text.to_owned(), None);
    }
    let visible: String = text.chars().take(budget).collect();
    let offset_line = visible.matches('\n').count() as u64 + 1;
    (visible, Some(next(offset_line)))
}

/// 模型面投影（无副作用；按 `OutputBudget` 与折叠策略二次裁剪）。
pub fn project_model(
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
            path, content, ..
        } => match content {
            ContentRef2::Inline { text } => {
                let (text, continuation) =
                    fold_text(text, policy.model_chars, |offset_line| Continuation::ReadPath {
                        path: path.clone(),
                        offset_line,
                    });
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
            pending_id,
        } => {
            let header = format!(
                "[{path}] {:?} +{lines_added}/-{lines_removed}{}",
                op,
                pending_id
                    .as_ref()
                    .map(|id| format!(" pending_id={id}"))
                    .unwrap_or_default()
            );
            let (body, continuation) = match diff {
                ContentRef2::Inline { text } => fold_text(text, policy.model_chars, |_| {
                    Continuation::ReadPath {
                        path: path.clone(),
                        offset_line: 1,
                    }
                }),
                ContentRef2::Blob { hash, len } => (
                    format!("[diff externalized: {len} bytes]"),
                    Some(Continuation::FetchBlob { hash: *hash }),
                ),
            };
            ModelToolOutput {
                text: format!("{header}\n{body}"),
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
        } => {
            let header = format!(
                "[search {query}] {} hits{}",
                hits.len(),
                total_matches
                    .map(|t| format!(" / {t} total"))
                    .unwrap_or_default()
            );
            let mut full = header;
            for hit in hits {
                full.push('\n');
                match (hit.line, hit.excerpt.is_empty()) {
                    (Some(line), false) => {
                        full.push_str(&format!("{}:{line}: {}", hit.path, hit.excerpt));
                    }
                    (Some(line), true) => {
                        full.push_str(&format!("{}:{line}", hit.path));
                    }
                    (None, false) => {
                        full.push_str(&format!("{}: {}", hit.path, hit.excerpt));
                    }
                    (None, true) => {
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
        } => {
            let header = format!(
                "[exec] exit={}{}{}",
                exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                exec_session_id
                    .as_ref()
                    .map(|id| format!(" session={id}"))
                    .unwrap_or_default(),
                if *yielded { " (running)" } else { "" }
            );
            let (body, continuation) = match output {
                ContentRef2::Inline { text } => fold_text(text, policy.model_chars, |_| {
                    Continuation::ReadPath {
                        path: "<exec-output>".to_string(),
                        offset_line: 1,
                    }
                }),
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

/// 非 Blob 域的模型面文本渲染（保留模型决策所需完整事实，由 `project_model` 按预算折叠）。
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
                let marker = match item.status.as_str() {
                    "pending" => "[ ]",
                    "in_progress" => "[~]",
                    "completed" => "[x]",
                    "cancelled" => "[-]",
                    _ => "[?]",
                };
                out.push_str(&format!("\n- {marker} {}", item.title));
                if let Some(desc) = item.description.as_deref().filter(|d| !d.is_empty()) {
                    out.push_str(&format!(" | {desc}"));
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
        ToolArtifact::VisualizationAck { widget, message } => {
            format!("[visualize {widget}] {message}")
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
        _ => artifact.kind().to_string(),
    }
}

/// 审计资源事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditResource {
    pub op: AuditResourceOp,
    pub key: String,
}

/// 审计资源操作（与 `ResourceAccess` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditResourceOp {
    Read,
    Write,
    Delete,
    Network,
    OpaqueExec,
}

/// 审计消费面投影（结构化事实；原始参数明文永不入账）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditArtifactFacts {
    pub artifact_kind: &'static str,
    pub resources: Vec<AuditResource>,
    /// 产物 Blob 引用（content_hash + len 零拷贝存证）。
    pub blobs: Vec<(ContentHash, u64)>,
    pub preview: String,
    pub total_bytes: u64,
}

/// 审计面投影。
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

/// V3 前端消费面投影（强类型 `postcard` 直出；`0 serde_json`）。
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
        pending_id: Option<String>,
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
    },
    ExecOutput {
        exit_code: Option<i32>,
        output: ContentRef2,
        exec_session_id: Option<String>,
        #[serde(default)]
        yielded: bool,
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
    VisualizationAck {
        widget: String,
        message: String,
    },
    McpCatalog {
        servers: Vec<McpServerCatalog>,
    },
    ControlAck {
        tool: String,
        message: String,
    },
    External {
        server: String,
        tool: String,
        payload: ContentRef2,
        preview: String,
    },
}

/// V3 前端面投影（纯函数；字段一一映射，前端零字符串猜错）。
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
            pending_id,
        } => V3ToolView::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
            pending_id,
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
        } => V3ToolView::SearchHits {
            query,
            hits,
            total_matches,
        },
        ToolArtifact::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
        } => V3ToolView::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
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
        ToolArtifact::VisualizationAck { widget, message } => {
            V3ToolView::VisualizationAck { widget, message }
        }
        ToolArtifact::McpCatalog { servers } => V3ToolView::McpCatalog { servers },
        ToolArtifact::ControlAck { tool, message } => V3ToolView::ControlAck { tool, message },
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
