use qaqh_protocol::{ActivityState, ModelSelection, ToolMode, WorkspaceId};
use qaqh_protocol::{RpcError, SessionSummary};

use super::super::internal;
use qaqh_protocol::SessionId;

use super::commands::SessionRowExtra;

pub(super) fn summary_entry(
    entry: qaqh_session::SessionListEntry,
    extra: Option<&SessionRowExtra>,
    roster: Option<qaqh_protocol::SessionRoster>,
) -> Result<SessionSummary, RpcError> {
    let meta = entry.meta;
    let created_at_ms = extra
        .map(|row| row.created_at_ms)
        .or(meta.created_at_ms)
        .unwrap_or_else(|| meta.created_at.saturating_mul(1000));
    let updated_at_ms = extra
        .map(|row| row.updated_at_ms)
        .unwrap_or_else(|| meta.updated_at.saturating_mul(1000));
    let custom_tools = extra
        .map(|row| row.custom_tools.clone())
        .unwrap_or(meta.custom_tools);
    Ok(SessionSummary {
        session_id: SessionId::new(meta.session_id).map_err(|error| internal(error.to_string()))?,
        title: meta.title,
        workspace_id: entry
            .workspace_id
            .map(|id| WorkspaceId::new(id).map_err(|error| internal(error.to_string())))
            .transpose()?,
        cwd: meta.cwd,
        archived: meta.archived,
        model_selection: meta.model_selection.map(model_selection),
        tool_mode: ToolMode::from_runtime_mode(Some(meta.tool_mode.as_str()))
            .map_err(|error| internal(error.to_string()))?,
        custom_tools,
        settings_revision: meta.settings_revision,
        handoff_from: meta
            .handoff_from_session_id
            .map(SessionId::new)
            .transpose()
            .map_err(|error| internal(error.to_string()))?,
        backend: match meta.backend_kind.as_str() {
            "acp" => qaqh_protocol::MemberBackend::Acp {
                agent_id: meta.acp_agent_id.clone().unwrap_or_default(),
            },
            _ => qaqh_protocol::MemberBackend::NativeSession,
        },
        activity: match entry.status {
            qaqh_session::SessionRunStatus::Running => ActivityState::Running,
            qaqh_session::SessionRunStatus::WaitingUser => ActivityState::WaitingUser,
            qaqh_session::SessionRunStatus::Cancelling => ActivityState::Cancelling,
            _ => ActivityState::Idle,
        },
        created_at_ms,
        updated_at_ms,
        roster,
    })
}

pub(super) fn runtime_mode(mode: ToolMode) -> String {
    match mode {
        ToolMode::Core => "minimal".into(),
        ToolMode::Standard => "standard".into(),
        ToolMode::Ptc => "ptc".into(),
        ToolMode::Custom => "custom".into(),
    }
}

fn model_selection(value: qaqh_config_schema::provider::ModelSelection) -> ModelSelection {
    ModelSelection {
        provider_id: value.provider_id,
        model_id: value.model_id,
        options: qaqh_protocol::ModelSelectionOptions {
            max_output_tokens: value.options.max_output_tokens,
            reasoning_effort: value.options.reasoning_effort,
            native_web_search: value.options.native_web_search,
            provider_routing: value.options.provider_routing.map(|r| {
                qaqh_protocol::OpenRouterProviderRouting {
                    only: r.only,
                    allow_fallbacks: r.allow_fallbacks,
                    order: r.order,
                    ignore: r.ignore,
                    require_parameters: r.require_parameters,
                }
            }),
        },
    }
}

pub(crate) fn model_selection_stored(value: ModelSelection) -> qaqh_config_schema::provider::ModelSelection {
    qaqh_config_schema::provider::ModelSelection {
        provider_id: value.provider_id,
        model_id: value.model_id,
        options: qaqh_config_schema::provider::ModelSelectionOptions {
            max_output_tokens: value.options.max_output_tokens,
            reasoning_effort: value.options.reasoning_effort,
            native_web_search: value.options.native_web_search,
            provider_routing: value.options.provider_routing.map(|r| {
                qaqh_config_schema::provider::OpenRouterProviderRouting {
                    only: r.only,
                    allow_fallbacks: r.allow_fallbacks,
                    order: r.order,
                    ignore: r.ignore,
                    require_parameters: r.require_parameters,
                }
            }),
        },
    }
}
