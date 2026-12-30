//! 会话级 Git 状态机（基于 `GitxRequest` / `GitxResponse`，配合 `FsRequest` 预览未追踪文件）。
//!
//! ## 后端语义铁律（严禁在前端编造假能力）
//! - `GitxRequest::Diff` 实际执行 `git diff HEAD -- [path]`：只含已追踪文件改动，不含未追踪 `?` 文件；
//! - `GitxRequest::Commit` 实际执行 `git add --all -- . && git commit -m`：全量提交，无暂存区；
//! - 因此状态机只维护单一平铺文件清单，点击 `?` 文件时切走 `FsRequest::ReadRange` 只读全文预览；
//! - `Commit` / `Worktrees` 仅限 Owner，失败原样保留错误文本与用户草稿（Fail-Closed）。

use std::collections::HashMap;
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    ContentHash, ContentRef, GitBlameInfo, GitBranchView, GitFileStatus, GitStatus, GitxRequest,
    GitxResponse, SessionId, WorktreeView,
};

use crate::code_panel::{Patch, parse_diff};

/// 超过该行数时默认关闭 tree-sitter 语法着色（仍保留 `+`/`-` 行背景淡染）。
pub const DIFF_SYNTAX_HIGHLIGHT_MAX_LINES: usize = 1000;
/// 单个 Diff / 未追踪预览默认渲染的最大行数，避免万行锁文件拖慢 UI 布局。
pub const DIFF_INITIAL_VISIBLE_ROWS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
enum GitOp {
    Status,
    Worktrees,
    Branches,
    CheckoutBranch,
    WorktreeCreate,
    WorktreeBind,
    WorktreeUnbind,
    WorktreeRemove {
        worktree_id: String,
    },
    Diff {
        path: Option<String>,
        expected_gen: u64,
    },
    Commit,
    Blame {
        expected_gen: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitBlameState {
    Loading,
    Ready(Option<GitBlameInfo>),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitDiffContent {
    Loading,
    AwaitingBlob {
        hash: ContentHash,
        len: u64,
    },
    Ready {
        text: String,
        truncated: bool,
        patches: Arc<Vec<Patch>>,
        total_rows: usize,
    },
    Error(String),
}

fn build_ready_diff(text: String, truncated: bool) -> GitDiffContent {
    let parsed = parse_diff(&text);
    let total_rows = parsed
        .iter()
        .map(Patch::row_count)
        .sum::<usize>()
        .max(text.lines().count());
    GitDiffContent::Ready {
        text,
        truncated,
        patches: Arc::new(parsed),
        total_rows,
    }
}

pub struct GitState {
    next_req_id: u64,
    latest_status_req: Option<u64>,
    latest_worktrees_req: Option<u64>,
    latest_branches_req: Option<u64>,
    diff_gen: u64,
    blame_gen: u64,
    inflight: HashMap<u64, GitOp>,
    pub blame_target: Option<(String, u32)>,
    pub blame: Option<GitBlameState>,
    pub status: Option<GitStatus>,
    pub status_loading: bool,
    pub status_error: Option<String>,
    /// 非 Git 仓库或未安装 `git` 时暂停 10s 自动轮询，待手动刷新或目录切换后恢复。
    pub poll_paused: bool,
    pub worktrees: Option<Vec<WorktreeView>>,
    pub worktrees_loading: bool,
    pub worktrees_error: Option<String>,
    pub branches: Option<Vec<GitBranchView>>,
    pub branches_loading: bool,
    pub branches_error: Option<String>,
    pub worktree_action_pending: bool,
    pub worktree_action_error: Option<String>,
    /// 当移除脏工作树失败时记录其 id，供弹窗提供「强制移除」重试按钮。
    pub force_remove_candidate: Option<String>,
    pending_worktree_draft_clear: bool,
    pending_post_git_refresh: bool,
    /// 当前选中文件（`None` 时需配合 `diff_all_selected` 区分「未选中」与「全部改动」）。
    pub selected_path: Option<String>,
    /// 当前是否显式选中了「全部改动」（默认 `false`，打开抽屉不自动拉全仓 Diff）。
    pub diff_all_selected: bool,
    /// 当前选中路径是否为未追踪 `?` 文件（走 `workspace_fs` 只读全文预览）。
    pub selected_is_untracked: bool,
    pub(crate) diff: Option<GitDiffContent>,
    pub commit_draft: String,
    pub commit_pending: bool,
    pub commit_error: Option<String>,
    pub last_commit_sha: Option<String>,
    pub unpushed_open: bool,
    pub worktrees_open: bool,
    /// `true` 表示 Commit 刚成功，调用方应自动重拉 Status 与当前 Diff。
    pending_post_commit_refresh: bool,
}

impl Default for GitState {
    fn default() -> Self {
        Self {
            next_req_id: 1,
            latest_status_req: None,
            latest_worktrees_req: None,
            latest_branches_req: None,
            diff_gen: 0,
            blame_gen: 0,
            inflight: HashMap::new(),
            blame_target: None,
            blame: None,
            status: None,
            status_loading: false,
            status_error: None,
            poll_paused: false,
            worktrees: None,
            worktrees_loading: false,
            worktrees_error: None,
            branches: None,
            branches_loading: false,
            branches_error: None,
            worktree_action_pending: false,
            worktree_action_error: None,
            force_remove_candidate: None,
            pending_worktree_draft_clear: false,
            pending_post_git_refresh: false,
            selected_path: None,
            diff_all_selected: false,
            selected_is_untracked: false,
            diff: None,
            commit_draft: String::new(),
            commit_pending: false,
            commit_error: None,
            last_commit_sha: None,
            unpushed_open: false,
            worktrees_open: false,
            pending_post_commit_refresh: false,
        }
    }
}

/// 判断是否为未追踪文件（`status.rs` 约定 `index == "?" && worktree == "?"`）。
pub fn is_untracked(file: &GitFileStatus) -> bool {
    file.index == "?" && file.worktree == "?"
}

/// 单字母状态徽章（单一平铺视图，不区分暂存区/工作区双分组）。
pub fn status_badge_letter(file: &GitFileStatus) -> &'static str {
    if is_untracked(file) {
        return "?";
    }
    let idx = file.index.as_str();
    let wt = file.worktree.as_str();
    if idx == "U" || wt == "U" || (idx == "A" && wt == "A") || (idx == "D" && wt == "D") {
        return "U";
    }
    for code in [wt, idx] {
        match code {
            "A" => return "A",
            "D" => return "D",
            "R" => return "R",
            "C" => return "C",
            "M" | "T" => return "M",
            _ => {}
        }
    }
    "M"
}

/// 判断 `git status` 错误是否属于持久性环境/目录错误（继续轮询无意义）。
pub fn is_terminal_status_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("not a git repository") || lower.contains("git executable not found")
}

/// 短 SHA（最多 7 个字符）。
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// 统计未追踪文件数量（用于 Commit Bar 诚实提示）。
pub fn untracked_count(status: &GitStatus) -> usize {
    status
        .files
        .iter()
        .filter(|file| is_untracked(file))
        .count()
}

/// Branch 展示标签（游离头时带短 SHA）。
pub fn branch_display(status: &GitStatus) -> String {
    if status.detached {
        match status.head_sha.as_deref() {
            Some(sha) => format!("HEAD · {}", short_sha(sha)),
            None => "HEAD".to_owned(),
        }
    } else {
        status.branch.clone()
    }
}

impl GitState {
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_req_id;
        self.next_req_id = self.next_req_id.wrapping_add(1).max(1);
        id
    }

    pub fn owns_request(&self, request_id: u64) -> bool {
        self.inflight.contains_key(&request_id)
    }

    pub fn refresh_status(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.latest_status_req = Some(id);
        self.status_loading = true;
        self.status_error = None;
        self.poll_paused = false;
        self.inflight.insert(id, GitOp::Status);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Status {
                session_id: session_id.clone(),
            },
        });
        id
    }

    pub fn refresh_worktrees(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.latest_worktrees_req = Some(id);
        self.worktrees_loading = true;
        self.worktrees_error = None;
        self.inflight.insert(id, GitOp::Worktrees);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Worktrees {
                session_id: Some(session_id.clone()),
            },
        });
        id
    }

    pub fn refresh_branches(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.latest_branches_req = Some(id);
        self.branches_loading = true;
        self.branches_error = None;
        self.inflight.insert(id, GitOp::Branches);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Branches {
                session_id: session_id.clone(),
            },
        });
        id
    }

    pub fn refresh_branches_and_worktrees(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) {
        self.refresh_branches(session_id, tx);
        self.refresh_worktrees(session_id, tx);
    }

    pub fn checkout_branch(
        &mut self,
        session_id: &SessionId,
        branch: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let branch = branch.trim().to_owned();
        if self.worktree_action_pending || branch.is_empty() {
            return None;
        }
        self.worktree_action_pending = true;
        self.worktree_action_error = None;
        self.force_remove_candidate = None;
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::CheckoutBranch);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::CheckoutBranch {
                session_id: session_id.clone(),
                branch,
            },
        });
        Some(id)
    }

    pub fn create_worktree(
        &mut self,
        session_id: &SessionId,
        branch_name: String,
        create_branch: bool,
        attach: bool,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let branch_name = branch_name.trim().to_owned();
        if self.worktree_action_pending || branch_name.is_empty() {
            return None;
        }
        self.worktree_action_pending = true;
        self.worktree_action_error = None;
        self.force_remove_candidate = None;
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::WorktreeCreate);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::WorktreeCreate {
                session_id: session_id.clone(),
                branch_name,
                base_ref: None,
                create_branch,
                attach,
            },
        });
        Some(id)
    }

    pub fn bind_worktree(
        &mut self,
        session_id: &SessionId,
        worktree_id: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        if self.worktree_action_pending || worktree_id.is_empty() {
            return None;
        }
        self.worktree_action_pending = true;
        self.worktree_action_error = None;
        self.force_remove_candidate = None;
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::WorktreeBind);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::WorktreeBind {
                session_id: session_id.clone(),
                worktree_id,
            },
        });
        Some(id)
    }

    pub fn unbind_worktree(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        if self.worktree_action_pending {
            return None;
        }
        self.worktree_action_pending = true;
        self.worktree_action_error = None;
        self.force_remove_candidate = None;
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::WorktreeUnbind);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::WorktreeUnbind {
                session_id: session_id.clone(),
            },
        });
        Some(id)
    }

    pub fn remove_worktree(
        &mut self,
        session_id: &SessionId,
        worktree_id: String,
        force: bool,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        if self.worktree_action_pending || worktree_id.is_empty() {
            return None;
        }
        self.worktree_action_pending = true;
        self.worktree_action_error = None;
        if force {
            self.force_remove_candidate = None;
        }
        let id = self.alloc_id();
        self.inflight.insert(
            id,
            GitOp::WorktreeRemove {
                worktree_id: worktree_id.clone(),
            },
        );
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::WorktreeRemove {
                session_id: session_id.clone(),
                worktree_id,
                force,
            },
        });
        Some(id)
    }

    pub fn take_post_git_refresh(&mut self) -> bool {
        std::mem::take(&mut self.pending_post_git_refresh)
    }

    pub fn peek_worktree_draft_clear(&self) -> bool {
        self.pending_worktree_draft_clear
    }

    pub fn take_worktree_draft_clear(&mut self) -> bool {
        std::mem::take(&mut self.pending_worktree_draft_clear)
    }

    pub fn diff_gen(&self) -> u64 {
        self.diff_gen
    }

    pub fn has_tracked_selection(&self) -> bool {
        (self.selected_path.is_some() && !self.selected_is_untracked) || self.diff_all_selected
    }

    pub fn load_diff(
        &mut self,
        session_id: &SessionId,
        path: Option<String>,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        self.diff_gen = self.diff_gen.wrapping_add(1);
        let expected_gen = self.diff_gen;
        self.diff_all_selected = path.is_none();
        self.selected_path = path.clone();
        self.selected_is_untracked = false;
        self.diff = Some(GitDiffContent::Loading);
        let id = self.alloc_id();
        self.inflight.insert(
            id,
            GitOp::Diff {
                path: path.clone(),
                expected_gen,
            },
        );
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Diff {
                session_id: session_id.clone(),
                path,
            },
        });
        id
    }

    /// 选中一个未追踪 `?` 文件：不发送空结果 `git diff HEAD`，切给 `workspace_fs` 只读全文预览。
    pub fn select_untracked(&mut self, path: String) {
        self.diff_gen = self.diff_gen.wrapping_add(1);
        self.diff_all_selected = false;
        self.selected_path = Some(path);
        self.selected_is_untracked = true;
        self.diff = None;
    }

    pub fn commit(
        &mut self,
        session_id: &SessionId,
        message: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let trimmed = message.trim().to_owned();
        if self.commit_pending || trimmed.is_empty() {
            return None;
        }
        self.commit_pending = true;
        self.commit_error = None;
        self.last_commit_sha = None;
        self.commit_draft = message;
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::Commit);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Commit {
                session_id: session_id.clone(),
                message: trimmed,
            },
        });
        Some(id)
    }

    /// 清除当前选中的单行 Git Blame 提示。
    pub fn clear_blame(&mut self) {
        self.blame_gen = self.blame_gen.wrapping_add(1);
        self.blame_target = None;
        self.blame = None;
    }

    /// 按需查询指定相对路径与 1-based 行号的 Git Blame（重复点击同一行则收起）。
    pub fn blame_line(
        &mut self,
        session_id: &SessionId,
        path: String,
        line: u32,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        if line == 0 || path.is_empty() {
            return None;
        }
        if self
            .blame_target
            .as_ref()
            .is_some_and(|(p, l)| p == &path && *l == line)
        {
            self.clear_blame();
            return None;
        }
        self.blame_gen = self.blame_gen.wrapping_add(1);
        let expected_gen = self.blame_gen;
        self.blame_target = Some((path.clone(), line));
        self.blame = Some(GitBlameState::Loading);
        let id = self.alloc_id();
        self.inflight.insert(id, GitOp::Blame { expected_gen });
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::BlameLine {
                session_id: session_id.clone(),
                path,
                line,
            },
        });
        Some(id)
    }

    pub fn take_post_commit_refresh(&mut self) -> bool {
        std::mem::take(&mut self.pending_post_commit_refresh)
    }

    /// 处理一条 `BridgeMsg::Gitx` 回执。返回 `(consumed, fetch_blob_hash)`。
    pub fn apply_response(
        &mut self,
        request_id: u64,
        result: Result<GitxResponse, String>,
    ) -> (bool, Option<ContentHash>) {
        let Some(op) = self.inflight.remove(&request_id) else {
            return (false, None);
        };
        let mut fetch_blob = None;
        match op {
            GitOp::Status => {
                if self.latest_status_req != Some(request_id) {
                    return (true, None);
                }
                self.status_loading = false;
                match result {
                    Ok(GitxResponse::Status(status)) => {
                        let unchanged =
                            self.status_error.is_none() && self.status.as_ref() == Some(&status);
                        self.status_error = None;
                        self.poll_paused = false;
                        self.status = Some(status);
                        if unchanged {
                            return (false, None);
                        }
                    }
                    Ok(other) => {
                        self.status_error = Some(format!("git status 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.poll_paused = is_terminal_status_error(&error);
                        self.status_error = Some(error);
                    }
                }
            }
            GitOp::Worktrees => {
                if self.latest_worktrees_req != Some(request_id) {
                    return (true, None);
                }
                self.worktrees_loading = false;
                match result {
                    Ok(GitxResponse::Worktrees(worktrees)) => {
                        self.worktrees_error = None;
                        self.worktrees = Some(worktrees);
                    }
                    Ok(other) => {
                        self.worktrees_error = Some(format!("worktrees 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktrees_error = Some(error);
                    }
                }
            }
            GitOp::Branches => {
                if self.latest_branches_req != Some(request_id) {
                    return (true, None);
                }
                self.branches_loading = false;
                match result {
                    Ok(GitxResponse::Branches(branches)) => {
                        self.branches_error = None;
                        self.branches = Some(branches);
                    }
                    Ok(other) => {
                        self.branches_error = Some(format!("branches 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.branches_error = Some(error);
                    }
                }
            }
            GitOp::CheckoutBranch => {
                self.worktree_action_pending = false;
                match result {
                    Ok(GitxResponse::BranchCheckedOut { .. }) => {
                        self.worktree_action_error = None;
                        self.pending_post_git_refresh = true;
                    }
                    Ok(other) => {
                        self.worktree_action_error =
                            Some(format!("checkout 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktree_action_error = Some(error);
                    }
                }
            }
            GitOp::WorktreeCreate => {
                self.worktree_action_pending = false;
                match result {
                    Ok(GitxResponse::WorktreeCreated(_)) => {
                        self.worktree_action_error = None;
                        self.pending_worktree_draft_clear = true;
                        self.pending_post_git_refresh = true;
                    }
                    Ok(other) => {
                        self.worktree_action_error =
                            Some(format!("create worktree 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktree_action_error = Some(error);
                    }
                }
            }
            GitOp::WorktreeBind => {
                self.worktree_action_pending = false;
                match result {
                    Ok(GitxResponse::WorktreeBound(_)) => {
                        self.worktree_action_error = None;
                        self.pending_post_git_refresh = true;
                    }
                    Ok(other) => {
                        self.worktree_action_error =
                            Some(format!("bind worktree 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktree_action_error = Some(error);
                    }
                }
            }
            GitOp::WorktreeUnbind => {
                self.worktree_action_pending = false;
                match result {
                    Ok(GitxResponse::WorktreeUnbound { .. }) => {
                        self.worktree_action_error = None;
                        self.pending_post_git_refresh = true;
                    }
                    Ok(other) => {
                        self.worktree_action_error =
                            Some(format!("unbind worktree 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktree_action_error = Some(error);
                    }
                }
            }
            GitOp::WorktreeRemove { worktree_id } => {
                self.worktree_action_pending = false;
                match result {
                    Ok(GitxResponse::WorktreeRemoved) => {
                        self.worktree_action_error = None;
                        self.force_remove_candidate = None;
                        self.pending_post_git_refresh = true;
                    }
                    Ok(other) => {
                        self.worktree_action_error =
                            Some(format!("remove worktree 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        if error.to_ascii_lowercase().contains("uncommitted")
                            || error.to_ascii_lowercase().contains("dirty")
                        {
                            self.force_remove_candidate = Some(worktree_id);
                        }
                        self.worktree_action_error = Some(error);
                    }
                }
            }
            GitOp::Diff { expected_gen, .. } => {
                if expected_gen != self.diff_gen {
                    return (true, None);
                }
                match result {
                    Ok(GitxResponse::Diff(ContentRef::Inline { text })) => {
                        self.diff = Some(build_ready_diff(text, false));
                    }
                    Ok(GitxResponse::Diff(ContentRef::Windowed { preview, .. })) => {
                        self.diff = Some(build_ready_diff(preview, true));
                    }
                    Ok(GitxResponse::Diff(ContentRef::Blob { hash, len })) => {
                        self.diff = Some(GitDiffContent::AwaitingBlob { hash, len });
                        fetch_blob = Some(hash);
                    }
                    Ok(other) => {
                        self.diff = Some(GitDiffContent::Error(format!(
                            "git diff 回执形状异常：{other:?}"
                        )));
                    }
                    Err(error) => {
                        self.diff = Some(GitDiffContent::Error(error));
                    }
                }
            }
            GitOp::Commit => {
                self.commit_pending = false;
                match result {
                    Ok(GitxResponse::Committed { commit }) => {
                        self.last_commit_sha = Some(commit);
                        self.commit_error = None;
                        self.commit_draft.clear();
                        self.pending_post_commit_refresh = true;
                    }
                    Ok(other) => {
                        self.commit_error = Some(format!("git commit 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        // 失败保留用户草稿，严禁吞错清空。
                        self.commit_error = Some(error);
                    }
                }
            }
            GitOp::Blame { expected_gen } => {
                if expected_gen != self.blame_gen {
                    return (true, None);
                }
                match result {
                    Ok(GitxResponse::BlameLine(info)) => {
                        self.blame = Some(GitBlameState::Ready(info));
                    }
                    Ok(other) => {
                        self.blame = Some(GitBlameState::Error(format!(
                            "git blame 回执形状异常：{other:?}"
                        )));
                    }
                    Err(error) => {
                        self.blame = Some(GitBlameState::Error(error));
                    }
                }
            }
        }
        (true, fetch_blob)
    }

    /// 当 `BridgeMsg::Blob` 到货时若匹配当前挂起的 Diff blob 则完成渲染。
    pub fn apply_blob(&mut self, hash: ContentHash, bytes: &[u8]) -> bool {
        let Some(GitDiffContent::AwaitingBlob { hash: waiting, .. }) = &self.diff else {
            return false;
        };
        if *waiting != hash {
            return false;
        }
        let text = String::from_utf8_lossy(bytes).into_owned();
        self.diff = Some(build_ready_diff(text, false));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid() -> SessionId {
        SessionId::new("ses_git_test").expect("valid sid")
    }

    fn status(branch: &str, dirty: bool) -> GitStatus {
        GitStatus {
            branch: branch.to_owned(),
            head_sha: Some("1234567890abcdef".to_owned()),
            detached: false,
            upstream: Some("origin/main".to_owned()),
            dirty,
            ahead: Some(1),
            behind: Some(0),
            files: Vec::new(),
            unpushed: Vec::new(),
        }
    }

    #[test]
    fn stale_status_and_diff_responses_are_discarded() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();
        let s1 = state.refresh_status(&sid(), &tx);
        let s2 = state.refresh_status(&sid(), &tx);

        state.apply_response(s2, Ok(GitxResponse::Status(status("feat/new", true))));
        state.apply_response(s1, Ok(GitxResponse::Status(status("old", false))));
        assert_eq!(
            state.status.as_ref().map(|s| s.branch.as_str()),
            Some("feat/new")
        );

        let d1 = state.load_diff(&sid(), Some("a.rs".into()), &tx);
        let d2 = state.load_diff(&sid(), Some("b.rs".into()), &tx);
        state.apply_response(
            d1,
            Ok(GitxResponse::Diff(ContentRef::Inline {
                text: "OLD DIFF".into(),
            })),
        );
        assert!(matches!(state.diff, Some(GitDiffContent::Loading)));
        state.apply_response(
            d2,
            Ok(GitxResponse::Diff(ContentRef::Inline {
                text: "NEW DIFF".into(),
            })),
        );
        assert!(matches!(
            &state.diff,
            Some(GitDiffContent::Ready { text, .. }) if text == "NEW DIFF"
        ));
    }

    #[test]
    fn commit_error_preserves_draft_and_clears_pending() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();
        let req = state
            .commit(&sid(), "feat: keep my draft".into(), &tx)
            .expect("commit req");
        assert!(state.commit_pending);
        state.apply_response(req, Err("owner required".into()));
        assert!(!state.commit_pending);
        assert_eq!(state.commit_draft, "feat: keep my draft");
        assert_eq!(state.commit_error.as_deref(), Some("owner required"));
        assert!(!state.take_post_commit_refresh());
    }

    #[test]
    fn commit_success_clears_draft_and_requests_refresh() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();
        let req = state
            .commit(&sid(), "feat: shipped".into(), &tx)
            .expect("commit req");
        state.apply_response(
            req,
            Ok(GitxResponse::Committed {
                commit: "abcdef1234567890".into(),
            }),
        );
        assert!(!state.commit_pending);
        assert!(state.commit_draft.is_empty());
        assert_eq!(state.last_commit_sha.as_deref(), Some("abcdef1234567890"));
        assert!(state.take_post_commit_refresh());
    }

    #[test]
    fn diff_blob_triggers_fetch_and_resolves_when_blob_arrives() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();
        let hash = ContentHash::from_bytes([7u8; 32]);
        let req = state.load_diff(&sid(), None, &tx);
        let (consumed, fetch_hash) = state.apply_response(
            req,
            Ok(GitxResponse::Diff(ContentRef::Blob { hash, len: 10 })),
        );
        assert!(consumed);
        assert_eq!(fetch_hash, Some(hash));
        assert!(matches!(
            state.diff,
            Some(GitDiffContent::AwaitingBlob { .. })
        ));

        assert!(!state.apply_blob(ContentHash::from_bytes([9u8; 32]), b"wrong"));
        assert!(state.apply_blob(hash, b"diff --git a/x b/x"));
        assert!(matches!(
            &state.diff,
            Some(GitDiffContent::Ready { text, truncated: false, .. }) if text == "diff --git a/x b/x"
        ));
    }

    #[test]
    fn status_poll_dedupes_identical_status_and_selection_defaults_empty() {
        let mut state = GitState::default();
        assert!(!state.has_tracked_selection());
        let (tx, _rx) = futures::channel::mpsc::unbounded();

        let s1 = state.refresh_status(&sid(), &tx);
        let (changed1, _) =
            state.apply_response(s1, Ok(GitxResponse::Status(status("main", true))));
        assert!(changed1);

        // 10s 轮询返回完全相同的 Status 时不触发 UI 重绘。
        let s2 = state.refresh_status(&sid(), &tx);
        let (changed2, _) =
            state.apply_response(s2, Ok(GitxResponse::Status(status("main", true))));
        assert!(!changed2);

        // 文件集合或 dirty 变化时才触发重绘。
        let s3 = state.refresh_status(&sid(), &tx);
        let (changed3, _) =
            state.apply_response(s3, Ok(GitxResponse::Status(status("main", false))));
        assert!(changed3);

        // 非 Git 仓库或缺失 git 可执行文件时暂停轮询，手动 refresh_status 后自动解除。
        let s4 = state.refresh_status(&sid(), &tx);
        state.apply_response(s4, Err("not a git repository: /tmp/plain".into()));
        assert!(state.poll_paused);
        let s5 = state.refresh_status(&sid(), &tx);
        assert!(!state.poll_paused);
        state.apply_response(s5, Err("git executable not found on PATH".into()));
        assert!(state.poll_paused);
        let s6 = state.refresh_status(&sid(), &tx);
        state.apply_response(s6, Ok(GitxResponse::Status(status("main", false))));
        assert!(!state.poll_paused);
    }

    #[test]
    fn blame_line_toggles_and_discards_stale_responses() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();
        let b1 = state
            .blame_line(&sid(), "src/a.rs".into(), 10, &tx)
            .expect("req1");
        let b2 = state
            .blame_line(&sid(), "src/b.rs".into(), 20, &tx)
            .expect("req2");

        // 过期回包必须丢弃。
        state.apply_response(
            b1,
            Ok(GitxResponse::BlameLine(Some(GitBlameInfo {
                commit: "1111111111111111111111111111111111111111".into(),
                short_commit: "1111111".into(),
                author: "Old".into(),
                committed_at_ms: 1,
                summary: "old".into(),
            }))),
        );
        assert!(matches!(state.blame, Some(GitBlameState::Loading)));

        state.apply_response(
            b2,
            Ok(GitxResponse::BlameLine(Some(GitBlameInfo {
                commit: "2222222222222222222222222222222222222222".into(),
                short_commit: "2222222".into(),
                author: "New".into(),
                committed_at_ms: 2,
                summary: "new".into(),
            }))),
        );
        assert!(matches!(
            &state.blame,
            Some(GitBlameState::Ready(Some(info))) if info.author == "New"
        ));

        // 再次点击同一行应收起。
        assert!(
            state
                .blame_line(&sid(), "src/b.rs".into(), 20, &tx)
                .is_none()
        );
        assert!(state.blame.is_none());
        assert!(state.blame_target.is_none());
    }

    #[test]
    fn branches_and_worktree_ops_track_stale_errors_and_force_remove() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut state = GitState::default();

        let b1 = state.refresh_branches(&sid(), &tx);
        let b2 = state.refresh_branches(&sid(), &tx);
        state.apply_response(
            b2,
            Ok(GitxResponse::Branches(vec![GitBranchView {
                name: "feat/fresh".into(),
                current: true,
                head_sha: Some("1111111".into()),
                upstream: None,
                worktree_path: None,
            }])),
        );
        state.apply_response(
            b1,
            Ok(GitxResponse::Branches(vec![GitBranchView {
                name: "stale".into(),
                current: false,
                head_sha: None,
                upstream: None,
                worktree_path: None,
            }])),
        );
        assert_eq!(
            state
                .branches
                .as_ref()
                .and_then(|b| b.first())
                .map(|b| b.name.as_str()),
            Some("feat/fresh")
        );

        let rm = state
            .remove_worktree(&sid(), "wt-dirty".into(), false, &tx)
            .expect("rm req");
        assert!(state.worktree_action_pending);
        state.apply_response(
            rm,
            Err("worktree `wt-dirty` has uncommitted changes".into()),
        );
        assert!(!state.worktree_action_pending);
        assert_eq!(state.force_remove_candidate.as_deref(), Some("wt-dirty"));

        let rm_force = state
            .remove_worktree(&sid(), "wt-dirty".into(), true, &tx)
            .expect("force rm req");
        state.apply_response(rm_force, Ok(GitxResponse::WorktreeRemoved));
        assert!(state.force_remove_candidate.is_none());
        assert!(state.take_post_git_refresh());

        let create = state
            .create_worktree(&sid(), "feat/new-wt".into(), true, true, &tx)
            .expect("create req");
        state.apply_response(
            create,
            Ok(GitxResponse::WorktreeCreated(WorktreeView {
                id: Some("wt-new".into()),
                path: "/repo/.qaqh/worktree/feat-new-wt".into(),
                branch: "feat/new-wt".into(),
                session_id: Some(sid()),
                managed: true,
                missing_dir: false,
            })),
        );
        assert!(state.take_worktree_draft_clear());
        assert!(state.take_post_git_refresh());
    }
}
