
use std::collections::{HashMap, HashSet};

use qaqh_tool_core::model::{ContentPart, Message, ServerItem};
use qaqh_tool_core::model::{Reasoning, ToolCall};
use crate::{ChatResponse, NativeToolCall};
use qaqh_config_schema::provider::ProviderUsage;

use crate::usage;

use crate::gateway::{ResponsesCompat};
use super::canonical_function_name;

pub(super) fn freeform_custom_blocks(call: &crate::NativeToolCall) -> Option<Vec<ContentPart>> {
    if call.kind != crate::NativeToolKind::Custom || call.name != "apply_patch" {
        return None;
    }
    call.validate_completed().ok()?;
    let raw = match &call.payload {
        crate::NativeToolPayload::RawText(text) => text.clone(),
        crate::NativeToolPayload::JsonArguments(text) => text.clone(),
    };
    let mut item = call
        .provider_state
        .as_ref()
        .map(|state| state.data.clone())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    item["type"] = "custom_tool_call".into();
    item["name"] = call.name.clone().into();
    item["call_id"] = call.call_id.clone().into();
    item["status"] = "completed".into();
    if let Some(object) = item.as_object_mut() {
        object.remove("qaqh_native_call");
    }
    if let Some(id) = &call.item_id {
        item["id"] = id.clone().into();
    }
    item["input"] = raw.clone().into();
    Some(vec![
        ContentPart::ToolCall(ToolCall {
            id: Some(call.call_id.clone()),
            name: call.name.clone(),
            arguments: serde_json::json!({ "input": raw }),
            provider_state: None,
        }),
        ContentPart::ServerItem(ServerItem::responses(item)),
    ])
}

fn ids_could_be_alias(a: &str, b: &str) -> bool {
    a.is_empty() || b.is_empty() || (a.starts_with("fc_") != b.starts_with("fc_"))
}

fn reconcile_one_streamed_tool_call(
    blocks: &mut Vec<ContentPart>,
    id: String,
    name: String,
    args: String,
) {
    if name.is_empty() {
        return;
    }
    let parsed: Option<serde_json::Value> = crate::lenient::parse(&args);
    let input = match parsed {

        Some(v) if v.is_object() => v,
        _ => {
            let covered = if !id.is_empty() && !id.starts_with("fc_") {
                blocks.iter().any(|b| {
                    matches!(b, ContentPart::ToolCall(ToolCall { id: Some(known_id), .. }) if known_id == &id)
                })
            } else {
                blocks.iter().any(|b| {
                    matches!(b, ContentPart::ToolCall(ToolCall { name: known_name, .. }) if known_name == &name)
                })
            };
            if covered {

                log::warn!(
                    "Responses 收口流条目参数损坏(name={name:?},args_head={:?})且终态已带对应调用，按重复丢弃",
                    args.chars().take(80).collect::<String>()
                );
                return;
            }
            log::warn!(
                "Responses 收口流条目参数损坏(name={name:?},args_head={:?})，按 Null 参数收口交 runtime 如实报错",
                args.chars().take(80).collect::<String>()
            );
            serde_json::Value::Null
        }
    };
    let duplicate = blocks.iter().any(|block| match block {
        ContentPart::ToolCall(ToolCall {
            id: known_id,
            name: known_name,
            arguments: known_input,
            ..
        }) => {
            if known_name != &name {
                return false;
            }
            let known_id = known_id.as_deref().unwrap_or("");
            known_id == id || (ids_could_be_alias(known_id, &id) && known_input == &input)
        }
        _ => false,
    });
    if duplicate {
        return;
    }
    log::warn!("Responses 收口缺 function_call(id={id:?},name={name:?})，按流补齐");
    blocks.push(ContentPart::ToolCall(ToolCall {
        id: Some(id),
        name,
        arguments: input,
        provider_state: None,
    }));
}

pub(super) fn reconcile_streamed_tool_calls(
    blocks: &mut Vec<ContentPart>,
    streamed: &HashMap<usize, (String, String, String)>,
) {
    let mut sorted: Vec<(usize, String, String, String)> = streamed
        .iter()
        .map(|(index, (id, name, args))| (*index, id.clone(), name.clone(), args.clone()))
        .collect();
    sorted.sort_by_key(|(index, _, _, _)| *index);
    for (_index, id, name, args) in sorted {
        reconcile_one_streamed_tool_call(blocks, id, name, args);
    }
}

fn adapt_or_freeform_native(call: &NativeToolCall) -> anyhow::Result<Vec<ContentPart>> {
    if let Some(freeform) = freeform_custom_blocks(call) {
        return Ok(freeform);
    }
    adapt_native(call)
}

fn adapt_native(_call: &NativeToolCall) -> anyhow::Result<Vec<ContentPart>> {
    Err(anyhow::anyhow!(
        "native tool call requires an explicit tool plan"
    ))
}

pub(super) fn assemble_terminal_blocks(
    response: &ChatResponse,
    streamed_tools: &HashMap<usize, (String, String, String)>,
    native_calls: HashMap<usize, NativeToolCall>,
    compat: &ResponsesCompat,
) -> anyhow::Result<Vec<ContentPart>> {
    let mapping_compat = compat.clone();

    let mut blocks: Vec<ContentPart> = Vec::new();
    let mut seen_native_ids: HashSet<String> = HashSet::new();

    for part in &response.message.parts {
        match part {
            ContentPart::Text { text, .. } => {
                if !text.is_empty() {
                    blocks.push(ContentPart::text(text));
                }
            }
            ContentPart::Reasoning(r) => {
                let kind = r.kind;
                let t = r
                    .text
                    .clone()
                    .or_else(|| r.summary.clone())
                    .filter(|s| !s.is_empty());
                if let (true, Some(reasoning)) = (kind.is_displayable(), t) {
                    blocks.push(ContentPart::Reasoning(Reasoning {
                        kind,
                        summary: None,
                        text: Some(reasoning),
                        state: None,
                    }));
                }
            }
            ContentPart::ToolCall(call) => {
                let id = call.id.clone().unwrap_or_default();
                let name = canonical_function_name(&call.name, &mapping_compat);
                blocks.push(ContentPart::ToolCall(ToolCall {
                    id: (!id.is_empty()).then_some(id),
                    name,
                    arguments: call.arguments.clone(),
                    provider_state: None,
                }));
            }
            ContentPart::NativeToolCall(call) => {
                if !seen_native_ids.insert(call.call_id.clone()) {
                    continue;
                }
                blocks.extend(adapt_or_freeform_native(&call)?);
            }
            ContentPart::ServerItem(item) => {
                let data = item.provider_state.data.clone();
                if data.get("type").and_then(|v| v.as_str()) == Some("web_search_call") {
                    let id = data
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let action = data
                        .get("action")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({"type": "search"}));
                    blocks.push(ContentPart::WebSearchCall { id, action });
                }
                blocks.push(ContentPart::ServerItem(ServerItem::responses(data)));
            }
            ContentPart::ToolResult {
                tool_use_id,
                name,
                result,
            } => {
                blocks.push(ContentPart::ToolResult {
                    tool_use_id: tool_use_id.clone(),
                    name: name.clone(),
                    result: result.clone(),
                });
            }
            _ => {}
        }
    }

    if let Some(output) = response
        .raw
        .get("output")
        .or_else(|| response.raw.get("response").and_then(|r| r.get("output")))
        .and_then(|o| o.as_array())
    {
        for item in output {
            let has_encrypted = item.get("encrypted_content").is_some();
            let it_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if !has_encrypted
                && matches!(it_type, "function_call" | "custom_tool_call" | "message")
            {
                continue;
            }
            let already = blocks.iter().any(|b| {
                matches!(b, ContentPart::ServerItem(existing) if existing.payload() == item)
            });
            if !already {
                blocks.push(ContentPart::ServerItem(ServerItem::responses(item.clone())));
            }
        }
    }

    let native_ids: HashSet<&str> = response
        .message
        .parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::NativeToolCall(call) => Some(call.call_id.as_str()),
            _ => None,
        })
        .chain(native_calls.values().map(|call| call.call_id.as_str()))
        .collect();
    let ordinary_streamed: HashMap<usize, (String, String, String)> = streamed_tools
        .iter()
        .filter(|(_, (id, _, _))| !native_ids.contains(id.as_str()))
        .map(|(index, value)| (*index, value.clone()))
        .collect();
    let mut unseen_native: Vec<(usize, NativeToolCall)> = native_calls
        .into_iter()
        .filter(|(_, call)| !seen_native_ids.contains(&call.call_id))
        .collect();
    unseen_native.sort_by_key(|(index, _)| *index);

    if unseen_native.is_empty() {
        reconcile_streamed_tool_calls(&mut blocks, &ordinary_streamed);
        return Ok(blocks);
    }

    enum StreamedFallback {
        Ordinary(String, String, String),
        Native(NativeToolCall),
    }
    let mut fallback: Vec<(usize, StreamedFallback)> = ordinary_streamed
        .into_iter()
        .map(|(index, (id, name, args))| (index, StreamedFallback::Ordinary(id, name, args)))
        .chain(
            unseen_native
                .into_iter()
                .map(|(index, call)| (index, StreamedFallback::Native(call))),
        )
        .collect();
    fallback.sort_by_key(|(index, _)| *index);
    for (_, entry) in fallback {
        match entry {
            StreamedFallback::Ordinary(id, name, args) => {
                reconcile_one_streamed_tool_call(&mut blocks, id, name, args);
            }
            StreamedFallback::Native(call) => {
                if seen_native_ids.insert(call.call_id.clone()) {
                    blocks.extend(adapt_or_freeform_native(&call)?);
                }
            }
        }
    }

    Ok(blocks)
}

pub(super) struct IncompleteTerminal {
    pub stop_reason: Option<String>,
    pub usage: Option<ProviderUsage>,
    pub raw_message: Message,
    pub is_failed: bool,
    pub failure_message: String,
}

pub(super) fn interpret_provider_stream(
    raw: &str,
    compat: &ResponsesCompat,
) -> Option<IncompleteTerminal> {
    let event: serde_json::Value = serde_json::from_str(raw).ok()?;
    let typ = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let response = event.get("response")?;
    if typ == "response.failed" || typ == "error" {
        let message = response
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("response failed")
            .to_string();
        return Some(IncompleteTerminal {
            stop_reason: None,
            usage: None,
            raw_message: empty_assistant(),
            is_failed: true,
            failure_message: message,
        });
    }
    if typ != "response.incomplete" {
        return None;
    }
    let stop_reason = response
        .get("incomplete_details")
        .and_then(|d| d.get("reason"))
        .and_then(|v| v.as_str())
        .map(String::from);
    let mut blocks: Vec<ContentPart> = Vec::new();
    if let Some(output) = response.get("output").and_then(|o| o.as_array()) {
        for item in output {
            let it = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match it {

                "message" | "reasoning" => {}
                "function_call" => {
                    let id = item
                        .get("call_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let name = canonical_function_name(raw_name, compat);
                    let input = item
                        .get("arguments")
                        .and_then(|v| v.as_str())

                        .and_then(crate::lenient::parse)
                        .unwrap_or(serde_json::Value::Null);
                    if !id.is_empty() && !name.is_empty() {
                        blocks.push(ContentPart::ToolCall(ToolCall {
                            id: Some(id),
                            name,
                            arguments: input,
                            provider_state: None,
                        }));
                    }
                    if item.get("namespace").is_some() || item.get("encrypted_content").is_some() {
                        blocks.push(ContentPart::ServerItem(ServerItem::responses(item.clone())));
                    }
                    continue;
                }
                "custom_tool_call" => {
                    let id = item
                        .get("call_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_input = item.get("input").and_then(|v| v.as_str()).unwrap_or("");
                    let status = item.get("status").and_then(|v| v.as_str());
                    if !id.is_empty() && !name.is_empty() {
                        if status != Some("in_progress")
                            && status != Some("incomplete")
                            && !raw_input.is_empty()
                            && name == "apply_patch"
                        {
                            blocks.push(ContentPart::ToolCall(ToolCall {
                                id: Some(id),
                                name,
                                arguments: serde_json::json!({ "input": raw_input }),
                                provider_state: None,
                            }));
                            blocks.push(ContentPart::ServerItem(ServerItem::responses(item.clone())));
                        } else {
                            blocks.push(ContentPart::ToolCall(ToolCall {
                                id: Some(id),
                                name,
                                arguments: serde_json::Value::Null,
                                provider_state: None,
                            }));
                        }
                    }
                    continue;
                }
                "web_search_call" => {
                    let id = item
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let action = item
                        .get("action")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({"type": "search"}));
                    blocks.push(ContentPart::WebSearchCall { id, action });
                }
                _ => {}
            }
            blocks.push(ContentPart::ServerItem(ServerItem::responses(item.clone())));
        }
    }
    let usage = response.get("usage").map(|u| {
        let input_tokens = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let output_tokens = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let cached_opt = u
            .pointer("/input_tokens_details/cached_tokens")
            .and_then(|v| v.as_u64())
            .or_else(|| {
                u.pointer("/prompt_tokens_details/cached_tokens")
                    .and_then(|v| v.as_u64())
            })
            .or_else(|| u.get("cache_read_input_tokens").and_then(|v| v.as_u64()))
            .or_else(|| u.get("prompt_cache_hit_tokens").and_then(|v| v.as_u64()))
            .or_else(|| u.get("cached_tokens").and_then(|v| v.as_u64()));
        let cached = cached_opt.unwrap_or(0) as u32;
        let reported = cached_opt.is_some();
        usage::normalize(
            usage::UsageSeed {
                prompt_tokens: input_tokens,
                completion_tokens: output_tokens,
                total_tokens: u
                    .get("total_tokens")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32),
                cache_hit_tokens: cached,
                cache_miss_tokens: if reported {
                    input_tokens.saturating_sub(cached)
                } else {
                    0
                },
                cache_reported: reported,
                reasoning_tokens: u
                    .get("output_tokens_details")
                    .and_then(|d| d.get("reasoning_tokens"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
            },
            Some(u),
        )
    });
    Some(IncompleteTerminal {
        stop_reason,
        usage,
        raw_message: Message::new(crate::Role::Assistant, blocks),
        is_failed: false,
        failure_message: String::new(),
    })
}

fn empty_assistant() -> Message {
    Message::new(crate::Role::Assistant, Vec::new())
}
