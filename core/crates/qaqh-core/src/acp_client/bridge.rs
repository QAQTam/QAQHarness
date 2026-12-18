
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate, ToolCallStatus,
    ToolCallUpdate, ToolCallContent,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Projection {
    Answer(String),
    Reasoning(String),
    ToolStart {
        call_id: String,
        title: String,
        kind: String,
    },
    ToolUpdate {
        call_id: String,
        title: Option<String>,
        status: Option<ToolCallStatus>,
        output: Option<String>,
    },
    Notice(String),
    Ignore,
}

fn chunk_text(chunk: &ContentChunk) -> String {
    match &chunk.content {
        ContentBlock::Text(text) => text.text.clone(),
        _ => String::new(),
    }
}

fn tool_output_from_fields(update: &ToolCallUpdate) -> Option<String> {
    let content = update.fields.content.as_ref()?;
    let mut parts = Vec::new();
    for item in content {
        match item {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => parts.push(text.text.clone()),
                _ => {}
            },
            ToolCallContent::Diff(diff) => {
                parts.push(diff.new_text.clone());
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn tool_kind_label(kind: &agent_client_protocol::v1::schema::ToolKind) -> String {
    format!("{kind:?}").to_ascii_lowercase()
}

pub(super) fn project_update(update: &SessionUpdate) -> Projection {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => Projection::Answer(chunk_text(chunk)),
        SessionUpdate::AgentThoughtChunk(chunk) => Projection::Reasoning(chunk_text(chunk)),
        SessionUpdate::ToolCall(call) => Projection::ToolStart {
            call_id: call.tool_call_id.to_string(),
            title: call.title.clone(),
            kind: tool_kind_label(&call.kind),
        },
        SessionUpdate::ToolCallUpdate(update) => {
            let title = update.fields.title.clone().or_else(|| update.fields.name.clone());
            let output = tool_output_from_fields(update);
            Projection::ToolUpdate {
                call_id: update.tool_call_id.to_string(),
                title,
                status: update.fields.status.clone(),
                output,
            }
        }
        SessionUpdate::Plan(plan) => Projection::Notice(format!(
            "ACP 计划（{} 项）",
            plan.entries.len()
        )),
        _ => Projection::Ignore,
    }
}

pub(super) fn notification_matches(notification: &SessionNotification, active: &str) -> bool {
    notification.session_id.to_string() == active
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        ContentBlock, Plan, TextContent, ToolCall, ToolCallId, ToolCallUpdateFields,
    };

    fn text_chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text.to_string())))
    }

    #[test]
    fn agent_chunk_projects_to_answer() {
        let update = SessionUpdate::AgentMessageChunk(text_chunk("hello"));
        assert_eq!(project_update(&update), Projection::Answer("hello".into()));
    }

    #[test]
    fn thought_chunk_projects_to_reasoning() {
        let update = SessionUpdate::AgentThoughtChunk(text_chunk("thinking"));
        assert_eq!(
            project_update(&update),
            Projection::Reasoning("thinking".into())
        );
    }

    #[test]
    fn tool_call_projects_to_tool_start() {
        let call = ToolCall::new(ToolCallId::new("call-1"), "读取文件".to_string());
        let update = SessionUpdate::ToolCall(call);
        assert_eq!(
            project_update(&update),
            Projection::ToolStart {
                call_id: "call-1".into(),
                title: "读取文件".into(),
                kind: "other".into(),
            }
        );
    }

    #[test]
    fn tool_call_update_projects_to_tool_update() {
        let update = SessionUpdate::ToolCallUpdate(
            agent_client_protocol::v1::schema::ToolCallUpdate::new(
                ToolCallId::new("call-2"),
                ToolCallUpdateFields::new()
                    .title("写入完成".to_string())
                    .status(ToolCallStatus::Completed),
            ),
        );
        assert_eq!(
            project_update(&update),
            Projection::ToolUpdate {
                call_id: "call-2".into(),
                title: Some("写入完成".into()),
                status: Some(ToolCallStatus::Completed),
                output: None,
            }
        );
    }

    #[test]
    fn plan_projects_to_notice() {
        let update = SessionUpdate::Plan(Plan::new(vec![]));
        assert_eq!(
            project_update(&update),
            Projection::Notice("ACP 计划（0 项）".into())
        );
    }
}
