#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_tool_core::{ToolDef, ToolFunction};

pub const TOOL_NAME: &str = "set_title";

pub const FIELD_TITLE: &str = "title";

pub const MAX_TITLE_CHARS: usize = 60;

fn tool_description() -> String {
    "Name this session for the client's session list. At the start of the session, \
     generate a fitting title from the user's request; you may regenerate it when the \
     task requirements change. A single-line noun phrase of at most 20 characters, no \
     newlines, quotes, or trailing punctuation, describing intent rather than outcome \
     (e.g. \"Daemon startup crash investigation\", not \"Fixed\"). The title is persisted \
     immediately and the turn continues; sessions already named by the user never expose \
     this tool."
        .to_string()
}

#[must_use]
pub fn tool_def() -> ToolDef {
    ToolDef {
        call_type: "function".to_string(),
        function: ToolFunction {
            name: TOOL_NAME.to_string(),
            description: tool_description(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    FIELD_TITLE: {
                        "type": "string",
                        "description": "Session title: single-line noun phrase, at most 20 characters, no newlines, quotes, or trailing punctuation"
                    }
                },
                "required": [FIELD_TITLE]
            }),
        },
    }
}

pub fn should_declare(title: Option<&str>, source: Option<&str>) -> bool {
    title.is_none() || source == Some("auto")
}

pub fn ensure_declared(tools: &mut Option<Vec<ToolDef>>) {
    match tools {
        Some(list) => {
            if !list.iter().any(|tool| tool.function.name == TOOL_NAME) {
                list.push(tool_def());
            }
        }
        None => *tools = Some(vec![tool_def()]),
    }
}

pub fn parse_title(input: &serde_json::Value) -> Result<String, String> {
    let raw = match input.get(FIELD_TITLE) {
        None => return Err(format!("{TOOL_NAME} 缺少 `{FIELD_TITLE}` 字段")),
        Some(serde_json::Value::String(text)) => text,
        Some(_) => return Err(format!("{TOOL_NAME} 的 `{FIELD_TITLE}` 必须是字符串")),
    };
    let title = raw.trim();
    if title.is_empty() {
        return Err(format!("{TOOL_NAME} 的标题不能为空"));
    }
    if title.chars().any(char::is_control) {
        return Err(format!(
            "{TOOL_NAME} 的标题必须是单行，禁止包含换行或控制字符"
        ));
    }
    let count = title.chars().count();
    if count > MAX_TITLE_CHARS {
        return Err(format!(
            "{TOOL_NAME} 的标题过长（{count} 字符，上限 {MAX_TITLE_CHARS}）"
        ));
    }
    Ok(title.to_string())
}

#[must_use]
pub fn success_output(title: &str) -> String {
    format!("已为会话命名：{title}（title_source=auto）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_trims_and_rejects_junk() {
        assert_eq!(
            parse_title(&serde_json::json!({"title": " daemon 崩溃排查 "})).unwrap(),
            "daemon 崩溃排查"
        );
        assert!(parse_title(&serde_json::json!({})).is_err());
        assert!(parse_title(&serde_json::json!({"title": "   "})).is_err());
        assert!(parse_title(&serde_json::json!({"title": 42})).is_err());
        assert!(parse_title(&serde_json::json!({"title": "第一行\n第二行"})).is_err());
        assert!(parse_title(&serde_json::json!({"title": "第一行\r第二行"})).is_err());
        let long = "长".repeat(MAX_TITLE_CHARS + 1);
        assert!(parse_title(&serde_json::json!({"title": long})).is_err());
    }

    #[test]
    fn declare_is_idempotent() {
        let mut tools: Option<Vec<ToolDef>> = None;
        ensure_declared(&mut tools);
        ensure_declared(&mut tools);
        assert_eq!(tools.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn declare_gate_allows_revision_of_auto_titles_only() {
        assert!(should_declare(None, None));
        assert!(should_declare(None, Some("user")));
        assert!(should_declare(Some("模型起的题"), Some("auto")));
        assert!(!should_declare(Some("用户起的题"), Some("user")));
        assert!(!should_declare(Some("来历不明的题"), None));
    }
}
