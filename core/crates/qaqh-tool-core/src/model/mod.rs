mod parts;

use serde::{Deserialize, Serialize};

use crate::ToolOutputPayload;

pub use parts::{
    ImageDetail, ImageUrl, NativeToolCall, NativeToolCompletion, NativeToolKind, NativeToolPayload,
    ProviderState, ProviderStateFormat, Reasoning, ToolCall,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
    Custom(String),
}

impl Role {
    pub fn from_name(name: &str) -> Role {
        match name {
            "system" => Role::System,
            "developer" => Role::Developer,
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => Role::Custom(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Role::System => "system",
            Role::Developer => "developer",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::Custom(role) => role,
        }
    }

    pub fn is_assistant(&self) -> bool {
        matches!(self, Role::Assistant)
    }

    pub fn is_tool(&self) -> bool {
        matches!(self, Role::Tool)
    }

    pub fn is_system(&self) -> bool {
        matches!(self, Role::System | Role::Developer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerToolState {
    InProgress,
    Completed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ServerToolState>,
    pub provider_state: ProviderState,
}

impl ServerItem {
    pub fn new(provider_state: ProviderState) -> Self {
        Self {
            tool: None,
            call_id: None,
            state: None,
            provider_state,
        }
    }

    pub fn responses(item: serde_json::Value) -> Self {
        Self::new(ProviderState::new(
            ProviderStateFormat::OpenAiResponses,
            item,
        ))
    }

    pub fn payload(&self) -> &serde_json::Value {
        &self.provider_state.data
    }

    pub fn into_payload(self) -> serde_json::Value {
        self.provider_state.data
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ContentPart {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_state: Option<ProviderState>,
    },
    Reasoning(Reasoning),
    ToolCall(ToolCall),
    NativeToolCall(NativeToolCall),
    ToolResult {
        tool_use_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        result: ToolOutputPayload,
    },
    Image {
        mime_type: String,
        data: String,
    },
    ImageRef {
        sha256: String,
        mime_type: String,
        bytes_len: usize,
    },
    ImageUrl {
        image_url: ImageUrl,
    },
    WebSearchCall {
        id: String,
        action: serde_json::Value,
    },
    ServerItem(ServerItem),
}

impl ContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            provider_state: None,
        }
    }

    pub fn text_with_provider_state(
        text: impl Into<String>,
        format: ProviderStateFormat,
        data: serde_json::Value,
    ) -> Self {
        Self::Text {
            text: text.into(),
            provider_state: Some(ProviderState::new(format, data)),
        }
    }

    pub fn reasoning(reasoning: Reasoning) -> Self {
        Self::Reasoning(reasoning)
    }

    pub fn reasoning_text(text: impl Into<String>) -> Self {
        Self::Reasoning(Reasoning::text(text))
    }

    pub fn reasoning_with_kind(text: impl Into<String>, kind: Option<ReasoningKind>) -> Self {
        Self::Reasoning(match kind {
            Some(ReasoningKind::Summary) => Reasoning::summary(text),
            Some(ReasoningKind::Encrypted) => Reasoning::encrypted(),
            Some(ReasoningKind::Redacted) => Reasoning::redacted(),
            Some(ReasoningKind::Text) | None => Reasoning::text(text),
        })
    }

    pub fn tool_use(
        id: impl Into<String>,
        name: impl Into<String>,
        input: serde_json::Value,
    ) -> Self {
        let id = id.into();
        Self::ToolCall(ToolCall {
            id: (!id.is_empty()).then_some(id),
            name: name.into(),
            arguments: input,
            provider_state: None,
        })
    }

    pub fn tool_call(name: impl Into<String>, arguments: serde_json::Value) -> Self {
        Self::ToolCall(ToolCall::new(name, arguments))
    }

    pub fn tool_result(tool_use_id: impl Into<String>, result: ToolOutputPayload) -> Self {
        Self::ToolResult {
            tool_use_id: tool_use_id.into(),
            name: None,
            result,
        }
    }

    pub fn image(mime_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self::Image {
            mime_type: mime_type.into(),
            data: data.into(),
        }
    }

    pub fn image_ref(
        sha256: impl Into<String>,
        mime_type: impl Into<String>,
        bytes_len: usize,
    ) -> Self {
        Self::ImageRef {
            sha256: sha256.into(),
            mime_type: mime_type.into(),
            bytes_len,
        }
    }

    pub fn image_url(url: impl Into<String>) -> Self {
        Self::ImageUrl {
            image_url: ImageUrl {
                url: url.into(),
                detail: None,
            },
        }
    }

    pub fn server_item(item: ServerItem) -> Self {
        Self::ServerItem(item)
    }

    pub fn text_ref(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn tool_call_ref(&self) -> Option<&ToolCall> {
        match self {
            Self::ToolCall(call) => Some(call),
            _ => None,
        }
    }

    pub fn tool_result_ref(&self) -> Option<(&str, &ToolOutputPayload)> {
        match self {
            Self::ToolResult {
                tool_use_id,
                result,
                ..
            } => Some((tool_use_id.as_str(), result)),
            _ => None,
        }
    }

    pub fn is_hanging_tool_call(&self) -> bool {
        matches!(
            self,
            Self::ToolCall(ToolCall { id, name, .. }) if id.as_deref().unwrap_or("").is_empty() || name.is_empty()
        )
    }

    pub fn is_hanging_tool_use(&self) -> bool {
        self.is_hanging_tool_call()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<u64>,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub parts: Vec<ContentPart>,
}

impl Message {
    pub fn new(role: Role, parts: Vec<ContentPart>) -> Self {
        Self {
            msg_id: None,
            role,
            name: None,
            parts,
        }
    }

    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self::new(role, vec![ContentPart::text(text)])
    }

    pub fn system(text: impl Into<String>) -> Self {
        Self::text(Role::System, text)
    }

    pub fn developer(text: impl Into<String>) -> Self {
        Self::text(Role::Developer, text)
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::text(Role::Assistant, text)
    }

    pub fn custom(role: impl Into<String>, text: impl Into<String>) -> Self {
        Self::text(Role::Custom(role.into()), text)
    }

    pub fn assistant_with_tools(
        text: impl Into<String>,
        tool_calls: impl IntoIterator<Item = ToolCall>,
    ) -> Self {
        let text = text.into();
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(ContentPart::text(text));
        }
        parts.extend(tool_calls.into_iter().map(ContentPart::ToolCall));
        Self::new(Role::Assistant, parts)
    }

    pub fn assistant_reasoning(reasoning: Reasoning) -> Self {
        Self::new(Role::Assistant, vec![ContentPart::Reasoning(reasoning)])
    }

    pub fn tool_result(tool_use_id: &str, result: ToolOutputPayload) -> Self {
        Self::new(Role::Tool, vec![ContentPart::tool_result(tool_use_id, result)])
    }

    pub fn tool(tool_use_id: &str, result: &str, success: bool) -> Self {
        let result = if success {
            ToolOutputPayload::ok(result)
        } else {
            ToolOutputPayload::error(result)
        };
        Self::tool_result(tool_use_id, result)
    }

    pub fn with_msg_id(mut self, msg_id: u64) -> Self {
        self.msg_id = Some(msg_id);
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn text_content(&self) -> String {
        let mut output = String::new();
        for part in &self.parts {
            let text = match part {
                ContentPart::Text { text, .. } => text.as_str(),
                ContentPart::ToolResult { result, .. } => result.text.as_str(),
                _ => continue,
            };
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(text);
        }
        output
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.parts.iter().filter_map(ContentPart::tool_call_ref)
    }

    pub fn tool_results(&self) -> impl Iterator<Item = (&str, &ToolOutputPayload)> {
        self.parts.iter().filter_map(ContentPart::tool_result_ref)
    }

    pub fn reasoning(&self) -> impl Iterator<Item = &Reasoning> {
        self.parts.iter().filter_map(|part| match part {
            ContentPart::Reasoning(reasoning) => Some(reasoning),
            _ => None,
        })
    }

    pub fn reasoning_text(&self) -> String {
        self.reasoning()
            .filter_map(Reasoning::display_text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
