use std::collections::BTreeMap;
use std::time::Duration;

use qaqh_config_schema::provider::Wire;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedModel {
    pub id: String,
    pub display_name: Option<String>,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub image_input: Option<bool>,
    pub tool_calls: Option<bool>,
    pub reasoning: Option<bool>,
    pub reasoning_levels: Vec<String>,
    pub default_reasoning_effort: Option<String>,
}

fn origin_of(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if host_end == 0 {
        return None;
    }
    Some(&url[..scheme.len() + 3 + host_end])
}

fn is_kimi_k3_model(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(lower.as_str());
    tail == "kimi-k3" || tail.starts_with("kimi-k3.") || tail.starts_with("kimi-k3-")
}

fn apply_kimi_model_presets(model: &mut ProbedModel) {
    if is_kimi_k3_model(&model.id) {
        if model.reasoning_levels.is_empty() {
            model.reasoning_levels = vec!["low".into(), "high".into(), "max".into()];
        }
        if model.default_reasoning_effort.is_none() {
            model.default_reasoning_effort = Some("max".into());
        }
        model.reasoning = Some(true);
    }
}

pub fn build_models_url(base_url: &str, wire: Wire) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("base_url 不能为空".to_string());
    }
    if wire == Wire::Messages && crate::gateway::is_kimi_endpoint(trimmed) {
        let origin = origin_of(trimmed)
            .ok_or_else(|| format!("无效的 Kimi base_url：{trimmed}"))?;
        return Ok(format!("{origin}/v1/models"));
    }
    let url = match wire {
        Wire::Chat => {
            let root = trimmed
                .strip_suffix("/chat/completions")
                .unwrap_or(trimmed);
            format!("{root}/models")
        }
        Wire::Responses => {
            let root = trimmed.strip_suffix("/responses").unwrap_or(trimmed);
            format!("{root}/models")
        }
        Wire::Messages => {
            let root = trimmed.strip_suffix("/messages").unwrap_or(trimmed);
            if root.ends_with("/v1") {
                format!("{root}/models")
            } else {
                format!("{root}/v1/models")
            }
        }
        Wire::Gemini => {
            return Err("Gemini 模型探测暂未支持，请手动添加".to_string());
        }
    };
    Ok(url)
}

pub fn parse_models_payload(wire: Wire, body: &str) -> Result<Vec<ProbedModel>, String> {
    parse_models_payload_for_endpoint(wire, body, false)
}

fn parse_models_payload_for_endpoint(
    wire: Wire,
    body: &str,
    kimi_messages: bool,
) -> Result<Vec<ProbedModel>, String> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| format!("上游 /models 返回非 JSON：{error}"))?;
    if value.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = value
            .get("msg")
            .or_else(|| value.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown upstream error");
        return Err(format!("上游 /models 返回错误：{msg}"));
    }

    let mut models = if kimi_messages {
        let Some(items) = value.get("data").and_then(Value::as_array) else {
            return Err("Kimi /v1/models 响应缺少 data 数组".to_string());
        };
        let mut list = parse_openai_list(items);
        for model in &mut list {
            apply_kimi_model_presets(model);
        }
        list
    } else {
        match wire {
            Wire::Chat | Wire::Responses => {
                if let Some(items) = value.get("models").and_then(Value::as_array) {
                    parse_codex_manifest(items)
                } else if let Some(items) = value.get("data").and_then(Value::as_array) {
                    parse_openai_list(items)
                } else {
                    return Err("上游 /models 响应缺少 data 或 models 数组".to_string());
                }
            }
            Wire::Messages => {
                if let Some(items) = value.get("data").and_then(Value::as_array) {
                    parse_anthropic_list(items)
                } else {
                    return Err("Anthropic /v1/models 响应缺少 data 数组".to_string());
                }
            }
            Wire::Gemini => {
                return Err("Gemini 模型探测暂未支持，请手动添加".to_string());
            }
        }
    };

    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

fn parse_codex_manifest(items: &[Value]) -> Vec<ProbedModel> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("supported_in_api").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(id) = obj
            .get("slug")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = obj
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_string);
        let context_window = obj
            .get("context_window")
            .or_else(|| obj.get("max_context_window"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0);
        let image_input = obj
            .get("input_modalities")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
            });
        let reasoning_levels: Vec<String> = obj
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| match entry {
                        Value::String(s) => Some(s.trim().to_string()),
                        Value::Object(m) => m
                            .get("effort")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_string()),
                        _ => None,
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let default_reasoning_effort = obj
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let reasoning = (!reasoning_levels.is_empty() || default_reasoning_effort.is_some())
            .then_some(true);
        let tool_calls = obj
            .get("supports_parallel_tool_calls")
            .and_then(Value::as_bool)
            .or(Some(true));

        out.push(ProbedModel {
            id: id.to_string(),
            display_name,
            context_window,
            max_output_tokens: None,
            image_input,
            tool_calls,
            reasoning,
            reasoning_levels,
            default_reasoning_effort,
        });
    }
    out
}

fn parse_openai_list(items: &[Value]) -> Vec<ProbedModel> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = obj
            .get("name")
            .or_else(|| obj.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_string);
        let context_window = obj
            .get("context_length")
            .or_else(|| obj.get("context_window"))
            .or_else(|| item.pointer("/top_provider/context_length"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0);
        let max_output_tokens = obj
            .get("max_output_tokens")
            .or_else(|| obj.get("max_completion_tokens"))
            .or_else(|| item.pointer("/top_provider/max_completion_tokens"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0);
        let image_input = item
            .pointer("/architecture/input_modalities")
            .or_else(|| obj.get("input_modalities"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
            })
            .or_else(|| obj.get("supports_image_in").and_then(Value::as_bool));
        let supported_params = obj.get("supported_parameters").and_then(Value::as_array);
        let tool_calls = supported_params.map(|arr| {
            arr.iter()
                .any(|v| v.as_str().is_some_and(|s| s == "tools" || s == "tool_choice"))
        });
        let reasoning_levels: Vec<String> = item
            .pointer("/reasoning_efforts/valid_efforts")
            .or_else(|| item.pointer("/think_efforts/valid_efforts"))
            .or_else(|| item.pointer("/reasoning/effort/valid"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let default_reasoning_effort = item
            .pointer("/reasoning_efforts/default_effort")
            .or_else(|| item.pointer("/think_efforts/default_effort"))
            .or_else(|| item.pointer("/reasoning/effort/default"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let reasoning = supported_params
            .map(|arr| {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s == "reasoning" || s == "include_reasoning"))
            })
            .or_else(|| obj.get("supports_reasoning").and_then(Value::as_bool))
            .or_else(|| {
                (!reasoning_levels.is_empty() || default_reasoning_effort.is_some()).then_some(true)
            });

        out.push(ProbedModel {
            id: id.to_string(),
            display_name,
            context_window,
            max_output_tokens,
            image_input,
            tool_calls,
            reasoning,
            reasoning_levels,
            default_reasoning_effort,
        });
    }
    out
}

fn parse_anthropic_list(items: &[Value]) -> Vec<ProbedModel> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = obj
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_string);
        out.push(ProbedModel {
            id: id.to_string(),
            display_name,
            context_window: None,
            max_output_tokens: None,
            image_input: None,
            tool_calls: None,
            reasoning: None,
            reasoning_levels: Vec::new(),
            default_reasoning_effort: None,
        });
    }
    out
}

fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "<REDACTED>")
    }
}

pub async fn probe_models(
    base_url: &str,
    wire: Wire,
    api_key: &str,
    custom_headers: &BTreeMap<String, String>,
) -> Result<Vec<ProbedModel>, String> {
    let kimi_messages = wire == Wire::Messages && crate::gateway::is_kimi_endpoint(base_url);
    let url = build_models_url(base_url, wire)?;
    let mut headers = HeaderMap::new();
    if kimi_messages {
        let val = HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| "API Key 包含无效 HTTP 头字符".to_string())?;
        headers.insert(AUTHORIZATION, val);
    } else {
        match wire {
            Wire::Chat | Wire::Responses => {
                let val = HeaderValue::from_str(&format!("Bearer {api_key}"))
                    .map_err(|_| "API Key 包含无效 HTTP 头字符".to_string())?;
                headers.insert(AUTHORIZATION, val);
            }
            Wire::Messages => {
                let val = HeaderValue::from_str(api_key)
                    .map_err(|_| "API Key 包含无效 HTTP 头字符".to_string())?;
                headers.insert(HeaderName::from_static("x-api-key"), val);
                headers.insert(
                    HeaderName::from_static("anthropic-version"),
                    HeaderValue::from_static(ANTHROPIC_VERSION),
                );
            }
            Wire::Gemini => {
                return Err("Gemini 模型探测暂未支持，请手动添加".to_string());
            }
        }
    }
    for (name, value) in custom_headers {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("无效自定义请求头名：{name}"))?;
        let header_value = HeaderValue::from_str(value)
            .map_err(|_| format!("无效自定义请求头值：{name}"))?;
        headers.insert(header_name, header_value);
    }

    let client = reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .user_agent(qaqh_config_schema::platform::QAQH_USER_AGENT)
        .build()
        .map_err(|error| format!("构建探测 HTTP 客户端失败：{error}"))?;

    let mut resp = client
        .get(&url)
        .headers(headers)
        .send()
        .await
        .map_err(|error| scrub_secret(&format!("请求 {url} 失败：{error}"), api_key))?;

    let status = resp.status();
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|error| scrub_secret(&format!("读取 {url} 响应失败：{error}"), api_key))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(format!("上游 {url} 响应超过 {MAX_RESPONSE_BYTES} 字节上限"));
        }
        buf.extend_from_slice(&chunk);
    }
    let body = String::from_utf8_lossy(&buf);
    if !status.is_success() {
        let snippet: String = scrub_secret(&body, api_key).chars().take(240).collect();
        return Err(format!("上游 {url} 返回 HTTP {status}：{snippet}"));
    }
    parse_models_payload_for_endpoint(wire, &body, kimi_messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_models_url_across_wires() {
        assert_eq!(
            build_models_url("https://open.bigmodel.cn/api/v1/", Wire::Responses).unwrap(),
            "https://open.bigmodel.cn/api/v1/models"
        );
        assert_eq!(
            build_models_url("https://open.bigmodel.cn/api/v1/responses", Wire::Responses).unwrap(),
            "https://open.bigmodel.cn/api/v1/models"
        );
        assert_eq!(
            build_models_url(
                "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions",
                Wire::Chat
            )
            .unwrap(),
            "https://open.bigmodel.cn/api/coding/paas/v4/models"
        );
        assert_eq!(
            build_models_url("https://api.anthropic.com", Wire::Messages).unwrap(),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            build_models_url("https://api.anthropic.com/v1", Wire::Messages).unwrap(),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            build_models_url("https://api.anthropic.com/v1/messages", Wire::Messages).unwrap(),
            "https://api.anthropic.com/v1/models"
        );
        assert!(build_models_url("https://generativelanguage.googleapis.com", Wire::Gemini).is_err());
    }

    #[test]
    fn parses_bigmodel_codex_manifest() {
        let raw = r#"{
            "models": [
                {
                    "slug": "glm-5.4",
                    "display_name": "glm-5.4",
                    "context_window": 1048576,
                    "default_reasoning_level": "max",
                    "input_modalities": ["text", "image"],
                    "supported_in_api": true,
                    "supported_reasoning_levels": [{"effort":"low"},{"effort":"high"},{"effort":"max"}],
                    "supports_parallel_tool_calls": true
                },
                {
                    "slug": "hidden-model",
                    "supported_in_api": false
                }
            ]
        }"#;
        let models = parse_models_payload(Wire::Responses, raw).unwrap();
        assert_eq!(models.len(), 1);
        let m = &models[0];
        assert_eq!(m.id, "glm-5.4");
        assert_eq!(m.display_name, None);
        assert_eq!(m.context_window, Some(1_048_576));
        assert_eq!(m.image_input, Some(true));
        assert_eq!(m.tool_calls, Some(true));
        assert_eq!(m.reasoning, Some(true));
        assert_eq!(m.reasoning_levels, vec!["low", "high", "max"]);
        assert_eq!(m.default_reasoning_effort.as_deref(), Some("max"));
    }

    #[test]
    fn parses_openai_and_openrouter_and_anthropic_lists() {
        let openai = r#"{
            "object": "list",
            "data": [
                {
                    "id": "openrouter/test",
                    "name": "Test Model",
                    "context_length": 200000,
                    "top_provider": {"max_completion_tokens": 16384},
                    "architecture": {"input_modalities": ["text", "image"]},
                    "supported_parameters": ["tools", "reasoning"]
                },
                {"id": "glm-4.7"}
            ]
        }"#;
        let models = parse_models_payload(Wire::Chat, openai).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "glm-4.7");
        assert_eq!(models[1].id, "openrouter/test");
        assert_eq!(models[1].display_name.as_deref(), Some("Test Model"));
        assert_eq!(models[1].context_window, Some(200_000));
        assert_eq!(models[1].max_output_tokens, Some(16_384));
        assert_eq!(models[1].image_input, Some(true));
        assert_eq!(models[1].tool_calls, Some(true));
        assert_eq!(models[1].reasoning, Some(true));

        let anthropic = r#"{
            "data": [
                {"id": "claude-sonnet-4-5", "display_name": "Claude Sonnet 4.5"}
            ]
        }"#;
        let a_models = parse_models_payload(Wire::Messages, anthropic).unwrap();
        assert_eq!(a_models.len(), 1);
        assert_eq!(a_models[0].id, "claude-sonnet-4-5");
        assert_eq!(a_models[0].display_name.as_deref(), Some("Claude Sonnet 4.5"));
    }

    #[test]
    fn fails_closed_on_error_envelope_or_invalid_shape() {
        assert!(parse_models_payload(Wire::Chat, r#"{"success":false,"msg":"bad path"}"#).is_err());
        assert!(parse_models_payload(Wire::Responses, r#"{"unexpected":[]}"#).is_err());
        assert!(parse_models_payload(Wire::Messages, r#"{"models":[]}"#).is_err());
    }

    #[test]
    fn kimi_messages_probes_v1_models_and_fills_k3_effort_presets() {
        assert_eq!(
            build_models_url("https://api.moonshot.cn/anthropic", Wire::Messages).unwrap(),
            "https://api.moonshot.cn/v1/models"
        );
        assert_eq!(
            build_models_url("https://api.moonshot.cn/anthropic/v1/messages", Wire::Messages).unwrap(),
            "https://api.moonshot.cn/v1/models"
        );
        assert_eq!(
            build_models_url("https://evilmoonshot.cn/anthropic", Wire::Messages).unwrap(),
            "https://evilmoonshot.cn/anthropic/v1/models"
        );

        let raw = r#"{
            "object": "list",
            "data": [
                {
                    "id": "kimi-k3.2-flash",
                    "context_length": 1048576,
                    "supports_image_in": true,
                    "supports_reasoning": true,
                    "reasoning_efforts": {
                        "support": true,
                        "valid_efforts": ["low", "medium", "high", "max"],
                        "default_effort": "high"
                    }
                },
                {
                    "id": "kimi-k3.1-pro",
                    "context_length": 1048576,
                    "supports_image_in": true,
                    "supports_reasoning": true
                },
                {
                    "id": "kimi-k2.7-code",
                    "context_length": 262144,
                    "supports_image_in": false,
                    "supports_reasoning": true
                }
            ]
        }"#;
        let models = parse_models_payload_for_endpoint(Wire::Messages, raw, true).unwrap();
        let flash = models.iter().find(|m| m.id == "kimi-k3.2-flash").unwrap();
        assert_eq!(flash.context_window, Some(1_048_576));
        assert_eq!(flash.image_input, Some(true));
        assert_eq!(flash.reasoning, Some(true));
        assert_eq!(
            flash.reasoning_levels,
            vec!["low", "medium", "high", "max"],
            "upstream reasoning_efforts must win over hardcoded preset"
        );
        assert_eq!(flash.default_reasoning_effort.as_deref(), Some("high"));

        let pro = models.iter().find(|m| m.id == "kimi-k3.1-pro").unwrap();
        assert_eq!(pro.reasoning_levels, vec!["low", "high", "max"]);
        assert_eq!(pro.default_reasoning_effort.as_deref(), Some("max"));

        let k2 = models.iter().find(|m| m.id == "kimi-k2.7-code").unwrap();
        assert_eq!(k2.image_input, Some(false));
        assert_eq!(k2.reasoning, Some(true));
        assert!(k2.reasoning_levels.is_empty());
    }
}
