
use std::collections::{HashMap, HashSet};

use mutil_ai::{
    ImagePart, Message as WireMessage, NativeToolCall, NativeToolCompletion, NativeToolKind,
    NativeToolPayload, Part, ProviderState, ProviderStateFormat, Role, ToolCall as WireToolCall,
    ToolResult as WireToolResult,
};
use qaqh_types::{ContentBlock, Message};

use super::super::sdk_common::{
    STALE_IMAGE_STUB, stale_image_boundary, tool_result_name, wire_tool_input,
};
use super::super::types::ResponsesCompat;
use super::provider_function_name;

const MEDIA_ATTACHMENT_TEXT: &str = "Attached media from tool result:";

pub(super) fn provider_state_item(item: serde_json::Value) -> Part {
    Part::ProviderItem(mutil_ai::ServerToolItem::new(ProviderState::new(
        ProviderStateFormat::OpenAiResponses,
        item,
    )))
}

fn replay_item(mut item: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = item.as_object_mut() {
        let it = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if (it == "reasoning" || it == "web_search_call") && !obj.contains_key("summary") {
            obj.insert("summary".into(), serde_json::json!([]));
        }

        let malformed_id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| !is_prefixed_item_id(id));
        if malformed_id {
            obj.remove("id");
        }
    }
    item
}

fn is_prefixed_item_id(id: &str) -> bool {
    id.split_once('_')
        .is_some_and(|(prefix, suffix)| !prefix.is_empty() && !suffix.is_empty())
}

fn function_call_from_item(
    item: &serde_json::Value,
    compat: &ResponsesCompat,
) -> Option<WireToolCall> {
    let raw_name = item
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    let name = provider_function_name(raw_name, compat).to_string();
    let input = match item.get("arguments") {
        Some(serde_json::Value::String(s)) => match mutil_ai::lenient::parse(s) {
            Some(v) if v.is_object() => v,
            _ => serde_json::json!({}),
        },
        Some(v) if v.is_object() => v.clone(),
        _ => serde_json::json!({}),
    };
    let mut call = WireToolCall::new(name, input);
    call.id = item
        .get("call_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(call)
}

pub(crate) fn project_responses_messages(
    messages: &[Message],
    compat: &ResponsesCompat,
) -> Vec<WireMessage> {

    let names: HashMap<String, String> = messages
        .iter()
        .filter(|m| m.role == "assistant")
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, .. } => {
                Some((id.clone(), provider_function_name(name, compat).to_string()))
            }
            _ => None,
        })
        .collect();
    let mut out: Vec<WireMessage> = Vec::new();
    let mut pending_tool_attachments: Vec<WireMessage> = Vec::new();
    let mut top_taken = false;
    let mut img_idx: usize = 0;

    let stale_boundary = stale_image_boundary(messages);
    for (msg_index, msg) in messages.iter().enumerate() {
        if msg.role != "tool" && !pending_tool_attachments.is_empty() {
            out.extend(std::mem::take(&mut pending_tool_attachments));
        }
        match msg.role.as_str() {
            "system" => {
                let text = first_text(&msg.content);
                if !top_taken {
                    top_taken = true;
                    out.push(WireMessage::system(text));
                } else {

                    out.push(WireMessage::new(Role::Developer, vec![Part::text(text)]));
                }
            }
            "developer" => {
                let text = first_text(&msg.content);
                out.push(WireMessage::new(Role::Developer, vec![Part::text(text)]));
            }
            "user" => {
                let mut parts: Vec<Part> = Vec::new();
                for b in &msg.content {
                    match b {
                        ContentBlock::Text { text } => parts.push(Part::text(text)),
                        ContentBlock::Image { mime_type, data } => {
                            parts.push(Part::text(format!(
                                "[Image #{}: {}, ~{} bytes — call read_image(image_index={}) to view it yourself]",
                                img_idx, mime_type, data.len(), img_idx
                            )));
                            img_idx += 1;
                        }
                        ContentBlock::ImageRef {
                            mime_type,
                            bytes_len,
                            ..
                        } => {
                            parts.push(Part::text(format!(
                                "[Image #{}: {}, ~{bytes_len} bytes — call read_image(image_index={}) to view it yourself]",
                                img_idx, mime_type, img_idx
                            )));
                            img_idx += 1;
                        }
                        _ => {}
                    }
                }
                if parts.is_empty() {
                    parts.push(Part::text(""));
                }
                out.push(WireMessage::new(Role::User, parts));
            }
            "assistant" => {
                let raw_items: Vec<&serde_json::Value> = msg
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ResponseOutputItem { item } => Some(item),
                        _ => None,
                    })
                    .collect();
                let item_type = |item: &serde_json::Value| -> String {
                    item.get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let has_response_type =
                    |expected: &str| raw_items.iter().any(|item| item_type(item) == expected);
                let mut parts: Vec<Part> = Vec::new();

                let mut calls: Vec<Part> = Vec::new();
                let mut emitted_call_ids: HashSet<String> = HashSet::new();
                let mut raw_call_parts: Vec<Part> = Vec::new();
                let mut raw_call_by_id: HashMap<String, usize> = HashMap::new();

                for item in &raw_items {
                    let sanitized = replay_item((*item).clone());
                    let kind = item_type(&sanitized);
                    if kind == "reasoning" && !compat.echo_reasoning_content {
                        continue;
                    }
                    if let Some(call) = native_call_from_item(&sanitized) {
                        let id = call.call_id.clone();
                        let idx = raw_call_parts.len();
                        raw_call_parts.push(Part::NativeToolCall(call));
                        if !id.is_empty() {
                            raw_call_by_id.entry(id).or_insert(idx);
                        }
                    } else if kind == "function_call" {
                        if let Some(call) = function_call_from_item(&sanitized, compat) {
                            let id = call.id.clone();
                            let idx = raw_call_parts.len();
                            raw_call_parts.push(Part::ToolCall(call));
                            if let Some(id) = id.filter(|s| !s.is_empty()) {
                                raw_call_by_id.entry(id).or_insert(idx);
                            }
                        }
                    } else if matches!(
                        kind.as_str(),
                        "custom_tool_call" | "function_call_output" | "custom_tool_call_output"
                    ) {

                        continue;
                    } else {
                        parts.push(provider_state_item(sanitized));
                    }
                }
                let mut consumed_raw = vec![false; raw_call_parts.len()];

                if compat.echo_reasoning_content && !has_response_type("reasoning") {
                    for b in &msg.content {
                        if let ContentBlock::Reasoning { reasoning, .. } = b
                            && !reasoning.is_empty()
                        {
                            parts.push(provider_state_item(serde_json::json!({
                                "type": "reasoning",
                                "content": [{"type": "reasoning_text", "text": reasoning}],
                                "summary": [],
                            })));
                        }
                    }
                }

                let text_parts: Vec<String> = msg
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } if !text.is_empty() => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                if !text_parts.is_empty() && !has_response_type("message") {
                    for t in text_parts {
                        parts.push(Part::text(t));
                    }
                }

                for b in &msg.content {
                    if let ContentBlock::ToolUse { id, name, input } = b {
                        if !id.is_empty()
                            && let Some(&idx) = raw_call_by_id.get(id.as_str())
                        {
                            if !consumed_raw[idx] {
                                consumed_raw[idx] = true;
                                calls.push(raw_call_parts[idx].clone());
                            }
                            emitted_call_ids.insert(id.clone());
                            continue;
                        }
                        if !id.is_empty() && emitted_call_ids.contains(id.as_str()) {
                            continue;
                        }
                        if compat.apply_patch_freeform && name == "apply_patch" && !id.is_empty() {
                            let raw = input
                                .get("input")
                                .or_else(|| input.get("patch"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            calls.push(Part::NativeToolCall(NativeToolCall {
                                kind: NativeToolKind::Custom,
                                namespace: None,
                                name: "apply_patch".into(),
                                call_id: id.clone(),
                                item_id: None,
                                payload: NativeToolPayload::RawText(raw.to_string()),
                                completion: NativeToolCompletion::Completed,
                                provider_state: None,
                            }));
                            emitted_call_ids.insert(id.clone());
                            continue;
                        }

                        let mut call = WireToolCall::new(
                            provider_function_name(name, compat).to_string(),
                            wire_tool_input(input),
                        );

                        call.id = if id.is_empty() {
                            None
                        } else {
                            emitted_call_ids.insert(id.clone());
                            Some(id.clone())
                        };
                        calls.push(Part::ToolCall(call));
                    }
                }
                for (idx, part) in raw_call_parts.into_iter().enumerate() {
                    if !consumed_raw[idx] {
                        calls.push(part);
                    }
                }

                if compat.echo_web_search_call {
                    for b in &msg.content {
                        if let ContentBlock::WebSearchCall { id, action } = b {
                            let already = raw_items.iter().any(|item| {
                                item_type(item) == "web_search_call"
                                    && item.get("id").and_then(|v| v.as_str()) == Some(id.as_str())
                            });
                            if already {
                                continue;
                            }
                            parts.push(provider_state_item(serde_json::json!({
                                "type": "web_search_call",
                                "id": id,
                                "action": action,
                                "summary": [],
                            })));
                        }
                    }
                }
                if !parts.is_empty() || !calls.is_empty() {
                    parts.extend(calls);
                    out.push(WireMessage::new(Role::Assistant, parts));
                }
            }
            "tool" => {

                let stale = stale_boundary.is_some_and(|boundary| msg_index < boundary);
                let mut dropped = 0usize;
                let mut run: Vec<Part> = Vec::new();
                let mut attachments: Vec<WireMessage> = Vec::new();
                for b in &msg.content {
                    match b {
                        ContentBlock::ToolResult {
                            tool_use_id,
                            result,
                        } => {
                            let name = tool_result_name(&names, msg.name.as_deref(), tool_use_id);
                            let mut tr = WireToolResult::new(
                                if tool_use_id.is_empty() {
                                    None
                                } else {
                                    Some(tool_use_id.clone())
                                },
                                name,
                                result.render_xml_envelope(),
                            );
                            tr.is_error = !result.is_success();
                            run.push(Part::ToolResult(tr));
                        }
                        ContentBlock::Image { mime_type, data } => {
                            if stale {
                                dropped += 1;
                                continue;
                            }
                            attachments.push(WireMessage::new(
                                Role::User,
                                response_media_parts(&mut img_idx, mime_type, data),
                            ));
                        }
                        ContentBlock::ImageRef {
                            sha256, mime_type, ..
                        } => match qaqh_types::image_store::load_image_b64(sha256, mime_type) {
                            _ if stale => {
                                dropped += 1;
                            }
                            Ok(data) => attachments.push(WireMessage::new(
                                Role::User,
                                response_media_parts(&mut img_idx, mime_type, &data),
                            )),
                            Err(e) => log::warn!(
                                "[gate] image {sha256} load failed, dropped from responses request: {e}"
                            ),
                        },
                        _ => {}
                    }
                }
                if !run.is_empty() {
                    if dropped > 0
                        && let Some(Part::ToolResult(tr)) = run.last_mut()
                    {
                        tr.content.push('\n');
                        tr.content.push_str(STALE_IMAGE_STUB);
                    }
                    out.push(WireMessage::new(Role::Tool, run));
                }

                pending_tool_attachments.extend(attachments);
            }
            _ => {}
        }
    }
    if !pending_tool_attachments.is_empty() {
        out.extend(pending_tool_attachments);
    }
    out
}

pub(super) fn native_call_from_item(item: &serde_json::Value) -> Option<NativeToolCall> {
    if item
        .get("status")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|status| status != "completed")
    {
        return None;
    }
    let typ = item.get("type")?.as_str()?;
    let (kind, payload) = match typ {
        "custom_tool_call" => (
            NativeToolKind::Custom,
            NativeToolPayload::RawText(item.get("input")?.as_str()?.to_owned()),
        ),
        "function_call"
            if item.get("namespace").is_some()
                || item.get("qaqh_native_call").and_then(|v| v.as_bool()) == Some(true) =>
        {
            (
                NativeToolKind::Function,
                NativeToolPayload::JsonArguments(item.get("arguments")?.as_str()?.to_owned()),
            )
        }
        _ => return None,
    };
    let call = NativeToolCall {
        kind,
        payload,
        namespace: item
            .get("namespace")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        name: item.get("name")?.as_str()?.to_owned(),
        call_id: item.get("call_id")?.as_str()?.to_owned(),
        item_id: item.get("id").and_then(|v| v.as_str()).map(str::to_owned),
        completion: NativeToolCompletion::Completed,
        provider_state: Some(ProviderState::new(
            ProviderStateFormat::OpenAiResponses,
            item.clone(),
        )),
    };
    call.validate_completed().ok()?;
    Some(call)
}

fn response_media_parts(_img_idx: &mut usize, mime_type: &str, data: &str) -> Vec<Part> {
    vec![
        Part::text(MEDIA_ATTACHMENT_TEXT),
        Part::Image {
            image: ImagePart::base64(mime_type, data),
        },
    ]
}

fn first_text(blocks: &[ContentBlock]) -> String {
    for b in blocks {
        if let ContentBlock::Text { text } = b {
            return text.clone();
        }
    }
    String::new()
}
