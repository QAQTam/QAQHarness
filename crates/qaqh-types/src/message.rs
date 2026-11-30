use serde::{Deserialize, Serialize};

#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::ToolOutputPayload;
use crate::memory::MemoryUsageEstimate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum ReasoningKind {

    Summary,

    Text,

    Encrypted,

    Redacted,
}

impl ReasoningKind {

    pub fn is_displayable(self) -> bool {
        matches!(self, Self::Summary | Self::Text)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
#[allow(clippy::large_enum_variant)]
pub enum ContentBlock {

    #[serde(rename = "text")]
    Text { text: String },

    #[serde(rename = "reasoning")]
    Reasoning {
        reasoning: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ReasoningKind>,
    },

    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },

    #[serde(rename = "tool_result")]
    ToolResult {

        tool_use_id: String,

        result: ToolOutputPayload,
    },

    #[serde(rename = "image")]
    Image {

        mime_type: String,

        data: String,
    },

    #[serde(rename = "image_ref")]
    ImageRef {

        sha256: String,

        mime_type: String,

        bytes_len: usize,
    },

    #[serde(rename = "web_search_call")]
    WebSearchCall {

        id: String,

        action: serde_json::Value,
    },

    #[serde(rename = "response_output_item")]
    ResponseOutputItem { item: serde_json::Value },
}

impl ContentBlock {

    pub fn memory_usage_estimate(&self) -> MemoryUsageEstimate {
        let mut usage = MemoryUsageEstimate {
            heap_estimate_bytes: std::mem::size_of::<Self>() as u64,
            item_count: 1,
            ..MemoryUsageEstimate::default()
        };
        match self {
            Self::Text { text } => usage.add_string(text, true),
            Self::Reasoning { reasoning, .. } => usage.add_string(reasoning, true),
            Self::ToolUse { id, name, input } => {
                usage.add_string(id, false);
                usage.add_string(name, false);
                usage.add_value(input);
            }
            Self::ToolResult {
                tool_use_id,
                result,
            } => {
                usage.add_string(tool_use_id, false);
                usage.add(result.memory_usage_estimate());
            }
            Self::Image { mime_type, data } => {
                usage.add_string(mime_type, false);
                usage.add_image_string(data);
            }
            Self::ImageRef {
                sha256, mime_type, ..
            } => {
                usage.add_string(sha256, false);
                usage.add_string(mime_type, false);
            }
            Self::WebSearchCall { id, action } => {
                usage.add_string(id, false);
                usage.add_value(action);
            }
            Self::ResponseOutputItem { item } => usage.add_value(item),
        }
        usage
    }

    pub fn text(text: &str) -> Self {
        ContentBlock::Text {
            text: text.to_string(),
        }
    }

    pub fn reasoning(reasoning: &str, kind: Option<ReasoningKind>) -> Self {
        ContentBlock::Reasoning {
            reasoning: reasoning.to_string(),
            kind,
        }
    }

    pub fn image(mime_type: &str, base64_data: &str) -> Self {
        ContentBlock::Image {
            mime_type: mime_type.to_string(),
            data: base64_data.to_string(),
        }
    }

    pub fn image_ref(sha256: &str, mime_type: &str, bytes_len: usize) -> Self {
        ContentBlock::ImageRef {
            sha256: sha256.to_string(),
            mime_type: mime_type.to_string(),
            bytes_len,
        }
    }

    pub fn is_hanging_tool_use(&self) -> bool {
        matches!(
            self,
            ContentBlock::ToolUse { id, name, .. } if id.is_empty() || name.is_empty()
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<u64>,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub content: Vec<ContentBlock>,
}

impl Message {

    pub fn memory_usage_estimate(&self) -> MemoryUsageEstimate {
        let mut usage = MemoryUsageEstimate {
            heap_estimate_bytes: (std::mem::size_of::<Self>()
                + self
                    .content
                    .capacity()
                    .saturating_mul(std::mem::size_of::<ContentBlock>()))
                as u64,
            item_count: 1,
            ..MemoryUsageEstimate::default()
        };
        usage.add_string(&self.role, false);
        if let Some(name) = &self.name {
            usage.add_string(name, false);
        }
        for block in &self.content {
            usage.add(block.memory_usage_estimate());
        }
        usage
    }

    pub const ROLE_SYSTEM: &'static str = "system";
    pub const ROLE_USER: &'static str = "user";
    pub const ROLE_ASSISTANT: &'static str = "assistant";
    pub const ROLE_TOOL: &'static str = "tool";

    pub const ROLE_DEVELOPER: &'static str = "developer";

    pub fn system(content: &str) -> Self {
        Self {
            msg_id: None,
            role: Self::ROLE_SYSTEM.into(),
            name: None,
            content: vec![ContentBlock::text(content)],
        }
    }

    pub fn developer(content: &str) -> Self {
        Self {
            msg_id: None,
            role: Self::ROLE_DEVELOPER.into(),
            name: None,
            content: vec![ContentBlock::text(content)],
        }
    }

    pub fn user(content: &str) -> Self {
        Self {
            msg_id: None,
            role: Self::ROLE_USER.into(),
            name: None,
            content: vec![ContentBlock::text(content)],
        }
    }

    pub fn tool(tool_call_id: &str, result: &str, success: bool) -> Self {
        let result = if success {
            ToolOutputPayload::ok(result)
        } else {
            ToolOutputPayload::error(result)
        };
        Self::tool_result(tool_call_id, result)
    }

    pub fn tool_result(tool_call_id: &str, result: ToolOutputPayload) -> Self {
        Self {
            msg_id: None,
            role: Self::ROLE_TOOL.into(),
            name: None,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_call_id.into(),
                result,
            }],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {

    pub id: String,

    #[serde(rename = "type")]
    pub call_type: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {

    pub name: String,

    pub arguments: String,
}
