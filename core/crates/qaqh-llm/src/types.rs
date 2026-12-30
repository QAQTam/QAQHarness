use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};

use crate::report::CompletionReport;
use qaqh_tool_core::model::{Message, Reasoning, ToolCall};




#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerTool {

    WebSearch,

    UrlContext,

    FileSearch,

    Custom {

        name: String,

        config: serde_json::Value,
    },
}







#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {

    pub name: String,

    pub description: String,

    pub parameters: serde_json::Value,

    #[serde(default)]
    pub strict: bool,
}

impl ToolSpec {

    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
            strict: false,
        }
    }

    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CustomToolFormat {

    Text,

    Grammar {

        syntax: String,

        definition: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScopedToolDeclaration {

    Function { tool: ToolSpec },

    Custom {
        name: String,
        description: String,
        format: CustomToolFormat,
    },
}

impl ScopedToolDeclaration {

    pub fn name(&self) -> &str {
        match self {
            Self::Function { tool } => &tool.name,
            Self::Custom { name, .. } => name,
        }
    }
}

impl From<ToolSpec> for ScopedToolDeclaration {
    fn from(tool: ToolSpec) -> Self {
        Self::Function { tool }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolDeclaration {

    Tool { tool: ScopedToolDeclaration },

    Namespace {
        name: String,
        description: String,
        tools: Vec<ScopedToolDeclaration>,
    },
}

pub fn validate_tool_declarations(declarations: &[ToolDeclaration]) -> crate::Result<()> {
    fn insert<'a>(
        names: &mut std::collections::HashSet<&'a str>,
        name: &'a str,
    ) -> crate::Result<()> {
        if name.is_empty() || !names.insert(name) {
            return Err(crate::Error::InvalidRequest(format!(
                "tool_declaration_conflict: empty or duplicate name `{name}`"
            )));
        }
        Ok(())
    }

    let mut top_level = std::collections::HashSet::new();
    for declaration in declarations {
        match declaration {
            ToolDeclaration::Tool { tool } => insert(&mut top_level, tool.name())?,
            ToolDeclaration::Namespace { name, tools, .. } => {
                insert(&mut top_level, name)?;
                let mut scoped = std::collections::HashSet::new();
                for tool in tools {
                    insert(&mut scoped, tool.name())?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {

    None,

    Minimal,
    Low,
    Medium,
    High,

    #[serde(rename = "xhigh")]
    XHigh,

    Max,

    Ultra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSummary {

    Auto,

    Concise,

    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningMode {

    Enabled,

    Adaptive,

    Disabled,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReasoningConfig {

    pub mode: Option<ReasoningMode>,

    pub effort: Option<ReasoningEffort>,

    pub budget_tokens: Option<u32>,

    pub summary: Option<ReasoningSummary>,

    pub include_text: Option<bool>,

    pub include_encrypted: Option<bool>,
}

impl ReasoningConfig {

    pub fn new() -> Self {
        Self::default()
    }

    pub fn mode(mut self, mode: ReasoningMode) -> Self {
        self.mode = Some(mode);
        self
    }

    pub fn effort(mut self, effort: ReasoningEffort) -> Self {
        self.effort = Some(effort);
        self
    }

    pub fn budget_tokens(mut self, budget_tokens: u32) -> Self {
        self.budget_tokens = Some(budget_tokens);
        self
    }

    pub fn summary(mut self, summary: ReasoningSummary) -> Self {
        self.summary = Some(summary);
        self
    }

    pub fn include_text(mut self, include_text: bool) -> Self {
        self.include_text = Some(include_text);
        self
    }

    pub fn include_encrypted(mut self, include_encrypted: bool) -> Self {
        self.include_encrypted = Some(include_encrypted);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoice {

    Auto,

    None,

    Required,

    Tool(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {

    Text,

    JsonObject,

    JsonSchema {

        name: String,

        schema: serde_json::Value,

        strict: Option<bool>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {

    pub messages: Vec<Message>,

    pub tools: Vec<ToolSpec>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_declarations: Vec<ToolDeclaration>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_tools: Vec<ToolSpec>,

    #[serde(default)]
    pub deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_tools: Vec<ServerTool>,

    pub tool_choice: Option<ToolChoice>,

    pub response_format: Option<ResponseFormat>,

    pub stop: Vec<String>,

    pub seed: Option<u64>,

    pub temperature: Option<f32>,

    pub max_output_tokens: Option<u32>,

    pub reasoning: Option<ReasoningConfig>,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prompt_cache: bool,

    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra_body: serde_json::Map<String, serde_json::Value>,
}

impl ChatRequest {

    pub fn new(messages: impl IntoIterator<Item = Message>) -> Self {
        Self {
            messages: messages.into_iter().collect(),
            ..Self::default()
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::new([Message::user(text)])
    }

    pub fn push(mut self, message: Message) -> Self {
        self.messages.push(message);
        self
    }

    pub fn tools(mut self, tools: impl IntoIterator<Item = ToolSpec>) -> Self {
        self.tools = tools.into_iter().collect();
        self
    }

    pub fn tool_declarations(mut self, tools: impl IntoIterator<Item = ToolDeclaration>) -> Self {
        self.tool_declarations = tools.into_iter().collect();
        self
    }

    pub fn server_tools(mut self, tools: impl IntoIterator<Item = ServerTool>) -> Self {
        self.server_tools = tools.into_iter().collect();
        self
    }

    pub fn tool_choice(mut self, tool_choice: ToolChoice) -> Self {
        self.tool_choice = Some(tool_choice);
        self
    }

    pub fn response_format(mut self, response_format: ResponseFormat) -> Self {
        self.response_format = Some(response_format);
        self
    }

    pub fn stop<I, S>(mut self, stop: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.stop = stop.into_iter().map(Into::into).collect();
        self
    }

    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    pub fn prompt_cache(mut self, enabled: bool) -> Self {
        self.prompt_cache = enabled;
        self
    }

    pub fn temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    pub fn max_output_tokens(mut self, max_output_tokens: u32) -> Self {
        self.max_output_tokens = Some(max_output_tokens);
        self
    }

    pub fn reasoning(mut self, reasoning: ReasoningConfig) -> Self {
        self.reasoning = Some(reasoning);
        self
    }

    pub fn extra_body(
        mut self,
        key: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        self.extra_body.insert(key.into(), value.into());
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {

    pub input_tokens: Option<u64>,

    pub output_tokens: Option<u64>,

    pub total_tokens: Option<u64>,

    pub cache_read_tokens: Option<u64>,

    pub cache_write_tokens: Option<u64>,

    pub reasoning_tokens: Option<u64>,

    pub raw: Option<serde_json::Value>,
}

impl Usage {

    pub(crate) fn without_raw(mut self) -> Self {
        self.raw = None;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResponseMetadata {

    pub status: u16,

    pub request_id: Option<String>,

    pub headers: HeaderMap,
}

impl ResponseMetadata {

    pub fn header(&self, name: impl AsRef<str>) -> Option<&reqwest::header::HeaderValue> {
        reqwest::header::HeaderName::from_bytes(name.as_ref().as_bytes())
            .ok()
            .and_then(|name| self.headers.get(name))
    }

    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    pub fn from_response(response: &reqwest::Response) -> Self {
        Self {
            status: response.status().as_u16(),
            request_id: request_id_from_headers(response.headers()),
            headers: response.headers().clone(),
        }
    }
}

fn request_id_from_headers(headers: &HeaderMap) -> Option<String> {
    [
        "x-request-id",
        "request-id",
        "x-ms-request-id",
        "msh-request-id",
        "cf-ray",
    ]
    .into_iter()
    .find_map(|name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {

    pub message: Message,

    pub usage: Option<Usage>,

    pub raw: serde_json::Value,

    #[serde(skip)]
    pub metadata: Option<ResponseMetadata>,

    #[serde(skip)]
    pub report: CompletionReport,
}

impl ChatResponse {

    pub fn new(message: Message) -> Self {
        Self {
            message,
            usage: None,
            raw: serde_json::Value::Null,
            metadata: None,
            report: CompletionReport::default(),
        }
    }

    pub fn text(&self) -> String {
        self.message.text_content()
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.message.tool_calls()
    }

    pub fn reasoning(&self) -> impl Iterator<Item = &Reasoning> {
        self.message.reasoning()
    }

    pub fn reasoning_text(&self) -> String {
        self.message.reasoning_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    #[test]
    fn request_id_captures_msh_request_id() {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("msh-request-id"),
            HeaderValue::from_static("msh-req-123"),
        );
        assert_eq!(
            request_id_from_headers(&headers).as_deref(),
            Some("msh-req-123")
        );
    }
}
