//! Workspace 域强类型 RPC（会话工作区分组、创建、重命名、删除、归属迁移与异步仓库克隆）。

use crate::gitx::{GitAuthGrantChallenge, GitAuthGrantMode};
use crate::{SessionId, WorkspaceId};
use serde::{Deserialize, Serialize};

/// 工作区分组条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    /// 工作区 id。
    pub id: WorkspaceId,
    /// 工作区磁盘路径。
    pub path: String,
    /// 展示标题。
    pub title: String,
    /// 侧栏排序权值。
    pub order: u32,
    /// 归属于该工作区的会话 id 列表。
    pub session_ids: Vec<SessionId>,
    /// 磁盘目录当前是否缺失。
    pub missing_dir: bool,
}

/// 异步仓库克隆任务状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceCloneState {
    /// 任务已入队，正在准备临时目录与远端连接。
    Starting,
    /// 正在接收远端对象（按 ≤ 2 Hz 合并节流推送）。
    Receiving {
        /// 当前阶段百分比（0..=100；未知时为 `None`）。
        percent: Option<u8>,
        /// 当前阶段简要说明（例如 `"Receiving objects"`）。
        stage: String,
    },
    /// 克隆已完成，正在原子落盘并注册工作区。
    Registering,
    /// 克隆与工作区注册均已完成。
    Succeeded {
        /// 新建或复用的工作区条目。
        workspace: WorkspaceEntry,
    },
    /// 克隆失败（临时目录已清理）。
    Failed {
        /// 脱敏后的失败原因。
        message: String,
        /// 是否可重试。
        retryable: bool,
    },
    /// 任务已取消（临时目录已清理）。
    Cancelled,
}

/// 单条异步仓库克隆任务视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCloneView {
    /// 克隆任务 id。
    pub clone_id: String,
    /// 脱敏后的远端仓库 URL（无 userinfo / token）。
    pub url: String,
    /// 目标工作区绝对路径。
    pub target_dir: String,
    /// 当前状态。
    pub state: WorkspaceCloneState,
    /// 最近更新时间（Unix 毫秒）。
    pub updated_at_ms: u64,
}

/// Workspace 域请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceRequest {
    /// 列出全部工作区。
    List,
    /// 注册/新建工作区。
    Create {
        /// 目标路径。
        path: String,
    },
    /// 重命名工作区。
    Rename {
        /// 工作区 id。
        workspace_id: WorkspaceId,
        /// 新标题。
        title: String,
    },
    /// 删除工作区（会话迁出行为由服务端控制）。
    Delete {
        /// 工作区 id。
        workspace_id: WorkspaceId,
    },
    /// 把指定会话移入目标工作区。
    MoveSession {
        /// 会话 id。
        session_id: SessionId,
        /// 目标工作区 id。
        workspace_id: WorkspaceId,
    },
    /// 异步克隆远端 Git 仓库并注册为工作区（鉴权前置，未授权返回 `AuthGrantRequired`）。
    Clone {
        /// 远端仓库 URL（HTTPS 或 SSH）。
        url: String,
        /// 目标工作区目录路径。
        target_dir: String,
        /// 可选检出分支（`None` = 远端默认分支）。
        branch: Option<String>,
        /// 可选浅克隆深度（`None` = 完整克隆）。
        depth: Option<u32>,
        /// Git ↔ Forge 凭据授权模式。
        grant: GitAuthGrantMode,
    },
    /// 请求取消运行中的克隆任务。
    CancelClone {
        /// 克隆任务 id。
        clone_id: String,
    },
    /// 查询当前守护进程记录的克隆任务列表。
    ListClones,
}

/// Workspace 域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceResponse {
    /// 工作区列表。
    List(Vec<WorkspaceEntry>),
    /// 已新建的工作区条目。
    Created(WorkspaceEntry),
    /// 变更受理。
    Ack,
    /// 需要用户确认 Git ↔ Forge 凭据连接授权（未创建目录或启动子进程）。
    AuthGrantRequired(GitAuthGrantChallenge),
    /// 异步克隆任务已启动。
    CloneStarted {
        /// 克隆任务 id。
        clone_id: String,
        /// 目标工作区绝对路径。
        target_dir: String,
    },
    /// 当前克隆任务视图列表。
    Clones(Vec<WorkspaceCloneView>),
    /// 取消请求回执。
    CloneCancelAck {
        /// 是否命中并标记取消了运行中的任务。
        cancelled: bool,
    },
}
