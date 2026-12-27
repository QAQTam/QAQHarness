use std::fmt;

use serde::{Deserialize, Serialize};

use super::ReasoningKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStateFormat {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
    GeminiGenerateContent,
    Custom(String),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderState {
    pub format: ProviderStateFormat,
    pub data: serde_json::Value,
}

impl fmt::Debug for ProviderState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = serde_json::to_vec(&self.data)
            .map(|data| data.len())
            .unwrap_or_default();
        formatter
            .debug_struct("ProviderState")
            .field("format", &self.format)
            .field("data_bytes", &bytes)
            .finish_non_exhaustive()
    }
}

impl ProviderState {
    pub fn new(format: ProviderStateFormat, data: serde_json::Value) -> Self {
        Self { format, data }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reasoning {
    pub kind: ReasoningKind,
    pub summary: Option<String>,
    pub text: Option<String>,
    pub state: Option<ProviderState>,
}

impl Reasoning {
    pub fn summary(text: impl Into<String>) -> Self {
        Self {
            kind: ReasoningKind::Summary,
            summary: Some(text.into()),
            text: None,
            state: None,
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: ReasoningKind::Text,
            summary: None,
            text: Some(text.into()),
            state: None,
        }
    }

    pub fn encrypted() -> Self {
        Self {
            kind: ReasoningKind::Encrypted,
            summary: None,
            text: None,
            state: None,
        }
    }

    pub fn redacted() -> Self {
        Self {
            kind: ReasoningKind::Redacted,
            summary: None,
            text: None,
            state: None,
        }
    }

    pub fn with_state(mut self, format: ProviderStateFormat, data: serde_json::Value) -> Self {
        self.state = Some(ProviderState::new(format, data));
        self
    }

    pub fn display_text(&self) -> Option<&str> {
        self.text.as_deref().or(self.summary.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String,
    pub detail: Option<ImageDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageDetail {
    Auto,
    Low,
    High,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: Option<String>,
    pub name: String,
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<ProviderState>,
}

impl ToolCall {
    pub fn new(name: impl Into<String>, arguments: serde_json::Value) -> Self {
        Self {
            id: None,
            name: name.into(),
            arguments,
            provider_state: None,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn with_provider_state(
        mut self,
        format: ProviderStateFormat,
        data: serde_json::Value,
    ) -> Self {
        self.provider_state = Some(ProviderState::new(format, data));
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeToolKind {
    Function,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum NativeToolPayload {
    JsonArguments(String),
    RawText(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeToolCompletion {
    Receiving,
    Completed,
    Invalid,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeToolCall {
    pub kind: NativeToolKind,
    pub namespace: Option<String>,
    pub name: String,
    pub call_id: String,
    pub item_id: Option<String>,
    pub payload: NativeToolPayload,
    pub completion: NativeToolCompletion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<ProviderState>,
}

impl NativeToolCall {
    pub fn validate_completed(&self) -> Result<(), &'static str> {
        if self.completion != NativeToolCompletion::Completed {
            return Err("tool_call_incomplete");
        }
        if self.call_id.is_empty()
            || self.name.is_empty()
            || self.namespace.as_deref() == Some("")
            || self.item_id.as_deref() == Some("")
        {
            return Err("tool_identity_conflict");
        }
        if !matches!(
            (&self.kind, &self.payload),
            (
                NativeToolKind::Function,
                NativeToolPayload::JsonArguments(_)
            ) | (NativeToolKind::Custom, NativeToolPayload::RawText(_))
        ) {
            return Err("tool_payload_conflict");
        }
        Ok(())
    }
}
