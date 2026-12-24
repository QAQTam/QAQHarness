use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use agent_client_protocol::v1::schema::{
    Content, ContentBlock, PermissionOption,
    PermissionOptionId, PermissionOptionKind,
    RequestPermissionOutcome, RequestPermissionRequest, SessionId, TextContent, ToolCallContent,
    ToolCallId as AcpToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields,
};
use agent_client_protocol::Result;
use qaqh_protocol::{
    PermissionGrantScope, SessionId as CoreSessionId,
};
use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest,
    ControlRequest, PermissionDecisionKind,
    InteractionView, PermissionRequestView,
};
pub(super) struct PermissionPrompt {
    pub(super) session_id: SessionId,
    pub(super) core_session_id: CoreSessionId,
    pub(super) client: Arc<Client>,
    pub(super) connection: agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Client>,
}

impl PermissionPrompt {
    pub(super) async fn request(self, interaction: InteractionView) {
        if let Err(error) = self.request_permission(interaction).await {

            eprintln!("[qaqh-acp] permission request failed: {error}");
        }
    }

    pub(super) async fn request_permission(self, interaction: InteractionView) -> Result<()> {
        let call_id = interaction
            .tool_call_id
            .ok_or_else(|| backend_error("Permission interaction without a tool call"))?;

        let details = interaction
            .permission
            .clone()
            .ok_or_else(|| backend_error("Permission interaction without structured details"))?;
        let mut title = details.tool_name.clone();
        if let Some(summary) = &details.action_summary {
            title.push_str(" — ");
            title.push_str(summary);
        }
        let mut fields = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Pending)
            .title(title)
            .content(vec![ToolCallContent::Content(Content::new(
                ContentBlock::Text(TextContent::new(permission_text(&details))),
            ))]);
        if !details.paths.is_empty() {
            fields = fields.locations(
                details
                    .paths
                    .iter()
                    .map(|path| ToolCallLocation::new(PathBuf::from(path)))
                    .collect::<Vec<_>>(),
            );
        }
        let options = interaction
            .choices
            .iter()
            .filter_map(|choice| {
                let kind = match choice.decision {
                    PermissionDecisionKind::Approved => PermissionOptionKind::AllowOnce,
                    PermissionDecisionKind::ApprovedForSession
                    | PermissionDecisionKind::ApprovedAlways => PermissionOptionKind::AllowAlways,
                    PermissionDecisionKind::Rejected => PermissionOptionKind::RejectOnce,

                    _ => return None,
                };
                Some(PermissionOption::new(
                    PermissionOptionId::new(decision_id(choice.decision)),
                    choice.label.clone(),
                    kind,
                ))
            })
            .collect::<Vec<_>>();
        let response = self
            .connection
            .send_request(RequestPermissionRequest::new(
                self.session_id.clone(),
                ToolCallUpdate::new(AcpToolCallId::new(call_id.to_string()), fields),
                options,
            ))

            .block_task()
            .await
            .map_err(backend_error)?;

        if let RequestPermissionOutcome::Selected(selected) = response.outcome {
            let option_id = selected.option_id.0.as_ref();
            let resolution = match option_id {
                "approved" => CommandInteractionResolution::Approve {
                    scope: PermissionGrantScope::Once,
                },
                "approved_for_session" => CommandInteractionResolution::Approve {
                    scope: PermissionGrantScope::Session,
                },
                "approved_always" => CommandInteractionResolution::Approve {
                    scope: PermissionGrantScope::Persistent,
                },
                _ => CommandInteractionResolution::Reject {
                    text: "rejected by user".to_string(),
                },
            };
            self.client
                .call(ControlRequest::Command(CommandRequest::RespondInteraction {
                    session_id: self.core_session_id.clone(),
                    interaction_id: interaction.interaction_id,
                    resolution,
                }))
                .await
                .map_err(backend_error)?;
        }
        Ok(())
    }
}


pub(super) fn decision_id(decision: PermissionDecisionKind) -> &'static str {
    match decision {
        PermissionDecisionKind::Approved => "approved",
        PermissionDecisionKind::ApprovedForSession => "approved_for_session",
        PermissionDecisionKind::ApprovedAlways => "approved_always",
        PermissionDecisionKind::Rejected => "rejected",
        PermissionDecisionKind::Answered => "answered",
        PermissionDecisionKind::Dismissed => "dismissed",
    }
}

pub(super) fn permission_text(details: &PermissionRequestView) -> String {
    let mut text = format!(
        "Reason: {}\nConsequence: {}\nRisk: {} (level {})",
        details.reason, details.consequence, details.risk, details.level
    );
    if let Some(justification) = details.justification.as_deref()
        && !justification.is_empty()
    {
        text.push_str(&format!("\nJustification: {justification}"));
    }
    if !details.paths.is_empty() {
        text.push_str("\nPaths:");
        for path in &details.paths {
            text.push_str(&format!("\n- {path}"));
        }
    }
    text
}
