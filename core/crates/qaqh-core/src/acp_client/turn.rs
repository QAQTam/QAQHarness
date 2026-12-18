
use qaqh_protocol::{AssistantBlockKind, ToolCallStatus};
use qaqh_session::owner::{SessionOwner, ToolSettlement};

use super::ActiveTurn;

pub(super) async fn flush_segments(owner: &SessionOwner, turn_id: &str, active: &ActiveTurn) {
    for (segment, kind) in [
        (&active.text_block, AssistantBlockKind::Text),
        (&active.reasoning_block, AssistantBlockKind::Reasoning),
    ] {
        if let Some(segment) = segment
            && !segment.text.is_empty()
            && let Err(error) = owner
                .append_assistant_block(&segment.block_id, turn_id, kind, &segment.text)
                .await
        {
            log::error!("[acp] 回合块定稿失败 turn={turn_id}: {error}");
        }
    }
}

pub(super) fn map_tool_status(
    status: &agent_client_protocol::v1::schema::ToolCallStatus,
) -> ToolCallStatus {
    use agent_client_protocol::v1::schema::ToolCallStatus as Acp;
    match status {
        Acp::Pending => ToolCallStatus::Pending,
        Acp::InProgress => ToolCallStatus::Running,
        Acp::Completed => ToolCallStatus::Succeeded,
        Acp::Failed => ToolCallStatus::Failed,
        _ => ToolCallStatus::Pending,
    }
}

pub(crate) fn settlement_for(
    tool_name: &str,
    status: &agent_client_protocol::v1::schema::ToolCallStatus,
    output: Option<String>,
) -> ToolSettlement {
    let mapped = map_tool_status(status);
    let status_text = match mapped {
        ToolCallStatus::Succeeded => "succeeded",
        ToolCallStatus::Failed => "failed",
        ToolCallStatus::Cancelled => "cancelled",
        _ => "succeeded",
    };
    ToolSettlement {
        call_id: String::new(),
        tool_name: tool_name.to_string(),
        args_json: None,
        status: status_text,
        output_text: output,
        output_truncated: false,
        diff_text: None,
        metrics: None,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: None,
        exec_session_id: None,
        interaction_id: None,
    }
}
