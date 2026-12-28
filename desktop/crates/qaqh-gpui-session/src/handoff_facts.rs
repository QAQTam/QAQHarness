//! handoff 工具调用的机器面解析(从 `store` 拆出的独立子模块)。
//!
//! 主判据 = 机器面 `handed_off === true`;文档正文优先取 args(output 里的同名字段
//! 只作冗余兜底),没有正文不配叫交接。

use qaqh_protocol::{ContentRef, ToolCallView};

use crate::store::HandoffFacts;

/// handoff 工具调用 → 交接事实。主判据 = 机器面 `handed_off === true`;
/// 文档正文优先取 args(output 里的同名字段只作冗余兜底),没有正文不配叫交接。
pub fn handoff_facts(
    tool: &ToolCallView,
    text_of: impl Fn(&ContentRef) -> String,
) -> Option<HandoffFacts> {
    if tool.tool_name.as_str() != "handoff" {
        return None;
    }
    if tool.status != qaqh_protocol::ToolCallStatus::Succeeded {
        return None;
    }
    let args: serde_json::Value = serde_json::from_str(&text_of(tool.args.as_ref()?)).ok()?;
    let doc = args.get("handoff_doc")?.as_str()?.to_string();
    if doc.trim().is_empty() {
        return None;
    }
    let summary = args
        .get("work_summary")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .filter(|text| !text.trim().is_empty());
    let payload = tool
        .output
        .as_ref()
        .and_then(|output| extract_machine_json(&text_of(output)));
    let sealed = payload
        .as_ref()
        .is_some_and(|payload| payload.get("handed_off") == Some(&serde_json::Value::Bool(true)));
    let arg_auto = args.get("auto_continue").and_then(|value| value.as_bool());
    let output_auto = payload
        .as_ref()
        .and_then(|payload| payload.get("auto_continue"))
        .and_then(|value| value.as_bool());
    let string_list = |value: Option<&serde_json::Value>| -> Vec<String> {
        value
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut modified_files = string_list(payload.as_ref().and_then(|p| p.get("modified_files")));
    if modified_files.is_empty() {
        modified_files = string_list(args.get("modified_files"));
    }
    Some(HandoffFacts {
        call_id: tool.tool_call_id.clone(),
        summary,
        doc,
        sealed,
        sealed_at_ms: payload
            .as_ref()
            .and_then(|payload| payload.get("sealed_at_ms"))
            .and_then(|value| value.as_u64()),
        planned_open_at_ms: payload
            .as_ref()
            .and_then(|payload| payload.get("planned_open_at_ms"))
            .and_then(|value| value.as_u64()),
        auto_continue: arg_auto.or(output_auto).unwrap_or(true),
        context_used_tokens: payload
            .as_ref()
            .and_then(|payload| payload.get("context_used_tokens"))
            .and_then(|value| value.as_u64()),
        context_window_tokens: payload
            .as_ref()
            .and_then(|payload| payload.get("context_window_tokens"))
            .and_then(|value| value.as_u64()),
        modified_files,
    })
}

/// 取机器面 JSON(electron handoffPayloadFromOutput 同口径):输出是「前半句
/// 人话 + ```json 机器面」;整段本身是 JSON 也吃;扫平衡对象段,带
/// `handed_off` 的段优先,否则留第一段(文档正文里出现的 JSON 不会带这个键)。
fn extract_machine_json(output: &str) -> Option<serde_json::Value> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(output) {
        return Some(value);
    }
    let bytes = output.as_bytes();
    let mut first = None;
    for start in 0..bytes.len() {
        if bytes[start] != b'{' {
            continue;
        }
        let (mut depth, mut in_string, mut escaped) = (0i32, false, false);
        for (offset, &byte) in bytes[start..].iter().enumerate() {
            if escaped {
                escaped = false;
                continue;
            }
            match byte {
                b'\\' if in_string => escaped = true,
                b'"' => in_string = !in_string,
                b'{' if !in_string => depth += 1,
                b'}' if !in_string => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(slice) = output.get(start..=start + offset)
                            && let Ok(value) = serde_json::from_str::<serde_json::Value>(slice)
                        {
                            let with_seal = value.get("handed_off").is_some();
                            if first.is_none() {
                                first = Some(value.clone());
                            }
                            if with_seal {
                                return Some(value);
                            }
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    first
}
