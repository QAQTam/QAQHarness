
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::capabilities::ToolCapabilities;
use crate::ToolRisk;
use crate::permission::ToolCategory;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolName(String);

impl ToolName {

    pub const MAX_LEN: usize = 64;

    pub fn new(raw: &str) -> Result<Self, DescriptorError> {
        validate_name(raw)?;
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn namespace(&self) -> Option<Namespace> {
        Namespace::parse(&self.0)
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn validate_name(raw: &str) -> Result<(), DescriptorError> {
    if raw.is_empty() {
        return Err(DescriptorError::InvalidName {
            reason: "名称为空"
        });
    }
    if raw.len() > ToolName::MAX_LEN {
        return Err(DescriptorError::InvalidName {
            reason: "名称超过 64 字符",
        });
    }
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => {
            return Err(DescriptorError::InvalidName {
                reason: "首字符必须为小写字母",
            });
        }
    }
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return Err(DescriptorError::InvalidName {
                reason: "仅允许 [a-z0-9_]",
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Namespace {

    Mcp { server: String },

    Extension { id: String },
}

impl Namespace {

    pub fn parse(name: &str) -> Option<Self> {
        if let Some(rest) = name.strip_prefix("mcp__") {
            let (server, tool) = rest.split_once("__")?;
            if server.is_empty() || tool.is_empty() {
                return None;
            }
            return Some(Namespace::Mcp {
                server: server.to_owned(),
            });
        }
        if let Some(rest) = name.strip_prefix("extension__") {
            let (id, tool) = rest.split_once("__")?;
            if id.is_empty() || tool.is_empty() {
                return None;
            }
            return Some(Namespace::Extension { id: id.to_owned() });
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolExposure {

    #[default]
    Direct,

    Deferred,

    Hidden,

    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {

    Builtin,

    Mcp,

    Extension,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputBudget {

    pub model_chars: Option<usize>,

    pub exec_max_output_chars: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeTextRepresentation {

    pub canonical_field: String,

    pub canonical_defaults: serde_json::Value,
    pub custom_description: String,

    pub custom_text: bool,

    pub function_text_field: bool,

    pub preview_description: Option<String>,
    pub preview_parameters: Option<serde_json::Value>,
}

impl NativeTextRepresentation {
    pub fn text_tool(
        canonical_field: impl Into<String>,
        canonical_defaults: serde_json::Value,
        custom_description: impl Into<String>,
        custom_text: bool,
        function_text_field: bool,
    ) -> Self {
        Self {
            canonical_field: canonical_field.into(),
            canonical_defaults,
            custom_description: custom_description.into(),
            custom_text,
            function_text_field,
            preview_description: None,
            preview_parameters: None,
        }
    }

    pub fn with_preview(
        mut self,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        self.preview_description = Some(description.into());
        self.preview_parameters = Some(parameters);
        self
    }
}

#[derive(Debug, Clone)]
pub struct ToolDescriptor {

    pub name: ToolName,

    pub display_name: Option<String>,

    pub description: String,

    pub input_schema: serde_json::Value,

    pub output_schema: serde_json::Value,

    pub category: ToolCategory,

    pub risk: ToolRisk,

    pub default_timeout: Duration,

    pub exposure: ToolExposure,

    pub source: ToolSource,

    pub output_budget: OutputBudget,

    pub capabilities: ToolCapabilities,

    pub native_text: Option<NativeTextRepresentation>,
}

impl ToolDescriptor {

    pub fn validate(&self) -> Result<(), DescriptorError> {
        if self.description.trim().is_empty() {
            return Err(DescriptorError::EmptyDescription);
        }
        if !self.input_schema.is_object() {
            return Err(DescriptorError::SchemaNotObject {
                field: "input_schema",
            });
        }
        if !self.output_schema.is_object() {
            return Err(DescriptorError::SchemaNotObject {
                field: "output_schema",
            });
        }
        if self.default_timeout.is_zero() && !self.capabilities.interactive {
            return Err(DescriptorError::ZeroTimeout);
        }
        if let Some(native) = &self.native_text
            && (self.source != ToolSource::Builtin
                || native.custom_description.trim().is_empty()
                || native.canonical_field.trim().is_empty()
                || !native.canonical_defaults.is_object()
                || (!native.custom_text && !native.function_text_field)
                || native
                    .canonical_defaults
                    .get(&native.canonical_field)
                    .is_some()
                || native
                    .preview_description
                    .as_ref()
                    .is_some_and(|text| text.trim().is_empty())
                || native
                    .preview_parameters
                    .as_ref()
                    .is_some_and(|schema| !schema.is_object())
                || native.preview_description.is_some() != native.preview_parameters.is_some())
        {
            return Err(DescriptorError::InvalidNativeTextRepresentation);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorError {

    InvalidNativeTextRepresentation,

    InvalidName {

        reason: &'static str,
    },

    EmptyDescription,

    SchemaNotObject {

        field: &'static str,
    },

    ZeroTimeout,
}

impl fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidNativeTextRepresentation => {
                f.write_str("invalid native patch representation")
            }
            Self::InvalidName { reason } => write!(f, "非法工具名: {reason}"),
            Self::EmptyDescription => f.write_str("工具描述不得为空"),
            Self::SchemaNotObject { field } => write!(f, "{field} 必须是 JSON Schema object"),
            Self::ZeroTimeout => f.write_str("default_timeout 不得为零"),
        }
    }
}

impl std::error::Error for DescriptorError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_names() {
        for raw in ["read", "web_fetch", "mcp__fs__read_file", "a1_b2", "x"] {
            assert!(ToolName::new(raw).is_ok(), "{raw} 应合法");
        }
    }

    #[test]
    fn rejects_invalid_names() {
        for raw in ["", "Read", "_x", "1x", "a-b", "a b", "工具"] {
            assert!(ToolName::new(raw).is_err(), "{raw} 应非法");
        }
        let long = "a".repeat(ToolName::MAX_LEN + 1);
        assert!(ToolName::new(&long).is_err(), "超长名应非法");
        let edge = "a".repeat(ToolName::MAX_LEN);
        assert!(ToolName::new(&edge).is_ok(), "边界长度应合法");
    }

    #[test]
    fn parses_namespaces_without_changing_lookup_key() {
        let mcp = ToolName::new("mcp__fs__read_file").expect("valid");
        assert_eq!(
            mcp.namespace(),
            Some(Namespace::Mcp {
                server: "fs".to_owned()
            })
        );
        assert_eq!(mcp.as_str(), "mcp__fs__read_file", "查找键不变");

        let ext = ToolName::new("extension__demo__run").expect("valid");
        assert_eq!(
            ext.namespace(),
            Some(Namespace::Extension {
                id: "demo".to_owned()
            })
        );

        let builtin = ToolName::new("read").expect("valid");
        assert_eq!(builtin.namespace(), None);

        let malformed = ToolName::new("mcp__only_server").expect("valid");
        assert_eq!(malformed.namespace(), None);
    }

    fn descriptor() -> ToolDescriptor {
        ToolDescriptor {
            name: ToolName::new("read").expect("valid"),
            display_name: None,
            description: "读取文件".to_owned(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: serde_json::json!({"type": "object"}),
            category: ToolCategory::Read,
            risk: ToolRisk::ReadOnly,
            default_timeout: Duration::from_secs(30),
            exposure: ToolExposure::Direct,
            source: ToolSource::Builtin,
            output_budget: OutputBudget::default(),
            capabilities: ToolCapabilities::default(),
            native_text: None,
        }
    }

    #[test]
    fn validate_accepts_well_formed_descriptor() {
        assert_eq!(descriptor().validate(), Ok(()));
    }

    #[test]
    fn validate_rejects_empty_description_schema_and_zero_timeout() {
        let mut d = descriptor();
        d.description = "  ".to_owned();
        assert_eq!(d.validate(), Err(DescriptorError::EmptyDescription));

        let mut d = descriptor();
        d.input_schema = serde_json::json!("not-an-object");
        assert_eq!(
            d.validate(),
            Err(DescriptorError::SchemaNotObject {
                field: "input_schema"
            })
        );

        let mut d = descriptor();
        d.output_schema = serde_json::json!([]);
        assert_eq!(
            d.validate(),
            Err(DescriptorError::SchemaNotObject {
                field: "output_schema"
            })
        );

        let mut d = descriptor();
        d.default_timeout = Duration::ZERO;
        assert_eq!(d.validate(), Err(DescriptorError::ZeroTimeout));
    }

    #[test]
    fn native_text_representation_rejects_unrelated_or_dynamic_tools() {
        let mut d = descriptor();
        d.native_text = Some(NativeTextRepresentation::text_tool(
            "input",
            serde_json::json!({}),
            "raw text",
            true,
            false,
        ));
        assert_eq!(d.validate(), Ok(()));
        d.source = ToolSource::Mcp;
        assert_eq!(
            d.validate(),
            Err(DescriptorError::InvalidNativeTextRepresentation)
        );
    }

    #[test]
    fn native_text_representation_rejects_conflicting_or_incomplete_metadata() {
        let mut d = descriptor();
        d.native_text = Some(NativeTextRepresentation::text_tool(
            "input",
            serde_json::json!({"input": "already"}),
            "raw text",
            true,
            false,
        ));
        assert_eq!(
            d.validate(),
            Err(DescriptorError::InvalidNativeTextRepresentation)
        );
    }
}
