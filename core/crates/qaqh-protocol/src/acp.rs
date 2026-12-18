//! 外部 ACP Agent 能力驱动的会话控制视图（`modes` / `config_options`）。
//!
//! 全部为强类型纯 Rust DTO，不带 JSON 逃逸口与别名属性（宪法第 6 条）。

use serde::{Deserialize, Serialize};

/// ACP 会话模式选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpModeOptionView {
    /// 模式标识。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 说明文案。
    pub description: Option<String>,
}

/// ACP 会话模式状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpModeStateView {
    /// 当前模式 id。
    pub current_mode_id: String,
    /// 可用模式列表。
    pub available_modes: Vec<AcpModeOptionView>,
}

/// ACP 会话配置项类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpOptionCategory {
    /// 模式。
    Mode,
    /// 模型。
    Model,
    /// 思考深度。
    ThoughtLevel,
    /// 其他/未知类别。
    Other,
}

/// 下拉选择项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSelectChoiceView {
    /// 选项值。
    pub value: String,
    /// 展示名称。
    pub name: String,
    /// 说明文案。
    pub description: Option<String>,
    /// 所属分组名（若有）。
    pub group: Option<String>,
}

/// ACP 配置项控件形态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpOptionKindView {
    /// 下拉单选。
    Select {
        /// 当前选中值。
        current_value: String,
        /// 候选项。
        options: Vec<AcpSelectChoiceView>,
    },
    /// 布尔开关。
    Boolean {
        /// 当前值。
        current_value: bool,
    },
}

/// 单个 ACP 会话配置项视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfigOptionView {
    /// 配置项 id。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 说明文案。
    pub description: Option<String>,
    /// 类别。
    pub category: AcpOptionCategory,
    /// 控件形态与当前值。
    pub kind: AcpOptionKindView,
}

/// ACP 会话可动态调整选项全量视图。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSessionOptionsView {
    /// 模式状态（Agent 未暴露时为 `None`）。
    pub modes: Option<AcpModeStateView>,
    /// 配置项列表（空表示 Agent 未暴露动态选项）。
    pub config_options: Vec<AcpConfigOptionView>,
}

/// 设置 ACP 配置项时提交的值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpConfigValue {
    /// 选择值（`ValueId`）。
    Select(String),
    /// 布尔值。
    Boolean(bool),
}

impl AcpSessionOptionsView {
    /// 是否没有任何可选控件。
    pub fn is_empty(&self) -> bool {
        self.modes.is_none() && self.config_options.is_empty()
    }
}
