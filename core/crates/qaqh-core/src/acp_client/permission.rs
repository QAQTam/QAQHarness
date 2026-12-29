
use std::collections::HashMap;
use std::sync::Mutex;

use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionKind, RequestPermissionRequest, RequestPermissionResponse,
    RequestPermissionOutcome, SelectedPermissionOutcome,
};
use qaqh_protocol::{
    ChoiceTone, InteractionChoiceView, PermissionDecisionKind, InteractionId, InteractionView,
    InteractionKind, PermissionRequestView, ToolCallId,
};
use tokio::sync::oneshot;

type Pending = HashMap<String, oneshot::Sender<RequestPermissionResponse>>;

#[derive(Default)]
pub(super) struct PendingPermissions {
    inner: Mutex<Pending>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PermissionOptionMap {
    pub(super) option_id: String,
    pub(super) kind: PermissionOptionKind,
}

pub(super) fn map_options(options: &[PermissionOption]) -> Vec<PermissionOptionMap> {
    options
        .iter()
        .map(|option| PermissionOptionMap {
            option_id: option.option_id.to_string(),
            kind: option.kind.clone(),
        })
        .collect()
}

impl PendingPermissions {
    pub(super) fn insert(
        &self,
        acp_session_id: String,
        tx: oneshot::Sender<RequestPermissionResponse>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.insert(acp_session_id, tx);
    }

    pub(super) fn resolve(
        &self,
        acp_session_id: &str,
        response: RequestPermissionResponse,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner
            .remove(acp_session_id)
            .is_some_and(|tx| tx.send(response).is_ok())
    }

    pub(super) fn cancel_all(&self) -> Vec<String> {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let ids: Vec<String> = inner.keys().cloned().collect();
        for (_, tx) in inner.drain() {
            let _ = tx.send(RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled));
        }
        ids
    }
}

pub(super) fn to_interaction_view(
    request: &RequestPermissionRequest,
    interaction_id: InteractionId,
    turn_id: Option<qaqh_protocol::TurnId>,
    options: &[PermissionOptionMap],
) -> InteractionView {
    let tool_name = request
        .tool_call
        .fields
        .title
        .clone()
        .or_else(|| request.tool_call.fields.name.clone())
        .unwrap_or_else(|| "tool".to_string());
    let choices = options
        .iter()
        .map(|option| {
            let (decision, label) = match option.kind {
                PermissionOptionKind::AllowOnce => (PermissionDecisionKind::Approved, "允许一次"),
                PermissionOptionKind::AllowAlways => {
                    (PermissionDecisionKind::ApprovedAlways, "始终允许")
                }
                PermissionOptionKind::RejectOnce => (PermissionDecisionKind::Rejected, "拒绝"),
                PermissionOptionKind::RejectAlways => (PermissionDecisionKind::Rejected, "始终拒绝"),
                _ => (PermissionDecisionKind::Rejected, "拒绝"),
            };
            InteractionChoiceView {
                decision,
                label: label.to_string(),
                description: None,
                tone: match decision {
                    PermissionDecisionKind::Approved
                    | PermissionDecisionKind::ApprovedForSession
                    | PermissionDecisionKind::ApprovedAlways => {
                        ChoiceTone::Primary
                    }
                    PermissionDecisionKind::Rejected => ChoiceTone::Destructive,
                    _ => ChoiceTone::Secondary,
                },
            }
        })
        .collect();
    let labels: Vec<String> = options
        .iter()
        .map(|option| match option.kind {
            PermissionOptionKind::AllowOnce => "allow_once".to_string(),
            PermissionOptionKind::AllowAlways => "allow_always".to_string(),
            PermissionOptionKind::RejectOnce => "reject_once".to_string(),
            PermissionOptionKind::RejectAlways => "reject_always".to_string(),
            _ => option.option_id.clone(),
        })
        .collect();
    InteractionView {
        interaction_id,
        turn_id,
        kind: InteractionKind::Permission,
        tool_call_id: ToolCallId::new(request.tool_call.tool_call_id.to_string()).ok(),
        title: format!("ACP 工具权限：{tool_name}"),
        body: String::new(),
        options: labels,
        choices,
        questions: vec![],
        permission: Some(PermissionRequestView {
            tool_name,
            action_summary: None,
            justification: None,
            reason: "ACP Agent 请求执行受限工具".to_string(),
            paths: vec![],
            category: "exec".to_string(),
            level: 2,
            risk: "medium".to_string(),
            consequence: "放行后 ACP Agent 可继续执行该工具".to_string(),
        }),
        auth: None,
        expires_at_ms: None,
    }
}

pub(super) fn select_option_id(
    options: &[PermissionOptionMap],
    approve_always: bool,
    reject: bool,
) -> Option<String> {
    let wanted = if reject {
        PermissionOptionKind::RejectOnce
    } else if approve_always {
        PermissionOptionKind::AllowAlways
    } else {
        PermissionOptionKind::AllowOnce
    };
    options
        .iter()
        .find(|option| option.kind == wanted)
        .map(|option| option.option_id.clone())
        .or_else(|| {
            if !reject && approve_always {
                options
                    .iter()
                    .find(|option| option.kind == PermissionOptionKind::AllowOnce)
                    .map(|option| option.option_id.clone())
            } else {
                None
            }
        })
}

pub(super) fn selected_response(option_id: String) -> RequestPermissionResponse {
    RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
        SelectedPermissionOutcome::new(option_id),
    ))
}
