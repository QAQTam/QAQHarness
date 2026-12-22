//! A2UI v1.0 `model` 模块（`ADR-0070`）。

use crate::a2ui::value::A2uiValue;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// BoundString 枚举。
pub enum BoundString {
    /// Literal 项。
    Literal(String),
    /// Path 项。
    Path(String),
}

impl BoundString {
    /// 函数 literal。
    pub fn literal(value: impl Into<String>) -> Self {
        Self::Literal(value.into())
    }

    /// 函数 path。
    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    /// 函数 binding_path。
    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// BoundBool 枚举。
pub enum BoundBool {
    /// Literal 项。
    Literal(bool),
    /// Path 项。
    Path(String),
}

impl BoundBool {
    /// 函数 literal。
    pub fn literal(value: bool) -> Self {
        Self::Literal(value)
    }

    /// 函数 path。
    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    /// 函数 binding_path。
    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// BoundNumber 枚举。
pub enum BoundNumber {
    /// Literal 项。
    Literal(A2uiNumber),
    /// Path 项。
    Path(String),
}

impl BoundNumber {
    /// 函数 literal。
    pub fn literal(value: f64) -> Self {
        Self::Literal(A2uiNumber::new(value))
    }

    /// 函数 path。
    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    /// 函数 binding_path。
    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// BoundStrings 枚举。
pub enum BoundStrings {
    /// Literal 项。
    Literal(Vec<String>),
    /// Path 项。
    Path(String),
}

impl BoundStrings {
    /// 函数 literal。
    pub fn literal(values: Vec<String>) -> Self {
        Self::Literal(values)
    }

    /// 函数 path。
    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    /// 函数 binding_path。
    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiDirection 枚举。
pub enum A2uiDirection {
    #[default]
    /// Vertical 项。
    Vertical,
    /// Horizontal 项。
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiAlign 枚举。
pub enum A2uiAlign {
    #[default]
    /// Start 项。
    Start,
    /// Center 项。
    Center,
    /// End 项。
    End,
    /// Stretch 项。
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiTextVariant 枚举。
pub enum A2uiTextVariant {
    #[default]
    /// Plain 项。
    Plain,
    /// Heading 项。
    Heading,
    /// Caption 项。
    Caption,
    /// Code 项。
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiTone 枚举。
pub enum A2uiTone {
    #[default]
    /// Neutral 项。
    Neutral,
    /// Accent 项。
    Accent,
    /// Ok 项。
    Ok,
    /// Warn 项。
    Warn,
    /// Bad 项。
    Bad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiButtonVariant 枚举。
pub enum A2uiButtonVariant {
    #[default]
    /// Primary 项。
    Primary,
    /// Secondary 项。
    Secondary,
    /// Ghost 项。
    Ghost,
    /// Danger 项。
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiCallerPolicy 枚举。
pub enum A2uiCallerPolicy {
    /// AgentOnly 项。
    AgentOnly,
    /// RendererOnly 项。
    RendererOnly,
    /// RendererOrAgent 项。
    RendererOrAgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiFunctionDecl 结构体。
pub struct A2uiFunctionDecl {
    /// pub 项。
    pub name: String,
    /// pub 项。
    pub description: String,
    /// pub 项。
    pub allowed_callers: A2uiCallerPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiBoundValue 枚举。
pub enum A2uiBoundValue {
    /// Literal 项。
    Literal(A2uiValue),
    /// Path 项。
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiActionParam 结构体。
pub struct A2uiActionParam {
    /// pub 项。
    pub key: String,
    /// pub 项。
    pub value: A2uiBoundValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiAction 结构体。
pub struct A2uiAction {
    /// pub 项。
    pub name: String,
    /// pub 项。
    pub context: Vec<A2uiActionParam>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiActionTarget 枚举。
pub enum A2uiActionTarget {
    /// LocalRenderer 项。
    LocalRenderer,
    /// AgentSession 项。
    AgentSession,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiActionInvocation 结构体。
pub struct A2uiActionInvocation {
    /// pub 项。
    pub surface_id: String,
    /// pub 项。
    pub component_id: String,
    /// pub 项。
    pub action_name: String,
    /// pub 项。
    pub resolved_context: BTreeMap<String, A2uiValue>,
    /// pub 项。
    pub target: A2uiActionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiTabItem 结构体。
pub struct A2uiTabItem {
    /// pub 项。
    pub id: String,
    /// pub 项。
    pub label: BoundString,
    /// pub 项。
    pub child: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiTableColumn 结构体。
pub struct A2uiTableColumn {
    /// pub 项。
    pub key: String,
    /// pub 项。
    pub header: String,
    /// pub 项。
    pub weight: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiChoiceOption 结构体。
pub struct A2uiChoiceOption {
    /// pub 项。
    pub value: String,
    /// pub 项。
    pub label: String,
    /// pub 项。
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiComponentKind 枚举。
pub enum A2uiComponentKind {
    /// Column 项。
    Column {
        /// children 项。
        children: Vec<String>,
        /// gap 项。
        gap: Option<u16>,
        /// align 项。
        align: Option<A2uiAlign>,
    },
    /// Row 项。
    Row {
        /// children 项。
        children: Vec<String>,
        /// gap 项。
        gap: Option<u16>,
        /// align 项。
        align: Option<A2uiAlign>,
    },
    /// Card 项。
    Card {
        /// title 项。
        title: Option<BoundString>,
        /// subtitle 项。
        subtitle: Option<BoundString>,
        /// child 项。
        child: String,
    },
    /// List 项。
    List {
        /// children 项。
        children: Vec<String>,
        /// direction 项。
        direction: A2uiDirection,
        /// gap 项。
        gap: Option<u16>,
    },
    /// Tabs 项。
    Tabs {
        /// tabs 项。
        tabs: Vec<A2uiTabItem>,
        /// selected_index 项。
        selected_index: Option<String>,
    },
    /// Divider 项。
    Divider {
        /// orientation 项。
        orientation: A2uiDirection,
    },
    /// Text 项。
    Text {
        /// text 项。
        text: BoundString,
        /// variant 项。
        variant: A2uiTextVariant,
    },
    /// Badge 项。
    Badge {
        /// text 项。
        text: BoundString,
        /// tone 项。
        tone: A2uiTone,
    },
    /// Progress 项。
    Progress {
        /// value 项。
        value: BoundNumber,
        /// max 项。
        max: Option<A2uiNumber>,
        /// label 项。
        label: Option<BoundString>,
        /// indeterminate 项。
        indeterminate: bool,
    },
    /// Table 项。
    Table {
        /// columns 项。
        columns: Vec<A2uiTableColumn>,
        /// rows_path 项。
        rows_path: Option<String>,
        /// static_rows 项。
        static_rows: Vec<BTreeMap<String, A2uiValue>>,
    },
    /// Button 项。
    Button {
        /// label 项。
        label: BoundString,
        /// variant 项。
        variant: A2uiButtonVariant,
        /// disabled 项。
        disabled: BoundBool,
        /// action 项。
        action: Option<A2uiAction>,
    },
    /// TextField 项。
    TextField {
        /// value 项。
        value: BoundString,
        /// label 项。
        label: Option<BoundString>,
        /// placeholder 项。
        placeholder: Option<String>,
        /// multiline 项。
        multiline: bool,
        /// disabled 项。
        disabled: BoundBool,
        /// on_submit 项。
        on_submit: Option<A2uiAction>,
    },
    /// CheckBox 项。
    CheckBox {
        /// checked 项。
        checked: BoundBool,
        /// label 项。
        label: BoundString,
        /// disabled 项。
        disabled: BoundBool,
        /// on_change 项。
        on_change: Option<A2uiAction>,
    },
    /// ChoicePicker 项。
    ChoicePicker {
        /// options 项。
        options: Vec<A2uiChoiceOption>,
        /// selected 项。
        selected: BoundStrings,
        /// multiple 项。
        multiple: bool,
        /// label 项。
        label: Option<BoundString>,
        /// disabled 项。
        disabled: BoundBool,
        /// on_change 项。
        on_change: Option<A2uiAction>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiComponent 结构体。
pub struct A2uiComponent {
    /// pub 项。
    pub id: String,
    /// pub 项。
    pub kind: A2uiComponentKind,
}

impl A2uiComponent {
    /// 函数 child_ids。
    pub fn child_ids(&self) -> Vec<&str> {
        match &self.kind {
            A2uiComponentKind::Column { children, .. }
            | A2uiComponentKind::Row { children, .. }
            | A2uiComponentKind::List { children, .. } => {
                children.iter().map(String::as_str).collect()
            }
            A2uiComponentKind::Card { child, .. } => vec![child.as_str()],
            A2uiComponentKind::Tabs { tabs, .. } => {
                tabs.iter().map(|t| t.child.as_str()).collect()
            }
            A2uiComponentKind::Divider { .. }
            | A2uiComponentKind::Text { .. }
            | A2uiComponentKind::Badge { .. }
            | A2uiComponentKind::Progress { .. }
            | A2uiComponentKind::Table { .. }
            | A2uiComponentKind::Button { .. }
            | A2uiComponentKind::TextField { .. }
            | A2uiComponentKind::CheckBox { .. }
            | A2uiComponentKind::ChoicePicker { .. } => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// A2uiSurfaceOp 枚举。
pub enum A2uiSurfaceOp {
    /// CreateSurface 项。
    CreateSurface {
        /// surface_id 项。
        surface_id: String,
        /// catalog_id 项。
        catalog_id: String,
        /// root_id 项。
        root_id: String,
        /// components 项。
        components: Vec<A2uiComponent>,
        /// data_model 项。
        data_model: A2uiValue,
        /// functions 项。
        functions: Vec<A2uiFunctionDecl>,
    },
    /// UpdateComponents 项。
    UpdateComponents {
        /// surface_id 项。
        surface_id: String,
        /// components 项。
        components: Vec<A2uiComponent>,
    },
    /// UpdateDataModel 项。
    UpdateDataModel {
        /// surface_id 项。
        surface_id: String,
        /// path 项。
        path: String,
        /// value 项。
        value: Option<A2uiValue>,
    },
    /// DeleteSurface 项。
    DeleteSurface {
        /// surface_id 项。
        surface_id: String,
    },
    /// 流式渐进帧（仅内存态/事件流使用，不落 SQLite）。
    ///
    /// 允许前向缺失子节点（父先到、子后到），但仍强制组件数/文本/DataModel 预算与环路/深度检测；
    /// 工具调用结束时由最终 `CreateSurface` 覆盖并执行严格全量校验落库。
    StreamPatch {
        /// surface_id 项。
        surface_id: String,
        /// catalog_id 项。
        catalog_id: String,
        /// root_id 项。
        root_id: String,
        /// 已闭合的组件集合（按 `id` 增量合入）。
        components: Vec<A2uiComponent>,
        /// 已闭合的 DataModel 顶层增量（若为 `Some(Object(map))` 则按顶层键合入）。
        data_model: Option<A2uiValue>,
        /// 已闭合的函数声明（按 `name` 增量合入）。
        functions: Vec<A2uiFunctionDecl>,
    },
}

impl A2uiSurfaceOp {
    /// 返回本次操作目标的 `surface_id`。
    pub fn surface_id(&self) -> &str {
        match self {
            Self::CreateSurface { surface_id, .. }
            | Self::UpdateComponents { surface_id, .. }
            | Self::UpdateDataModel { surface_id, .. }
            | Self::DeleteSurface { surface_id }
            | Self::StreamPatch { surface_id, .. } => surface_id.as_str(),
        }
    }
}

/// IEEE-754 位精确数值包装（按位 `Eq`/`Ord`，满足 `postcard` 位置编码确定性）。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct A2uiNumber(u64);

impl A2uiNumber {
    /// 由 `f64` 构造（保留位模式）。
    pub fn new(value: f64) -> Self {
        Self(value.to_bits())
    }
    /// 还原为 `f64`。
    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl PartialEq for A2uiNumber {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for A2uiNumber {}
impl PartialOrd for A2uiNumber {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for A2uiNumber {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.get().total_cmp(&other.get())
    }
}
impl From<f64> for A2uiNumber {
    fn from(value: f64) -> Self {
        Self::new(value)
    }
}

