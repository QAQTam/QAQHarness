use serde_json::Value;

pub struct PtcToolDecl {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn render_key(name: &str) -> String {
    if is_ident(name) {
        name.to_string()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
    }
}

fn pad(indent: usize) -> String {
    "  ".repeat(indent)
}

fn collapse_doc(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("*/", "*\\/")
}

fn field_doc(node: &Value) -> Option<String> {
    if let Some(desc) = node
        .get("description")
        .and_then(Value::as_str)
        .map(collapse_doc)
        .filter(|s| !s.is_empty())
    {
        return Some(desc);
    }
    let min = node.get("minimum").and_then(Value::as_i64);
    let max = node.get("maximum").and_then(Value::as_i64);
    match (min, max) {
        (Some(lo), Some(hi)) => Some(format!("Range: {lo}..={hi}")),
        (Some(lo), None) => Some(format!("Min: {lo}")),
        (None, Some(hi)) => Some(format!("Max: {hi}")),
        (None, None) => None,
    }
}

fn resolve_ref<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
        return node;
    };
    let Some(tail) = reference.strip_prefix("#/") else {
        return node;
    };
    let mut cursor = root;
    for part in tail.split('/') {
        match cursor.get(part) {
            Some(next) => cursor = next,
            None => return node,
        }
    }
    cursor
}

fn scalar_type_name(ty: &str) -> Option<&'static str> {
    match ty {
        "string" => Some("string"),
        "integer" | "number" => Some("number"),
        "boolean" => Some("boolean"),
        "null" => Some("null"),
        _ => None,
    }
}

fn render_type(root: &Value, node: &Value, indent: usize, depth: usize) -> String {
    if depth > 5 {
        return "JsonValue".to_string();
    }
    let resolved = resolve_ref(root, node);
    if let Some(const_val) = resolved.get("const") {
        return serde_json::to_string(const_val).unwrap_or_else(|_| "JsonValue".to_string());
    }
    if let Some(enum_vals) = resolved.get("enum").and_then(Value::as_array) {
        let parts: Vec<String> = enum_vals
            .iter()
            .filter_map(|v| serde_json::to_string(v).ok())
            .collect();
        if !parts.is_empty() {
            return parts.join(" | ");
        }
    }
    for union_key in ["anyOf", "oneOf"] {
        if let Some(variants) = resolved.get(union_key).and_then(Value::as_array) {
            let mut parts = Vec::new();
            for variant in variants {
                let rendered = render_type(root, variant, indent, depth + 1);
                if !parts.contains(&rendered) {
                    parts.push(rendered);
                }
            }
            if !parts.is_empty() {
                return parts.join(" | ");
            }
        }
    }
    if let Some(type_arr) = resolved.get("type").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in type_arr {
            if let Some(s) = item.as_str() {
                let rendered = match scalar_type_name(s) {
                    Some(scalar) => scalar.to_string(),
                    None if s == "array" => render_array(root, resolved, indent, depth),
                    None if s == "object" => render_object(root, resolved, indent, depth),
                    None => "JsonValue".to_string(),
                };
                if !parts.contains(&rendered) {
                    parts.push(rendered);
                }
            }
        }
        if !parts.is_empty() {
            return parts.join(" | ");
        }
    }
    match resolved.get("type").and_then(Value::as_str) {
        Some(s) if scalar_type_name(s).is_some() => scalar_type_name(s).unwrap_or("JsonValue").to_string(),
        Some("array") => render_array(root, resolved, indent, depth),
        Some("object") | None if resolved.get("properties").is_some() => {
            render_object(root, resolved, indent, depth)
        }
        Some("object") => "Record<string, JsonValue>".to_string(),
        _ => "JsonValue".to_string(),
    }
}

fn render_array(root: &Value, node: &Value, indent: usize, depth: usize) -> String {
    let item_ty = node
        .get("items")
        .map(|item| render_type(root, item, indent, depth + 1))
        .unwrap_or_else(|| "JsonValue".to_string());
    if item_ty.contains(" | ") || item_ty.contains('\n') {
        format!("Array<{item_ty}>")
    } else {
        format!("{item_ty}[]")
    }
}

fn render_object(root: &Value, node: &Value, indent: usize, depth: usize) -> String {
    let props = node
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if props.is_empty() {
        return "Record<string, JsonValue>".to_string();
    }
    let required: Vec<&str> = node
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    let mut lines = Vec::new();
    for k in keys {
        if k.as_str() == "description" {
            continue;
        }
        let prop = &props[k];
        let opt = if required.contains(&k.as_str()) {
            ""
        } else {
            "?"
        };
        let ty = render_type(root, prop, indent + 1, depth + 1);
        if let Some(doc) = field_doc(prop) {
            lines.push(format!("{}/** {doc} */", pad(indent + 1)));
        }
        lines.push(format!("{}{}{opt}: {ty};", pad(indent + 1), render_key(k)));
    }
    if lines.is_empty() {
        "{}".to_string()
    } else {
        format!("{{\n{}\n{}}}", lines.join("\n"), pad(indent))
    }
}

pub fn render_ptc_sdk_instructions(tools: &[PtcToolDecl]) -> String {
    let mut sorted: Vec<&PtcToolDecl> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));

    let mut out = String::from(
        "## Code Mode (PTC) via `run_code`\n\
         Use `run_code` to batch multiple tool calls, loop, filter, and branch on `ToolCallError` in a single turn. The wrapped tools below are ONLY callable inside `run_code` via `await tools.<name>(args)` — calling them as top-level tools will fail.\n\
         - `code` is the body of `async function __qaq_main__(tools, state, console)` (erasable TypeScript; `return` and `console.log` emit output; console output is capped at 12 KiB and the full report at 16k chars — filter/slice inside JS instead of dumping multiple raw files).\n\
         - Tool arguments must be a plain JSON object (e.g. `{ ... }`). Every call resolves to its rendered text output (`string`, or parsed JSON if the tool returned JSON) — do NOT assume `.content` / `.output` wrapper fields.\n\
         - Independent read-only calls (`read`, `glob`, `grep`) run concurrently under `Promise.all` / `Promise.allSettled`; mutating/exec calls run sequentially under an exclusive barrier.\n\
         - Aggregate aggressively: do a whole multi-step exploration/edit in ONE `run_code` rather than one call per step; group independent reads under `Promise.all`/`Promise.allSettled`.\n\
         - Only `return`ed values and `console.log` output appear in the result. `await tools.<name>(...)` without returning/logging yields no visible data — always `return` or `console.log` the result you need (a run with subcalls but no output gets a `did you forget to return?` hint).\n\
         - Recover selectively: `retryable=false` with stage `Permission`/`ArgsDecode` means fix arguments or ask the user — do NOT blind-retry; `Transport`/`Resource` errors may be retried; let fatal errors propagate.\n\
         - `state` is model-owned working memory, not durable storage. It persists across turns until `reset: true` or a timeout/cancel/limit/OOM (flagged `[state_reset: true]`). A JS/tool exception KEEPS state but marks every key unverified: the result lists top-level keys changed as a clue only (nested changes are not tracked) — use `reset: true` if you cannot trust it. `state` is NOT inherited after a session fork/handoff or context compaction.\n\
         - Failed tool calls reject with `ToolCallError { name: \"ToolCallError\", tool, stage, code, retryable, detail, hint, message }`; use `try/catch` or `Promise.allSettled` to recover selectively, or let fatal errors propagate.\n\
         - For large or complex multi-line file writes, keep strings simple or pass directly to `tools.write` to avoid fragile nested JS escaping.\n\n\
         ```ts\n\
         type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };\n\
         declare class ToolCallError extends Error {\n\
           readonly name: \"ToolCallError\";\n\
           readonly tool: string;\n\
           readonly stage: string;\n\
           readonly code: string;\n\
           readonly retryable: boolean;\n\
           readonly detail: Record<string, JsonValue>;\n\
           readonly hint?: string;\n\
         }\n\
         declare const state: Record<string, any>;\n\
         declare const tools: {\n",
    );

    for t in sorted {
        let doc = collapse_doc(&t.description);
        out.push_str(&format!("  /** {doc} */\n"));
        let param_ty = render_type(&t.input_schema, &t.input_schema, 1, 0);
        out.push_str(&format!(
            "  {}(args: {param_ty}): Promise<string | JsonValue>;\n",
            render_key(&t.name)
        ));
    }
    out.push_str("};\n```");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_field_descriptions_nullable_types_and_refs() {
        let decl = PtcToolDecl {
            name: "exec_command".to_string(),
            description: "Run a shell command.".to_string(),
            input_schema: json!({
                "type": "object",
                "$defs": {
                    "ShellName": {
                        "type": "string",
                        "enum": ["bash", "zsh", "sh"]
                    }
                },
                "required": ["cmd"],
                "properties": {
                    "cmd": {
                        "type": "string",
                        "description": "Command string."
                    },
                    "yield_time_ms": {
                        "type": ["integer", "null"],
                        "description": "Wait ms (250..=30000)."
                    },
                    "shell": {
                        "anyOf": [
                            { "$ref": "#/$defs/ShellName" },
                            { "type": "null" }
                        ],
                        "description": "Wrapper shell."
                    },
                    "description": {
                        "type": "string",
                        "description": "UI summary."
                    }
                }
            }),
        };
        let rendered = render_ptc_sdk_instructions(&[decl]);
        assert!(rendered.contains("/** Wait ms (250..=30000). */"), "{rendered}");
        assert!(rendered.contains("yield_time_ms?: number | null;"), "{rendered}");
        assert!(rendered.contains("\"bash\" | \"zsh\" | \"sh\" | null"), "{rendered}");
        assert!(!rendered.contains("description?:"), "{rendered}");
    }
}
