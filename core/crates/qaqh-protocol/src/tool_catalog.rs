//! 只读工具目录（[`ToolCatalog`]）与工具元数据词汇。
//!
//! 目录是**后端权威快照**：前端只做薄投影，不拼装、不猜隐式约定
//! （`ADR-0042` 铁律"开箱即渲染"）。每个条目自述分组、风险级别、能力约束、
//! 来源与可用性——被禁用的工具**带原因**而不是从列表里消失，前端才能解释"为什么没有"。

use serde::{Deserialize, Serialize};

use crate::tool_mode::ToolMode;

/// 动态参数的原始文本（零 JSON 依赖的唯一逃生口）。
///
/// 本类型**只做透明传递**：协议层不解析、不校验、不重排其中的文本，解析责任在
/// 工具实现侧。线缆上它就是一段 `String`，因此 `postcard` 位置编码不受内部结构影响。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JsonText(String);

impl JsonText {
    /// 包装一段原始文本。
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// 读取原始文本。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 工具的功能分组（前端折叠面板与权限分组用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGroup {
    /// 只读检索类（读文件、搜索、列目录）。
    Read,
    /// 写入类（改文件、改配置、写 blob）。
    Write,
    /// 命令执行类（PTY / 后台进程）。
    Exec,
    /// 网络类（抓取、搜索、远端 MCP）。
    Net,
}

/// 工具的风险级别（审批策略与 UI 警示色的依据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRiskLevel {
    /// 只读，无副作用。
    ReadOnly,
    /// 有可回滚副作用。
    Write,
    /// 破坏性副作用（删除、覆盖、强制推送）。
    Destructive,
    /// 管理面动作（权限、账号、守护进程）。
    Administrative,
}

/// 工具的并发许可级别（批次调度器据此决定能否同批并行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolConcurrency {
    /// 可与其他工具同批并行。
    Parallel,
    /// 必须与同批其他工具串行。
    Serial,
    /// 独占整批（不得与任何工具同批）。
    Exclusive,
}

/// 工具的能力约束矩阵（前端据此决定控件形态，调度器据此决定批次策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCapabilityConstraints {
    /// 并发许可级别。
    pub concurrency: ToolConcurrency,
    /// 是否产出流式增量。
    pub streaming: bool,
    /// 是否幂等（重放安全）。
    pub idempotent: bool,
    /// 是否绑定工作区根（越界即拒）。
    pub workspace_bound: bool,
    /// 是否需要用户交互（审批 / 提问）。
    pub interactive: bool,
    /// 是否可能产出图像。
    pub image_output: bool,
}

/// 工具来源（内置 / 动态 MCP / 动态扩展）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOrigin {
    /// 编译进二进制的内置工具。
    Builtin,
    /// 由某个 MCP 服务动态提供的工具。
    DynamicMcp {
        /// 提供方 MCP 服务名。
        server: String,
    },
    /// 由扩展机制动态注册的工具。
    DynamicExtension {
        /// 扩展 id。
        id: String,
    },
}

/// 工具可用性（不可用时**必须带原因**，Fail-Closed 而非静默隐藏）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAvailability {
    /// 当前可用。
    Available,
    /// 当前不可用，附禁用原因。
    Unavailable {
        /// 禁用原因。
        reason: ToolUnavailableReason,
    },
}

/// 工具被禁用的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolUnavailableReason {
    /// 当前模型不支持工具调用。
    ModelLacksToolCalls,
    /// 当前模型不支持图像输入。
    ModelLacksImageInput,
    /// 被工具模式（[`ToolMode`]）排除。
    ExcludedByToolMode,
    /// 被全局上限排除（如并发/配额）。
    ExcludedByGlobalCeiling,
}

/// 工具的语义图标槽位（前端直接映射到图标库，不按工具名猜测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolIcon {
    /// 可视化 / A2UI / 生成式卡片。
    Sparkles,
    /// 用户问答 / 交互确认。
    MessageSquare,
    /// 删除 / 移入回收站。
    Trash,
    /// 命令执行 / 终端会话。
    Terminal,
    /// 文件编辑 / 写入 / 补丁。
    Edit,
    /// 文件读取 / 目录浏览。
    FolderOpen,
    /// 内容检索 / 文件查找。
    Search,
    /// 待办 / 目标 / 任务清单。
    ListChecks,
    /// Git / 分支 / 工作树。
    GitBranch,
    /// MCP / 外部扩展工具。
    Blocks,
    /// 控制面 / 工具搜索 / 设置。
    Sliders,
    /// 网络搜索 / 网页抓取。
    Globe,
    /// 多智能体 / 队友协同。
    Users,
    /// 图像读取 / 视觉输入。
    Image,
    /// 通用工具兜底。
    Wrench,
}

/// 工具目录中的单条工具描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCatalogEntry {
    /// 工具名（线缆与工具调用里的唯一标识）。
    pub name: String,
    /// 功能分组。
    pub group: ToolGroup,
    /// 一句话说明（前端列表与模型提示共用）。
    pub summary: String,
    /// 风险级别。
    pub risk: ToolRiskLevel,
    /// 语义图标槽位。
    pub icon: ToolIcon,
    /// 执行中的短标签（如 `"翻阅文件"`）。
    pub label_active: String,
    /// 完成后的短标签（如 `"已读取文件"`）。
    pub label_done: String,
    /// 能力约束矩阵。
    pub constraints: ToolCapabilityConstraints,
    /// 来源。
    pub origin: ToolOrigin,
    /// 可用性。
    pub availability: ToolAvailability,
}

impl ToolCatalogEntry {
    /// 是否当前可用。
    pub fn is_available(&self) -> bool {
        matches!(self.availability, ToolAvailability::Available)
    }

    /// 不可用原因（可用时为 `None`）。
    pub fn unavailable_reason(&self) -> Option<ToolUnavailableReason> {
        match &self.availability {
            ToolAvailability::Available => None,
            ToolAvailability::Unavailable { reason } => Some(*reason),
        }
    }

    /// 是否为动态来源（非内置）工具。
    pub fn is_dynamic(&self) -> bool {
        !matches!(self.origin, ToolOrigin::Builtin)
    }
}

/// 后端权威工具目录快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCatalog {
    /// 快照生成时的工具模式。
    pub mode: ToolMode,
    /// 全部工具条目（**含被禁用项**，禁用项带原因）。
    pub entries: Vec<ToolCatalogEntry>,
}

impl ToolCatalog {
    /// 以模式与条目构造目录。
    pub fn new(mode: ToolMode, entries: Vec<ToolCatalogEntry>) -> Self {
        Self { mode, entries }
    }

    /// 遍历可用工具。
    pub fn available(&self) -> impl Iterator<Item = &ToolCatalogEntry> {
        self.entries.iter().filter(|entry| entry.is_available())
    }

    /// 遍历被禁用的工具。
    pub fn unavailable(&self) -> impl Iterator<Item = &ToolCatalogEntry> {
        self.entries.iter().filter(|entry| !entry.is_available())
    }

    /// 按工具名查找条目。
    pub fn entry(&self, name: &str) -> Option<&ToolCatalogEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// 条目总数（含被禁用项）。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 目录是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, availability: ToolAvailability) -> ToolCatalogEntry {
        ToolCatalogEntry {
            name: name.to_string(),
            group: ToolGroup::Read,
            summary: "读取文件".into(),
            risk: ToolRiskLevel::ReadOnly,
            icon: ToolIcon::FolderOpen,
            label_active: "翻阅文件".into(),
            label_done: "已读取文件".into(),
            constraints: ToolCapabilityConstraints {
                concurrency: ToolConcurrency::Parallel,
                streaming: false,
                idempotent: true,
                workspace_bound: true,
                interactive: false,
                image_output: false,
            },
            origin: ToolOrigin::Builtin,
            availability,
        }
    }

    #[test]
    fn availability_is_fail_closed_and_carries_a_reason() {
        let available = entry("read", ToolAvailability::Available);
        assert!(available.is_available());
        assert_eq!(available.unavailable_reason(), None);

        let denied = entry(
            "read_image",
            ToolAvailability::Unavailable {
                reason: ToolUnavailableReason::ModelLacksImageInput,
            },
        );
        assert!(!denied.is_available());
        assert_eq!(
            denied.unavailable_reason(),
            Some(ToolUnavailableReason::ModelLacksImageInput)
        );
    }

    #[test]
    fn dynamic_origins_are_distinguishable() {
        assert!(!entry("read", ToolAvailability::Available).is_dynamic());
        let mcp = ToolCatalogEntry {
            origin: ToolOrigin::DynamicMcp {
                server: "fs".into(),
            },
            ..entry("mcp__fs__read_file", ToolAvailability::Available)
        };
        assert!(mcp.is_dynamic());
        assert_eq!(mcp.origin, ToolOrigin::DynamicMcp { server: "fs".into() });
    }

    #[test]
    fn catalog_filters_split_available_and_blocked() {
        let catalog = ToolCatalog::new(
            ToolMode::Core,
            vec![
                entry("exec_command", ToolAvailability::Available),
                entry(
                    "read_image",
                    ToolAvailability::Unavailable {
                        reason: ToolUnavailableReason::ExcludedByToolMode,
                    },
                ),
            ],
        );
        assert_eq!(catalog.len(), 2);
        assert_eq!(
            catalog.available().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["exec_command"]
        );
        assert_eq!(
            catalog
                .unavailable()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["read_image"]
        );
        assert_eq!(catalog.entry("exec_command").map(|e| e.group), Some(ToolGroup::Read));
        assert!(catalog.entry("nope").is_none());
    }

    #[test]
    fn json_text_is_opaque_transport_only() {
        let text = JsonText::new("{\"a\":1}");
        assert_eq!(text.as_str(), "{\"a\":1}");
        assert_eq!(text, JsonText::new("{\"a\":1}"));
    }
}