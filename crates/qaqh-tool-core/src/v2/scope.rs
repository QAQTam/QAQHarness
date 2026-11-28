//! 三态 `ResourceScope`（ADR-0049 §决策四·7）：工具从强类型参数声明资源边界。
//!
//! - [`ResourceScope::None`]：纯内存/只读元工具；
//! - [`ResourceScope::Declared`]：静态精确可知（`ReadPath`/`WritePath`/
//!   `DeletePath`/`NetworkHost`），统一驱动安全围栏、审批卡、写冲突检测与
//!   审计前后哈希；
//! - [`ResourceScope::Opaque`]：类型系统强制独占调度 + OS 沙箱/审批围栏 +
//!   审计显式标 `Opaque`，编译期杜绝把未知副作用误当无副作用。

use serde::{Deserialize, Serialize};

/// 静态可知的单项资源访问。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceAccess {
    /// 读取路径（审计记 pre-hash）。
    ReadPath { path: String },
    /// 写入路径（审计记 pre/post-hash）。
    WritePath { path: String },
    /// 删除路径（审计记 pre-hash）。
    DeletePath { path: String },
    /// 出网目标主机。
    NetworkHost { host: String },
}

impl ResourceAccess {
    /// 资源主键（路径或主机名）。
    pub fn key(&self) -> &str {
        match self {
            Self::ReadPath { path } => path,
            Self::WritePath { path } => path,
            Self::DeletePath { path } => path,
            Self::NetworkHost { host } => host,
        }
    }
}

/// 不可静态解析的副作用边界（诚实标注，绝不伪装成 `Declared`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpaqueBoundary {
    /// OS 进程执行（变量展开/管道/子脚本注定静态解析不完备）。
    WorkspaceExec { workdir: String },
    /// 外部 MCP Server 调用。
    ExternalMcp { server: String },
    /// 脚本内程序化子调用（Code Mode v2 `FunctionBody`）。
    ProgrammaticSubcalls,
}

/// 三态资源边界。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceScope {
    /// 纯内存/只读元工具（skill_list/tool_search/todo 等）。
    None,
    /// 静态精确可知的资源集合。
    Declared(Vec<ResourceAccess>),
    /// 不可静态解析副作用：强制独占调度。
    Opaque(OpaqueBoundary),
}

impl ResourceScope {
    /// 调度器强制档位：`Opaque` 恒独占（`Concurrency::Exclusive`）。
    pub fn requires_exclusive(&self) -> bool {
        matches!(self, Self::Opaque(_))
    }

    /// 展开的静态资源视图（`Opaque` 为空——副作用不可枚举，审计面另行标注）。
    pub fn declared(&self) -> &[ResourceAccess] {
        match self {
            Self::Declared(items) => items,
            _ => &[],
        }
    }
}
