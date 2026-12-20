//! 会话级 Git 状态机（基于 `GitxRequest` / `GitxResponse`，配合 `FsRequest` 预览未追踪文件）。
//!
//! ## 后端语义铁律（严禁在前端编造假能力）
//! - `GitxRequest::Diff` 实际执行 `git diff HEAD -- [path]`：只含已追踪文件改动，不含未追踪 `?` 文件；
//! - `GitxRequest::Commit` 实际执行 `git add --all -- . && git commit -m`：全量提交，无暂存区；
//! - 因此状态机只维护单一平铺文件清单，点击 `?` 文件时切走 `FsRequest::ReadRange` 只读全文预览；
//! - `Commit` / `Worktrees` 仅限 Owner，失败原样保留错误文本与用户草稿（Fail-Closed）。

use std::collections::HashMap;

use futures::channel::mpsc::UnboundedSender;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    ContentHash, ContentRef, GitFileStatus, GitStatus, GitxRequest, GitxResponse, SessionId,
    WorktreeView,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum GitOp {
    Status,
    Worktrees,
    Diff { path: Option<String>, expected_gen: u64 },
    Commit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitDiffContent {
    Loading,
    AwaitingBlob { hash: ContentHash, len: u64 },
    Ready { text: String, truncated: bool },
    Error(String),
}

pub struct GitState {
    next_req_id: u64,
    latest_status_req: Option<u64>,
    latest_worktrees_req: Option<u64>,
    diff_gen: u64,
    inflight: HashMap<u64, GitOp>,
    pub status: Option<GitStatus>,
    pub status_loading: bool,
    pub status_error: Option<String>,
    pub worktrees: Option<Vec<WorktreeView>>,
    pub worktrees_loading: bool,
    pub worktrees_error: Option<String>,
    /// 当前选中预览：`None` = 全部已追踪改动，`Some(path)` = 指定文件。
    pub selected_path: Option<String>,
    /// 当前选中路径是否为未追踪 `?` 文件（走 `workspace_fs` 只读全文预览）。
    pub selected_is_untracked: bool,
    pub diff: Option<GitDiffContent>,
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
            diff_gen: 0,
            inflight: HashMap::new(),
            status: None,
            status_loading: false,
            status_error: None,
            worktrees: None,
            worktrees_loading: false,
            worktrees_error: None,
            selected_path: None,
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

/// 短 SHA（最多 7 个字符）。
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// 统计未追踪文件数量（用于 Commit Bar 诚实提示）。
pub fn untracked_count(status: &GitStatus) -> usize {
    status.files.iter().filter(|file| is_untracked(file)).count()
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
            request: GitxRequest::Worktrees,
        });
        id
    }

    pub fn load_diff(
        &mut self,
        session_id: &SessionId,
        path: Option<String>,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        self.diff_gen = self.diff_gen.wrapping_add(1);
        let expected_gen = self.diff_gen;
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
                        self.status_error = None;
                        self.status = Some(status);
                    }
                    Ok(other) => {
                        self.status_error = Some(format!("git status 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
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
                        self.worktrees_error =
                            Some(format!("worktrees 回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.worktrees_error = Some(error);
                    }
                }
            }
            GitOp::Diff { expected_gen, .. } => {
                if expected_gen != self.diff_gen {
                    return (true, None);
                }
                match result {
                    Ok(GitxResponse::Diff(ContentRef::Inline { text })) => {
                        self.diff = Some(GitDiffContent::Ready {
                            text,
                            truncated: false,
                        });
                    }
                    Ok(GitxResponse::Diff(ContentRef::Windowed { preview, .. })) => {
                        self.diff = Some(GitDiffContent::Ready {
                            text: preview,
                            truncated: true,
                        });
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
        self.diff = Some(GitDiffContent::Ready {
            text,
            truncated: false,
        });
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
        assert_eq!(state.status.as_ref().map(|s| s.branch.as_str()), Some("feat/new"));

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
        assert!(matches!(state.diff, Some(GitDiffContent::AwaitingBlob { .. })));

        assert!(!state.apply_blob(ContentHash::from_bytes([9u8; 32]), b"wrong"));
        assert!(state.apply_blob(hash, b"diff --git a/x b/x"));
        assert!(matches!(
            &state.diff,
            Some(GitDiffContent::Ready { text, truncated: false }) if text == "diff --git a/x b/x"
        ));
    }
}
