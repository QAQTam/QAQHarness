use super::*;
use agent_client_protocol::v1::schema::ToolKind;
use qaqh_protocol::ContentRef;
pub(super) async fn resolve_output(client: &Client, output: Option<&ContentRef>) -> String {
    match output {
        None => String::new(),
        Some(ContentRef::Inline { text }) => text.clone(),
        Some(ContentRef::Windowed { preview, .. }) => preview.clone(),
        Some(ContentRef::Blob { hash, .. }) => match client.fetch_blob(hash).await {
            Ok(bytes) => match String::from_utf8(bytes.to_vec()) {
                Ok(text) => text,
                Err(error) => format!("[binary output: {} bytes]", error.into_bytes().len()),
            },
            Err(_) => "[output unavailable]".to_owned(),
        },
    }
}

pub(super) fn inline_args(args: Option<&ContentRef>) -> Option<serde_json::Value> {
    match args {
        Some(ContentRef::Inline { text }) => serde_json::from_str(text).ok(),
        _ => None,
    }
}

pub(super) fn output_tail(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.get(start..).unwrap_or(text)
}

pub(super) fn tool_kind(tool_name: &str) -> ToolKind {
    let name = tool_name.to_ascii_lowercase();
    if name.contains("search")
        || name.contains("grep")
        || name.contains("glob")
        || name.contains("find")
    {
        ToolKind::Search
    } else if name.contains("read") || name.contains("list") || name.contains("open") {
        ToolKind::Read
    } else if name.contains("write")
        || name.contains("edit")
        || name.contains("patch")
        || name.contains("apply")
        || name.contains("create")
    {
        ToolKind::Edit
    } else if name.contains("delete") || name.contains("remove") {
        ToolKind::Delete
    } else if name.contains("move") || name.contains("rename") {
        ToolKind::Move
    } else if name.contains("fetch") || name.contains("http") || name.contains("download") {
        ToolKind::Fetch
    } else if name.contains("think") || name.contains("plan") || name.contains("todo") {
        ToolKind::Think
    } else if name.contains("exec")
        || name.contains("bash")
        || name.contains("shell")
        || name.contains("cmd")
        || name.contains("pty")
        || name.contains("run")
    {
        ToolKind::Execute
    } else {
        ToolKind::Other
    }
}

pub(super) const TITLE_KEYS: [&str; 7] = [
    "path", "command", "file", "url", "query", "pattern", "skill",
];

pub(super) fn tool_title(tool_name: &str, args: Option<&serde_json::Value>) -> String {
    let Some(serde_json::Value::Object(fields)) = args else {
        return tool_name.to_owned();
    };
    for key in TITLE_KEYS {
        if let Some(serde_json::Value::String(value)) = fields.get(key) {
            let value: String = value.chars().take(96).collect();
            return format!("{tool_name}: {value}");
        }
    }
    tool_name.to_owned()
}
