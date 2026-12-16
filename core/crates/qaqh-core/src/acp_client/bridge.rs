
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Projection {
    Answer(String),
    Reasoning(String),
    Tool { call_id: String, summary: String },
    Notice(String),
    Ignore,
}

fn chunk_text(chunk: &ContentChunk) -> String {
    match &chunk.content {
        ContentBlock::Text(text) => text.text.clone(),
        _ => String::new(),
    }
}

pub(super) fn project_update(update: &SessionUpdate) -> Projection {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => Projection::Answer(chunk_text(chunk)),
        SessionUpdate::AgentThoughtChunk(chunk) => Projection::Reasoning(chunk_text(chunk)),
        SessionUpdate::ToolCall(call) => {
            let mut parts = vec![call.title.clone()];
            if let Some(name) = &call.name {
                parts.push(name.clone());
            }
            Projection::Tool {
                call_id: call.tool_call_id.to_string(),
                summary: parts.join(" · "),
            }
        }
        SessionUpdate::ToolCallUpdate(update) => {
            let mut parts = Vec::new();
            if let Some(title) = &update.fields.title {
                parts.push(title.clone());
            }
            if let Some(name) = &update.fields.name {
                parts.push(name.clone());
            }
            if let Some(status) = &update.fields.status {
                parts.push(format!("{status:?}"));
            }
            Projection::Tool {
                call_id: update.tool_call_id.to_string(),
                summary: parts.join(" · "),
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
    fn tool_call_projects_to_card() {
        let call = ToolCall::new(ToolCallId::new("call-1"), "读取文件".to_string());
        let update = SessionUpdate::ToolCall(call);
        assert_eq!(
            project_update(&update),
            Projection::Tool {
                call_id: "call-1".into(),
                summary: "读取文件".into(),
            }
        );
    }

    #[test]
    fn tool_call_update_projects_to_card() {
        let update = SessionUpdate::ToolCallUpdate(
            agent_client_protocol::v1::schema::ToolCallUpdate::new(
                ToolCallId::new("call-2"),
                ToolCallUpdateFields::new().title("写入完成".to_string()),
            ),
        );
        assert_eq!(
            project_update(&update),
            Projection::Tool {
                call_id: "call-2".into(),
                summary: "写入完成".into(),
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
