//! Gitx 域线缆契约（`ADR-0041` / `ADR-0099` / `ADR-0101`）。

use serde::{Deserialize, Serialize};

use crate::{ContentRef, GitFileStatus, SessionId};

/// Gitx 域请求（工作区 Git 状态、暂存、分支切换、worktree 与远端同步）。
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
    /// 全量提交（`git add --all` + `git commit`）。
    Commit {
        /// 会话 id。
        session_id: SessionId,
        /// 提交信息。
        message: String,
    },
    /// 暂存指定相对路径。
    Stage {
        /// 会话 id。
        session_id: SessionId,
        /// 非空相对路径列表。
        paths: Vec<String>,
    },
    /// 取消暂存指定相对路径。
    Unstage {
        /// 会话 id。
        session_id: SessionId,
        /// 非空相对路径列表。
        paths: Vec<String>,
    },
    /// 仅提交当前已暂存内容（空暂存区拒绝）。
    CommitStaged {
        /// 会话 id。
        session_id: SessionId,
        /// 提交信息。
        message: String,
    },
    /// 列出远端配置（已剥离 userinfo / token）。
    Remotes {
        /// 会话 id。
        session_id: SessionId,
    },
    /// 从远端抓取引用（允许回合运行中触发）。
    Fetch {
        /// 会话 id。
        session_id: SessionId,
        /// 远端名称（`None` = 跟踪远端 → `origin`）。
        remote: Option<String>,
        /// 是否修剪已删除的远端引用。
        prune: bool,
        /// 凭据授权模式。
        grant: GitAuthGrantMode,
    },
    /// 拉取并更新当前分支（默认 `--ff-only`，仅显式 `rebase = true` 走 `--rebase`）。
    Pull {
        /// 会话 id。
        session_id: SessionId,
        /// 远端名称（`None` = 跟踪远端 → `origin`）。
        remote: Option<String>,
        /// 远端分支名（`None` = 当前分支或上游分支）。
        branch: Option<String>,
        /// 是否使用 `--rebase`；`false` 强制 `--ff-only`。
        rebase: bool,
        /// 凭据授权模式。
        grant: GitAuthGrantMode,
    },
    /// 推送当前分支到远端（禁止裸 `--force`，允许回合运行中触发）。
    Push {
        /// 会话 id。
        session_id: SessionId,
        /// 远端名称（`None` = 跟踪远端 → `origin`）。
        remote: Option<String>,
        /// 本地分支名（`None` = 当前分支）。
        branch: Option<String>,
        /// 是否同时设置上游跟踪（`-u`）。
        set_upstream: bool,
        /// 是否使用 `--force-with-lease`。
        force_with_lease: bool,
        /// 凭据授权模式。
        grant: GitAuthGrantMode,
    },
    /// 查询持久化 Git ↔ Forge 授权记录。
    AuthGrants,
    /// 新增或更新持久化 Git ↔ Forge 授权/拒绝记录。
    SetAuthGrant {
        /// 授权作用域（仓库级或 host 级）。
        scope: GitAuthGrantScope,
        /// 提供方标识（例如 `"GitHub"`）。
        provider: String,
        /// `true` = 始终允许，`false` = 记住拒绝。
        allow: bool,
    },
    /// 撤销指定作用域的持久化授权记录。
    RevokeAuthGrant {
        /// 授权作用域。
        scope: GitAuthGrantScope,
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
            | Self::Remotes { .. }
            | Self::AuthGrants
            | Self::Worktrees { .. }
            | Self::Branches { .. }
            | Self::BlameLine { .. } => false,
            Self::Commit { .. }
            | Self::Stage { .. }
            | Self::Unstage { .. }
            | Self::CommitStaged { .. }
            | Self::Fetch { .. }
            | Self::Pull { .. }
            | Self::Push { .. }
            | Self::SetAuthGrant { .. }
            | Self::RevokeAuthGrant { .. }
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

/// 远端传输协议类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRemoteTransport {
    /// HTTPS 传输（可按授权注入 OAuth 凭据）。
    Https,
    /// SSH 传输（不注入 HTTPS OAuth token）。
    Ssh,
    /// 其他传输协议（例如本地路径或 `git://`）。
    Other,
}

/// Git 远端视图（URL 已剥离 userinfo / token）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRemoteView {
    /// 远端名称（例如 `"origin"`）。
    pub name: String,
    /// 脱敏后的 fetch URL。
    pub fetch_url: String,
    /// 脱敏后的 push URL。
    pub push_url: String,
    /// 解析出的 host（小写）。
    pub host: Option<String>,
    /// 解析出的 `owner/repo` 标识。
    pub repo_slug: Option<String>,
    /// 传输协议分类。
    pub transport: GitRemoteTransport,
}

/// Git ↔ Forge 授权作用域。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitAuthGrantScope {
    /// 单仓库作用域（优先级高于 `Host`）。
    Repo {
        /// 远端 host（小写）。
        host: String,
        /// 仓库 `owner/repo`。
        slug: String,
    },
    /// 整个 host 作用域。
    Host {
        /// 远端 host（小写）。
        host: String,
    },
}

/// 远端同步请求的凭据授权模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitAuthGrantMode {
    /// 仅使用已有持久化授权；未授权或已记住拒绝则返回 `AuthGrantRequired`。
    UseExisting,
    /// 仅本次调用允许使用对应 host 凭据（不落盘）。
    AllowOnce,
    /// 允许使用并原子持久化该作用域授权。
    AllowAndRemember {
        /// 持久化作用域。
        scope: GitAuthGrantScope,
    },
    /// 显式匿名访问（不注入任何凭据）。
    Anonymous,
}

/// 未授权或拒绝阻断时返回的结构化授权挑战（未执行远端 Git 命令）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAuthGrantChallenge {
    /// 提供方名称（例如 `"GitHub"`）。
    pub provider: String,
    /// 目标远端 host。
    pub host: String,
    /// 解析出的 `owner/repo`。
    pub repo_slug: Option<String>,
    /// 当前已登录账号名（若有）。
    pub login: Option<String>,
    /// 触发动作人类可读说明（例如 `"推送"` / `"拉取"`）。
    pub action_label: String,
    /// 所需权限范围摘要。
    pub scopes: Vec<String>,
    /// 是否为 SSH 远端（为 `true` 时不注入 HTTPS OAuth token）。
    pub is_ssh_remote: bool,
    /// 是否命中了此前持久化的拒绝记录。
    pub denied_remembered: bool,
}

/// 单条持久化 Git ↔ Forge 授权记录视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAuthGrantView {
    /// 提供方名称。
    pub provider: String,
    /// 远端 host。
    pub host: String,
    /// 授权作用域。
    pub scope: GitAuthGrantScope,
    /// 记录创建时的账号名（若有）。
    pub login: Option<String>,
    /// `true` = 允许，`false` = 记住拒绝。
    pub allow: bool,
    /// 最近更新时间（Unix 毫秒）。
    pub updated_at_ms: u64,
}

/// Gitx 域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitxResponse {
    /// 状态。
    Status(GitStatus),
    /// 差异（大差异走引用）。
    Diff(ContentRef),
    /// 提交完成（新提交哈希 hex；`Commit` 与 `CommitStaged` 共用）。
    Committed {
        /// 提交哈希（hex，人类面）。
        commit: String,
    },
    /// 已暂存文件数量。
    Staged {
        /// 暂存路径数量。
        count: u32,
    },
    /// 已取消暂存文件数量。
    Unstaged {
        /// 取消暂存路径数量。
        count: u32,
    },
    /// 远端列表。
    Remotes(Vec<GitRemoteView>),
    /// 抓取完成。
    Fetched {
        /// 远端名称。
        remote: String,
        /// 更新的引用数量。
        updated_refs: u32,
    },
    /// 拉取完成。
    Pulled {
        /// 远端名称。
        remote: String,
        /// 目标分支名。
        branch: String,
        /// 更新后的 HEAD 提交哈希。
        head_sha: String,
        /// 是否为 fast-forward。
        fast_forwarded: bool,
    },
    /// 推送完成。
    Pushed {
        /// 远端名称。
        remote: String,
        /// 分支名。
        branch: String,
        /// 更新后的上游跟踪分支。
        upstream: Option<String>,
        /// 脱敏后的推送摘要。
        summary: String,
    },
    /// 需要用户确认 Git ↔ Forge 凭据连接授权（未执行远端操作）。
    AuthGrantRequired(GitAuthGrantChallenge),
    /// 持久化授权记录列表。
    AuthGrants(Vec<GitAuthGrantView>),
    /// 已更新授权记录。
    AuthGrantUpdated(GitAuthGrantView),
    /// 已撤销授权记录。
    AuthGrantRevoked {
        /// 是否实际移除了既有记录。
        removed: bool,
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
