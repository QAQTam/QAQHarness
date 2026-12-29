use qaqh_config_schema::provider::DeferredToolsMode;
use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::normalize::Protocol;
use crate::types::ChatRequest;

pub(crate) fn validate_server_tools(protocol: Protocol, request: &ChatRequest) -> Result<()> {
    validate_deferred_tools(protocol, request)?;
    if !request.server_tools.is_empty() && protocol != Protocol::OpenAiResponses {
        return Err(Error::Unsupported(format!(
            "{protocol:?} does not implement generic server-side tools"
        )));
    }
    Ok(())
}

pub(crate) fn is_responses_server_item(kind: &str) -> bool {
    matches!(
        kind,
        "web_search_call"
            | "url_context_call"
            | "file_search_call"
            | "computer_call"
            | "code_interpreter_call"
            | "image_generation_call"
            | "mcp_call"
            | "tool_search_call"
    )
}

pub(crate) fn validate_deferred_tools(protocol: Protocol, request: &ChatRequest) -> Result<()> {
    match request.deferred_tools_mode {
        DeferredToolsMode::AppendTools => {
            if !request.deferred_tools.is_empty() {
                return Err(Error::InvalidRequest(
                    "deferred_tools must be empty when deferred_tools_mode is append_tools"
                        .to_string(),
                ));
            }
            Ok(())
        }
        DeferredToolsMode::ResponsesToolSearch => {
            if protocol != Protocol::OpenAiResponses {
                return Err(Error::Unsupported(format!(
                    "{protocol:?} does not support responses_tool_search deferred loading"
                )));
            }
            Ok(())
        }
        DeferredToolsMode::MessagesToolReference => {
            if protocol != Protocol::AnthropicMessages {
                return Err(Error::Unsupported(format!(
                    "{protocol:?} does not support messages_tool_reference deferred loading"
                )));
            }
            Ok(())
        }
        DeferredToolsMode::SystemMessageTools => Err(Error::Unsupported(
            "system_message_tools deferred loading is reserved for Phase 3".to_string(),
        )),
    }
}

pub(crate) fn append_responses_deferred_tools(tools: &mut Vec<Value>, request: &ChatRequest) {
    if request.deferred_tools_mode != DeferredToolsMode::ResponsesToolSearch
        || request.deferred_tools.is_empty()
    {
        return;
    }
    tools.push(json!({
        "type": "tool_search",
        "execution": "client",
    }));
    for tool in &request.deferred_tools {
        tools.push(json!({
            "type": "function",
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
            "strict": tool.strict,
            "defer_loading": true,
        }));
    }
}

pub(crate) fn build_anthropic_tools(
    request: &ChatRequest,
    direct: &[crate::types::ToolSpec],
) -> Option<Value> {
    let has_deferred = request.deferred_tools_mode == DeferredToolsMode::MessagesToolReference
        && !request.deferred_tools.is_empty();
    if direct.is_empty() && !has_deferred {
        return None;
    }
    let mut tools: Vec<Value> = direct
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect();
    if request.prompt_cache
        && let Some(last) = tools.last_mut()
        && let Some(object) = last.as_object_mut()
    {
        object.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    if has_deferred {
        for tool in &request.deferred_tools {
            tools.push(json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
                "defer_loading": true,
            }));
        }
    }
    Some(Value::Array(tools))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::anthropic::to_anthropic_body;
    use crate::adapter::openai_responses::to_responses_body;
    use crate::normalize::normalize;
    use crate::types::ToolSpec;

    fn sample_direct() -> ToolSpec {
        ToolSpec::new(
            "read",
            "read file",
            json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        )
    }

    fn sample_deferred() -> ToolSpec {
        ToolSpec::new(
            "worktree_list",
            "list worktrees",
            json!({"type": "object", "properties": {}}),
        )
    }

    #[test]
    fn responses_tool_search_emits_client_search_and_defer_loading_flags() {
        let mut request = ChatRequest::user("hi").tools([sample_direct()]);
        request.deferred_tools_mode = DeferredToolsMode::ResponsesToolSearch;
        request.deferred_tools = vec![sample_deferred()];
        let (normalized, _) = normalize(&request, Protocol::OpenAiResponses).expect("normalize");
        let body = to_responses_body("gpt-5.4", &normalized, &request);
        let tools = body["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "read");
        assert!(tools[0].get("defer_loading").is_none());
        assert_eq!(
            tools[1],
            json!({"type": "tool_search", "execution": "client"})
        );
        assert_eq!(tools[2]["name"], "worktree_list");
        assert_eq!(tools[2]["defer_loading"], true);
    }

    #[test]
    fn messages_tool_reference_caches_direct_prefix_and_marks_deferred_tools() {
        let mut request = ChatRequest::user("hi").tools([sample_direct()]);
        request.prompt_cache = true;
        request.deferred_tools_mode = DeferredToolsMode::MessagesToolReference;
        request.deferred_tools = vec![sample_deferred()];
        let (normalized, _) = normalize(&request, Protocol::AnthropicMessages).expect("normalize");
        let body = to_anthropic_body("claude-sonnet-4-5", &normalized, &request);
        let tools = body["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "read");
        assert_eq!(tools[0]["cache_control"], json!({"type": "ephemeral"}));
        assert!(tools[0].get("defer_loading").is_none());
        assert_eq!(tools[1]["name"], "worktree_list");
        assert_eq!(tools[1]["defer_loading"], true);
        assert!(tools[1].get("cache_control").is_none());
    }

    #[test]
    fn validate_deferred_tools_fails_closed_on_mode_wire_mismatch() {
        let mut req = ChatRequest::user("hi");
        req.deferred_tools = vec![sample_deferred()];
        assert!(validate_deferred_tools(Protocol::OpenAiResponses, &req).is_err());

        req.deferred_tools_mode = DeferredToolsMode::ResponsesToolSearch;
        assert!(validate_deferred_tools(Protocol::OpenAiResponses, &req).is_ok());
        assert!(validate_deferred_tools(Protocol::AnthropicMessages, &req).is_err());
        assert!(validate_deferred_tools(Protocol::OpenAiChat, &req).is_err());
        assert!(validate_deferred_tools(Protocol::GeminiGenerateContent, &req).is_err());

        req.deferred_tools_mode = DeferredToolsMode::MessagesToolReference;
        assert!(validate_deferred_tools(Protocol::AnthropicMessages, &req).is_ok());
        assert!(validate_deferred_tools(Protocol::OpenAiResponses, &req).is_err());

        req.deferred_tools_mode = DeferredToolsMode::SystemMessageTools;
        assert!(validate_deferred_tools(Protocol::OpenAiChat, &req).is_err());
    }
}
