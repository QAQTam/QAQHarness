use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::A2uiValue;

/// String bound either to a literal value or an RFC-6901 JSON Pointer into DataModel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundString {
    Literal(String),
    Path(String),
}

impl BoundString {
    pub fn literal(value: impl Into<String>) -> Self {
        Self::Literal(value.into())
    }

    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

/// Boolean bound either to a literal or an RFC-6901 JSON Pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundBool {
    Literal(bool),
    Path(String),
}

impl BoundBool {
    pub fn literal(value: bool) -> Self {
        Self::Literal(value)
    }

    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

/// Numeric value bound either to a literal `f64` or an RFC-6901 JSON Pointer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BoundNumber {
    Literal(f64),
    Path(String),
}

impl BoundNumber {
    pub fn literal(value: f64) -> Self {
        Self::Literal(value)
    }

    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

/// String selection list bound either to literal values or an RFC-6901 JSON Pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundStrings {
    Literal(Vec<String>),
    Path(String),
}

impl BoundStrings {
    pub fn literal(values: Vec<String>) -> Self {
        Self::Literal(values)
    }

    pub fn path(pointer: impl Into<String>) -> Self {
        Self::Path(pointer.into())
    }

    pub fn binding_path(&self) -> Option<&str> {
        match self {
            Self::Path(p) => Some(p.as_str()),
            Self::Literal(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum A2uiDirection {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum A2uiAlign {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum A2uiTextVariant {
    #[default]
    Plain,
    Heading,
    Caption,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum A2uiTone {
    #[default]
    Neutral,
    Accent,
    Ok,
    Warn,
    Bad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum A2uiButtonVariant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum A2uiCallerPolicy {
    AgentOnly,
    RendererOnly,
    RendererOrAgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2uiFunctionDecl {
    pub name: String,
    pub description: String,
    pub allowed_callers: A2uiCallerPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum A2uiBoundValue {
    Literal(A2uiValue),
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A2uiActionParam {
    pub key: String,
    pub value: A2uiBoundValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A2uiAction {
    pub name: String,
    pub context: Vec<A2uiActionParam>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum A2uiActionTarget {
    LocalRenderer,
    AgentSession,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A2uiActionInvocation {
    pub surface_id: String,
    pub component_id: String,
    pub action_name: String,
    pub resolved_context: BTreeMap<String, A2uiValue>,
    pub target: A2uiActionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2uiTabItem {
    pub id: String,
    pub label: BoundString,
    pub child: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2uiTableColumn {
    pub key: String,
    pub header: String,
    pub weight: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2uiChoiceOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

/// First-phase 14-component strongly-typed Catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum A2uiComponentKind {
    Column {
        children: Vec<String>,
        gap: Option<u16>,
        align: Option<A2uiAlign>,
    },
    Row {
        children: Vec<String>,
        gap: Option<u16>,
        align: Option<A2uiAlign>,
    },
    Card {
        title: Option<BoundString>,
        subtitle: Option<BoundString>,
        child: String,
    },
    List {
        children: Vec<String>,
        direction: A2uiDirection,
        gap: Option<u16>,
    },
    Tabs {
        tabs: Vec<A2uiTabItem>,
        selected_index: Option<String>,
    },
    Divider {
        orientation: A2uiDirection,
    },
    Text {
        text: BoundString,
        variant: A2uiTextVariant,
    },
    Badge {
        text: BoundString,
        tone: A2uiTone,
    },
    Progress {
        value: BoundNumber,
        max: Option<f64>,
        label: Option<BoundString>,
        indeterminate: bool,
    },
    Table {
        columns: Vec<A2uiTableColumn>,
        rows_path: Option<String>,
        static_rows: Vec<BTreeMap<String, A2uiValue>>,
    },
    Button {
        label: BoundString,
        variant: A2uiButtonVariant,
        disabled: BoundBool,
        action: Option<A2uiAction>,
    },
    TextField {
        value: BoundString,
        label: Option<BoundString>,
        placeholder: Option<String>,
        multiline: bool,
        disabled: BoundBool,
        on_submit: Option<A2uiAction>,
    },
    CheckBox {
        checked: BoundBool,
        label: BoundString,
        disabled: BoundBool,
        on_change: Option<A2uiAction>,
    },
    ChoicePicker {
        options: Vec<A2uiChoiceOption>,
        selected: BoundStrings,
        multiple: bool,
        label: Option<BoundString>,
        disabled: BoundBool,
        on_change: Option<A2uiAction>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A2uiComponent {
    pub id: String,
    pub kind: A2uiComponentKind,
}

impl A2uiComponent {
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

/// Wire/state-machine operations aligned with Google A2UI v1.0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum A2uiSurfaceOp {
    CreateSurface {
        surface_id: String,
        catalog_id: String,
        root_id: String,
        components: Vec<A2uiComponent>,
        data_model: A2uiValue,
        functions: Vec<A2uiFunctionDecl>,
    },
    UpdateComponents {
        surface_id: String,
        components: Vec<A2uiComponent>,
    },
    UpdateDataModel {
        surface_id: String,
        path: String,
        value: Option<A2uiValue>,
    },
    DeleteSurface {
        surface_id: String,
    },
}
