//! `/gitx` wire 词表（v4.10 P5-1 依赖清零： ringing 契约 gitx 面的本地化）。
//!
//! wire schema `qaqh.ringing.gitx/v1`（判别惯例对齐 `TEAM_SCHEMA`）。字段风格
//! 与 ringing 契约一致（snake_case、无 rename_all）——与 `qaqh-profile` wire DTO 层的
//! camelCase K2 域是不同域，不混用。
//!
//! 分工：最小消费面 `GitSnapshot` / `GitFileStatus` 改由 `qaqh-core-vocab`
//! 提供（crate 根 re-export 保持 `qaqh_gitx::` 导入路径）；其余 vocab 没有
//! 的 wire 类型在这里保持**同名字段兼容**的本地定义，并从 crate 根
//! re-export——下游（qaqh-runtime service 面、qaqh-daemon v3_bridge）的
//! import 路径与字段形状不变。`JsonSchema` 派生面与原契约一致（worktree_*
//! 工具 Output 的 schema 从这些类型派生）；唯一例外 [`GitStatusSnapshot`]：
//! 其 `files` 元素是 vocab `GitFileStatus`（词表未派生 schemars），该类型
//! 只走 wire JSON、不进工具 schema 面。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `/gitx` 面 schema 判别值（契约锁定：客户端按字面量校验）。
pub const GITX_SCHEMA: &str = "qaqh.ringing.gitx/v1";

/// 一条 managed worktree 的读模型（`worktree.list` 条目）。
///
/// `missing_dir` 对齐 `WorkspaceEntry` 惯例：注册表里登记了但盘上已不在
/// （手工删除/清理工具扫掉），前端应展示为失效态并引导 prune。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeView {
    pub schema: String,
    pub id: String,
    /// 完整 branch 名（不含 `refs/heads/` 前缀）。
    pub branch: String,
    /// 目录派生名（不含 hash 后缀）；目录名 = `{slug}-{hash4}`。
    pub slug: String,
    /// worktree 绝对路径。
    pub path: String,
    /// 源工作区根（`.qaqh` 工件锚点，ADR-0041 决策 3 双锚点）。
    pub source_root: String,
    pub head_sha: String,
    /// 占用会话；`None` = 空闲可绑定。
    pub owner_session_id: Option<String>,
    pub created_at_ms: i64,
    pub missing_dir: bool,
}

/// `gitx.status` 读模型：源工作区的完整 git 状态（桌面壳消费面）。
///
/// 与模型侧 `qaqh_core_vocab::GitSnapshot` 分层：逐文件/同步态/未推送只进
/// 前端,不进模型上下文。dirty 语义 = `files` 非空（porcelain 含未跟踪）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatusSnapshot {
    pub schema: String,
    pub source_root: String,
    /// `None` = detached HEAD 或无提交。
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub detached: bool,
    /// 上游分支名;`None` = 没有跟踪,无从比较。
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// porcelain v2 逐文件 XY 双码(index=暂存态,worktree=工作区态,"?"=未跟踪)。
    pub files: Vec<qaqh_core_vocab::GitFileStatus>,
    /// 上游存在且 ahead>0 时的未推送提交(最新在前,上限 50)。
    pub unpushed: Vec<GitUnpushedCommit>,
}

/// 一条未推送提交(`%h%x09%s`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitUnpushedCommit {
    pub hash: String,
    pub subject: String,
}

/// `worktree.create` 参数。`branch_name` 必须是不存在的新分支（服务端经
/// `git check-ref-format --branch` 校验并以 `-b` 创建）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeCreateParams {
    pub branch_name: String,
    /// 新分支的基线 commit-ish；`None` = HEAD。
    pub base_ref: Option<String>,
    /// true = 创建后当前会话立即绑定（模型自用场景）；false = 只建不绑，
    /// 留给用户/编排方把 worktree 分配给其他会话。
    pub attach: bool,
}

/// 绑定结果读模型：双锚点（worktree 代码路径 ↔ source_root 工件锚点）。
/// 绑定后模型环境块的 workspace 行 = `worktree_root`；`.qaqh` 工件继续落在
/// `source_root`（ADR-0041 决策 3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeBindingView {
    pub worktree_root: String,
    pub source_root: String,
    pub branch: String,
    pub head_sha: String,
    pub owner_session_id: String,
}

/// `gitx.worktree_list` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitxWorktreeListResult {
    /// 注册表登记的 managed worktree（含 `missing_dir` 失效态）。
    pub worktrees: Vec<WorktreeView>,
    /// 发现式枚举出的 unmanaged linked worktree 路径（手工 `git worktree add`
    /// 等绕过工具的产物，按 ADR-0041 决策 6 不享受自动放行）。
    pub unmanaged_paths: Vec<String>,
}

/// `gitx.worktree_create` 结果。`attach = true` 时 `binding` 必有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitxWorktreeCreateResult {
    pub worktree: WorktreeView,
    pub binding: Option<WorktreeBindingView>,
}

/// `gitx.worktree_remove` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitxWorktreeRemoveResult {
    pub removed: bool,
}

/// `gitx.worktree_unbind` 结果。`unbound = false` = 会话本无绑定（幂等成功）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitxWorktreeUnbindResult {
    pub unbound: bool,
}
