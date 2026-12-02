
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub call_type: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

fn normalize_arguments(v: Option<&serde_json::Value>) -> String {
    match v {
        None => "{}".to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

pub fn parse_tool_calls(tcs: &serde_json::Value) -> Vec<ToolCall> {
    let arr = match tcs.as_array() {
        Some(a) => a,
        None => return vec![],
    };
    arr.iter()
        .filter_map(|tc| {
            let id = tc.get("id").and_then(|i| i.as_str()).unwrap_or("");
            let (name, arguments) = if let Some(func) = tc.get("function") {
                let n = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
                (n, normalize_arguments(func.get("arguments")))
            } else {
                let n = tc.get("name").and_then(|v| v.as_str()).unwrap_or("");
                (n, normalize_arguments(tc.get("arguments")))
            };
            if id.is_empty() || name.is_empty() {
                return None;
            }
            Some(ToolCall {
                id: id.to_string(),
                call_type: "function".to_string(),
                function: FunctionCall {
                    name: name.to_string(),
                    arguments: arguments.to_string(),
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_openai_shape_is_normalized() {
        let raw = serde_json::json!([
            {"id": "call_1", "type": "function",
             "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}},
        ]);
        let parsed = parse_tool_calls(&raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "call_1");
        assert_eq!(parsed[0].function.name, "read");
        assert_eq!(parsed[0].function.arguments, "{\"path\":\"a.rs\"}");
        assert_eq!(parsed[0].call_type, "function");
    }

    #[test]
    fn flat_shape_is_normalized() {
        let raw = serde_json::json!([
            {"id": "call_2", "name": "exec", "arguments": "{\"command\":\"ls\"}"},
        ]);
        let parsed = parse_tool_calls(&raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].function.name, "exec");
    }

    #[test]
    fn malformed_entries_are_skipped_without_poisoning_the_batch() {
        let raw = serde_json::json!([
            {"id": "", "name": "no_id"},
            {"name": "no_id_field"},
            {"id": "ok", "function": {"name": "", "arguments": "{}"}},
            {"id": "ok2", "function": {"name": "read", "arguments": "{}"}},
        ]);
        let parsed = parse_tool_calls(&raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "ok2");
    }

    #[test]
    fn non_array_input_yields_empty() {
        assert!(parse_tool_calls(&serde_json::json!(null)).is_empty());
        assert!(parse_tool_calls(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn object_form_arguments_are_preserved_verbatim() {
        let raw = serde_json::json!([
            {"id": "c1", "name": "apply_patch",
             "arguments": {"patch": "*** Begin Patch\n*** Update File: a.rs"}}
        ]);
        let parsed = parse_tool_calls(&raw);
        assert_eq!(parsed.len(), 1);
        let v: serde_json::Value =
            serde_json::from_str(&parsed[0].function.arguments).expect("仍是合法 JSON");
        assert_eq!(v["patch"], "*** Begin Patch\n*** Update File: a.rs");
    }

    #[test]
    fn non_object_non_string_arguments_pass_through_without_fabrication() {
        let raw = serde_json::json!([
            {"id": "c1", "name": "apply_patch", "arguments": null}
        ]);
        let parsed = parse_tool_calls(&raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].function.arguments, "null");
    }
}
