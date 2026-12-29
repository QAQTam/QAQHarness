//! Gitx 域线缆契约（`ADR-0041` / `ADR-0099`）。

use serde::{Deserialize, Serialize};

use crate::{ContentRef, GitFileStatus, SessionId};

/// Gitx 域请求（工作区 Git 状态、分支切换与 worktree 管理）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitxRequest {
    /// 工作树状态。
    Status {
        /// 会话 id（锚定有效工作区）。
        session_id: SessionId,
    },
    /// 取差异。
    Diff {
        /// 会话 id。
        session_id: SessionId,
        /// 相对路径（`None` = 全树）。
        path: Option<String>,
    },
    /// 提交。
    Commit {
        /// 会话 id。
        session_id: SessionId,
        /// 提交信息。
        message: String,
    },
    /// 列出工作树（托管 + 手工非托管）。
    Worktrees {
        /// 指定会话 id 时锚定该会话的源仓库根；`None` 时汇总所有已知仓库。
        session_id: Option<SessionId>,
    },
    /// 列出本地分支（`refs/heads/*`）。
    Branches {
        /// 会话 id（锚定有效工作区）。
        session_id: SessionId,
    },
    /// 切换当前有效工作区到已有本地分支。
    CheckoutBranch {
        /// 会话 id。
        session_id: SessionId,
        /// 目标本地分支名。
        branch: String,
    },
    /// 在源仓库下创建托管 worktree（支持新建分支或检出已有本地分支）。
    WorktreeCreate {
        /// 会话 id（锚定源仓库根；`attach = true` 时同时绑定该会话）。
        session_id: SessionId,
        /// 目标分支名。
        branch_name: String,
        /// 新建分支时的基准引用（默认 `HEAD`；检出已有分支时忽略）。
        base_ref: Option<String>,
        /// `true` = `-b` 新建分支；`false` = 检出已有本地分支。
        create_branch: bool,
        /// 创建后立即绑定当前会话（需会话空闲）。
        attach: bool,
    },
    /// 将已有托管 worktree 绑定到会话（需会话空闲）。
    WorktreeBind {
        /// 会话 id。
        session_id: SessionId,
        /// 托管 worktree id。
        worktree_id: String,
    },
    /// 解绑会话当前的托管 worktree（需会话空闲）。
    WorktreeUnbind {
        /// 会话 id。
        session_id: SessionId,
    },
    /// 移除托管 worktree。
    WorktreeRemove {
        /// 会话 id（锚定源仓库根并参与所有者校验）。
        session_id: SessionId,
        /// 托管 worktree id。
        worktree_id: String,
        /// 是否强制移除脏工作树。
        force: bool,
    },
    /// 按需查询单个文件指定行的 Git 归属信息。
    BlameLine {
        /// 会话 id。
        session_id: SessionId,
        /// 相对路径。
        path: String,
        /// 1-based 行号。
        line: u32,
    },
}

impl GitxRequest {
    /// 是否携带副作用。
    pub fn is_mutating(&self) -> bool {
        match self {
            Self::Status { .. }
            | Self::Diff { .. }
            | Self::Worktrees { .. }
            | Self::Branches { .. }
            | Self::BlameLine { .. } => false,
            Self::Commit { .. }
            | Self::CheckoutBranch { .. }
            | Self::WorktreeCreate { .. }
            | Self::WorktreeBind { .. }
            | Self::WorktreeUnbind { .. }
            | Self::WorktreeRemove { .. } => true,
        }
    }
}

/// 单行 Git 归属信息（`git blame --porcelain -L <n>,<n>`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBlameInfo {
    /// 完整提交哈希。
    pub commit: String,
    /// 短提交哈希（最多 7 位）。
    pub short_commit: String,
    /// 作者名称。
    pub author: String,
    /// 提交时间戳（Unix 毫秒）。
    pub committed_at_ms: u64,
    /// 提交标题。
    pub summary: String,
}

/// 一条未推送提交摘要（`%h` + `%s`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitUnpushedCommit {
    /// 短提交哈希。
    pub hash: String,
    /// 提交标题。
    pub subject: String,
}

/// 工作树状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// 分支名（游离头时为 `"HEAD"`）。
    pub branch: String,
    /// HEAD 提交 sha（空仓库为 `None`）。
    pub head_sha: Option<String>,
    /// 是否游离头。
    pub detached: bool,
    /// 跟踪的上游分支（未配置上游时为 `None`）。
    pub upstream: Option<String>,
    /// 是否有未提交改动。
    pub dirty: bool,
    /// 领先上游提交数（无上游时为 `None`）。
    pub ahead: Option<u32>,
    /// 落后上游提交数（无上游时为 `None`）。
    pub behind: Option<u32>,
    /// 文件级状态列表（含未追踪 `?` 项）。
    pub files: Vec<GitFileStatus>,
    /// 领先上游但尚未推送的提交摘要。
    pub unpushed: Vec<GitUnpushedCommit>,
}

/// 本地分支视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBranchView {
    /// 本地分支短名（不含 `refs/heads/`）。
    pub name: String,
    /// 是否为当前工作区检出分支。
    pub current: bool,
    /// 短提交哈希。
    pub head_sha: Option<String>,
    /// 跟踪的上游分支。
    pub upstream: Option<String>,
    /// 若该分支已被其他 worktree 检出，则为对应 worktree 路径。
    pub worktree_path: Option<String>,
}

/// 工作树视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeView {
    /// 托管 worktree id；非托管（手工 `git worktree add`）为 `None`。
    pub id: Option<String>,
    /// 路径。
    pub path: String,
    /// 分支名（游离头为 `"HEAD"`）。
    pub branch: String,
    /// 绑定的会话（无绑定为 `None`）。
    pub session_id: Option<SessionId>,
    /// 是否由 `.qaqh/worktree/registry.json` 托管。
    pub managed: bool,
    /// 目录是否已缺失。
    pub missing_dir: bool,
}

/// Gitx 域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitxResponse {
    /// 状态。
    Status(GitStatus),
    /// 差异（大差异走引用）。
    Diff(ContentRef),
    /// 提交完成（新提交哈希 hex）。
    Committed {
        /// 提交哈希（hex，人类面）。
        commit: String,
    },
    /// 工作树列表（托管 + 手工非托管）。
    Worktrees(Vec<WorktreeView>),
    /// 本地分支列表。
    Branches(Vec<GitBranchView>),
    /// 已切换本地分支。
    BranchCheckedOut {
        /// 切换后的分支名。
        branch: String,
    },
    /// 已创建托管 worktree。
    WorktreeCreated(WorktreeView),
    /// 已绑定托管 worktree。
    WorktreeBound(WorktreeView),
    /// 已解绑当前会话 worktree。
    WorktreeUnbound {
        /// 是否实际解绑了既有绑定。
        unbound: bool,
    },
    /// 已移除托管 worktree。
    WorktreeRemoved,
    /// 单行归属信息（未追踪/未提交行返回 `None`）。
    BlameLine(Option<GitBlameInfo>),
}
