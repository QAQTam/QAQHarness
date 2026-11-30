
use serde::{Deserialize, Serialize};

use crate::tool_mode::ToolMode;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JsonText(String);

impl JsonText {

    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGroup {

    Read,

    Write,

    Exec,

    Net,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRiskLevel {

    ReadOnly,

    Write,

    Destructive,

    Administrative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolConcurrency {

    Parallel,

    Serial,

    Exclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCapabilityConstraints {

    pub concurrency: ToolConcurrency,

    pub streaming: bool,

    pub idempotent: bool,

    pub workspace_bound: bool,

    pub interactive: bool,

    pub image_output: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOrigin {

    Builtin,

    DynamicMcp { server: String },

    DynamicExtension { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAvailability {

    Available,

    Unavailable { reason: ToolUnavailableReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolUnavailableReason {

    ModelLacksToolCalls,

    ModelLacksImageInput,

    ExcludedByToolMode,

    ExcludedByGlobalCeiling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCatalogEntry {

    pub name: String,

    pub group: ToolGroup,

    pub summary: String,

    pub risk: ToolRiskLevel,

    pub constraints: ToolCapabilityConstraints,

    pub origin: ToolOrigin,

    pub availability: ToolAvailability,
}

impl ToolCatalogEntry {

    pub fn is_available(&self) -> bool {
        matches!(self.availability, ToolAvailability::Available)
    }

    pub fn unavailable_reason(&self) -> Option<ToolUnavailableReason> {
        match &self.availability {
            ToolAvailability::Available => None,
            ToolAvailability::Unavailable { reason } => Some(*reason),
        }
    }

    pub fn is_dynamic(&self) -> bool {
        !matches!(self.origin, ToolOrigin::Builtin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCatalog {

    pub mode: ToolMode,

    pub entries: Vec<ToolCatalogEntry>,
}

impl ToolCatalog {

    pub fn new(mode: ToolMode, entries: Vec<ToolCatalogEntry>) -> Self {
        Self { mode, entries }
    }

    pub fn available(&self) -> impl Iterator<Item = &ToolCatalogEntry> {
        self.entries.iter().filter(|entry| entry.is_available())
    }

    pub fn unavailable(&self) -> impl Iterator<Item = &ToolCatalogEntry> {
        self.entries.iter().filter(|entry| !entry.is_available())
    }

    pub fn entry(&self, name: &str) -> Option<&ToolCatalogEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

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
