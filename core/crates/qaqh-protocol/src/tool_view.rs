//! 强类型工具产出视图与脱敏错误卡（`v4.10` P5-0 冻结，spec §1.2）。
//!
//! 对齐 `qaqh-tool-core::v2` 投影面（`ContentRef2` → [`crate::ContentRef`]
//! 同构直换）：前端自 v4.10 起消费结构化视图，不再解析工具文本。本模块是
//! [`crate::stream`] 的兄弟模块；`stream` 对其做薄 re-export 以保持
//! `crate::stream::ToolArtifactView` 的下游导入路径不变。

use crate::{ContentRef, TodoItemView};
use serde::{Deserialize, Serialize};

/// 文件变更操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolFileOp {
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
}

/// 单条搜索命中视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSearchHitView {
    /// 命中文件路径。
    pub path: String,
    /// 行号（流式来源可能未知）。
    pub line: Option<u64>,
    /// 命中行摘录。
    pub excerpt: String,
}

/// 子代理工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolSubagentOpKind {
    /// 派生子代理。
    Spawned,
    /// 向子代理发消息。
    Messaged,
    /// 等待子代理。
    Waited,
    /// 列举子代理。
    Listed,
    /// 中断子代理。
    Interrupted,
}

/// 共享任务板工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolTaskBoardOpKind {
    /// 创建任务。
    Created,
    /// 认领任务。
    Claimed,
    /// 更新任务。
    Updated,
    /// 关闭任务。
    Closed,
    /// 列举任务。
    Listed,
}

/// Worktree 工具动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolWorktreeOpKind {
    /// 列举 worktree。
    Listed,
    /// 创建 worktree。
    Created,
    /// 绑定 worktree。
    Bound,
    /// 解绑 worktree。
    Unbound,
    /// 删除 worktree。
    Removed,
}

/// MCP 单工具描述视图（与 `qaqh-tool-core::v2::McpToolInfo` 同型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolView {
    /// 工具名。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 紧凑参数规则摘要（上游未提供时 `None`）。
    pub params: Option<String>,
}

/// MCP 服务目录视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerView {
    /// 服务名。
    pub server: String,
    /// 该服务的工具清单。
    pub tools: Vec<McpToolView>,
}

/// 内置与外部工具产出的强类型视图（对齐 `qaqh-tool-core::v2::V3ToolView`，
/// `ContentRef2` → [`crate::ContentRef`] 同构直换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolArtifactView {
    /// 文件读取。
    FileRead {
        /// 文件路径。
        path: String,
        /// 全文引用（小内容内联，大内容外置）。
        content: ContentRef,
        /// 行数（未知为 `None`）。
        line_count: Option<u64>,
    },
    /// 文件变更。
    FileMutation {
        /// 文件路径。
        path: String,
        /// 变更操作。
        op: ToolFileOp,
        /// 新增行数。
        lines_added: u64,
        /// 删除行数。
        lines_removed: u64,
        /// unified diff 引用。
        diff: ContentRef,
    },
    /// 图片产物。
    ImageArtifact {
        /// 产出来源工具。
        source: String,
        /// MIME 类型。
        mime: String,
        /// 图片字节引用（裸字节走 blob 通道）。
        image: ContentRef,
    },
    /// 搜索命中。
    SearchHits {
        /// 查询串。
        query: String,
        /// 搜索根目录或目标文件（未指定为 `None`）。
        scope_path: Option<String>,
        /// 文件过滤 glob（如 `*.rs`；未指定为 `None`）。
        glob: Option<String>,
        /// 命中上下文行数（未指定为 `None`）。
        context_lines: Option<u32>,
        /// 是否为仅返回文件路径模式。
        files_only: bool,
        /// 命中明细。
        hits: Vec<ToolSearchHitView>,
        /// 权威总命中数（截断时大于 `hits.len()`）。
        total_matches: Option<u64>,
        /// 权威命中文件数（截断且未知总文件数时为 `None`）。
        file_count: Option<u64>,
        /// 扫描过的可见文件数（区分“无匹配”与“被过滤筛空”）。
        files_scanned: Option<u64>,
        /// 通过过滤实际搜索的文件数。
        files_searched: Option<u64>,
        /// 是否因预算/上限截断。
        truncated: bool,
    },
    /// 执行会话输出。
    ExecOutput {
        /// 退出码（运行中/未知为 `None`）。
        exit_code: Option<i32>,
        /// 输出内容引用。
        output: ContentRef,
        /// 关联执行会话 id（yielded 调用携带）。
        exec_session_id: Option<String>,
        /// 是否已把控制权交还模型（长驻命令 yielded）。
        yielded: bool,
        /// 权威输出行数（截断或未知为 `None`）。
        line_count: Option<u64>,
        /// 权威输出总字节数（含被省略字节；未知为 `None`）。
        output_bytes: Option<u64>,
    },
    /// 子代理操作。
    SubagentOp {
        /// 动作类型。
        op: ToolSubagentOpKind,
        /// 目标子会话 id。
        session_id: String,
        /// 子代理名称。
        name: Option<String>,
        /// 动作摘要。
        summary: String,
        /// 派生/投递的任务文本（仅 Spawned/Messaged 携带）。
        task_text: Option<String>,
    },
    /// 共享任务板操作。
    TaskBoardOp {
        /// 动作类型。
        op: ToolTaskBoardOpKind,
        /// 任务 id。
        task_id: String,
        /// 动作摘要。
        summary: String,
    },
    /// Worktree 操作。
    WorktreeOp {
        /// 动作类型。
        op: ToolWorktreeOpKind,
        /// worktree id。
        worktree_id: Option<String>,
        /// 分支名。
        branch: Option<String>,
        /// 动作摘要。
        summary: String,
    },
    /// 目标状态变更。
    GoalState {
        /// 目标状态。
        status: String,
        /// 摘要。
        summary: String,
    },
    /// todo 清单权威快照。
    TodoSnapshot {
        /// 有序条目。
        items: Vec<TodoItemView>,
    },
    /// Ask 卡片。
    AskCard {
        /// 问题数量。
        question_count: u32,
        /// 文档预览。
        document_preview: String,
    },
    /// Web 文档抓取。
    WebDocument {
        /// 来源 URL。
        url: String,
        /// 内容引用。
        content: ContentRef,
    },
    /// 技能清单。
    SkillListing {
        /// 技能名。
        names: Vec<String>,
        /// 资源清单。
        resources: Vec<String>,
        /// 目录条目。
        entries: Vec<String>,
    },
    /// A2UI Surface 挂载摘要（强类型，代替旧 HTML `VisualizationAck`）。
    SurfaceAck {
        /// Surface 标识。
        surface_id: String,
        /// 当前修订号。
        revision: u64,
    },
    /// MCP 服务目录。
    McpCatalog {
        /// 服务清单。
        servers: Vec<McpServerView>,
    },
    /// 控制/管理类工具回执。
    ControlAck {
        /// 工具名。
        tool: String,
        /// 回执消息。
        message: String,
    },
    /// 多语言项目探索图谱（双投影：模型面走紧凑文本，前端只收结构化 Top 摘要）。
    ExploreMap {
        /// 探索根展示路径。
        root: String,
        /// 可选聚焦关键词。
        query: Option<String>,
        /// 扫描到的文件数。
        files_scanned: u32,
        /// 执行 AST/结构解析的文件数。
        files_parsed: u32,
        /// 扫描总字节数。
        total_bytes: u64,
        /// 是否因预算或文件数上限截断。
        truncated: bool,
        /// 语言分布。
        languages: Vec<ExploreLangCountView>,
        /// 根/关键 manifest 摘要（有限 Top 条目）。
        manifests: Vec<ExploreEntryView>,
        /// 热点源码文件（有限 Top 条目）。
        hotspots: Vec<ExploreEntryView>,
    },
    /// 外部（MCP）工具产出。
    External {
        /// 服务名。
        server: String,
        /// 工具名。
        tool: String,
        /// 载荷引用。
        payload: ContentRef,
        /// 预览摘要。
        preview: String,
    },
}

/// 探索图谱里的单语言文件计数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreLangCountView {
    /// 语言标签（如 `Rust` / `TS` / `Kotlin`）。
    pub label: String,
    /// 文件数量。
    pub count: u32,
}

/// 探索图谱里的单条热点或 manifest 条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreEntryView {
    /// 相对工作区/探索根路径。
    pub path: String,
    /// 行数（manifest 条目为 `0`）。
    pub lines: u32,
    /// import 引用计数（manifest 条目为 `0`）。
    pub refs: u32,
    /// 紧凑摘要或代表性导出符号列表。
    pub summary: String,
}

/// 面向前端的脱敏工具失败卡片（物理无 `internal_cause_chain`，
/// 底层 Error 链/errno/宿主细节不出内核）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFailureView {
    /// 失败阶段（稳定 snake_case，如 `policy`）。
    pub stage: String,
    /// 稳定机器码。
    pub code: String,
    /// 是否值得重试。
    pub retryable: bool,
    /// 脱敏摘要。
    pub summary: String,
    /// 面向恢复的提示。
    pub recovery_hint: Option<String>,
}
