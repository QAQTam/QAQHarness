
use qaqh_session::SessionMeta;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionMetadataPatch {
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub archived: Option<bool>,

    pub model_selection: Option<qaqh_config_schema::provider::SettingValue<qaqh_config_schema::provider::ModelSelection>>,

    pub requested_model_selection: Option<qaqh_config_schema::provider::SettingValue<qaqh_config_schema::provider::ModelSelection>>,

    pub tool_mode: Option<String>,
    pub custom_tools: Option<Vec<String>>,

    pub frozen_annotation: Option<String>,

    pub ephemeral: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum TitleSource {
    User,
    Auto,
    Migration,
}

pub(crate) fn model_selection_to_types(
    selection: qaqh_protocol::ModelSelection,
) -> qaqh_config_schema::provider::ModelSelection {
    qaqh_config_schema::provider::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_config_schema::provider::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
            provider_routing: selection.options.provider_routing.map(|r| {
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

pub(crate) fn setting_value_to_override(
    value: qaqh_config_schema::provider::SettingValue<qaqh_config_schema::provider::ModelSelection>,
) -> qaqh_protocol::SettingOverride<qaqh_protocol::ModelSelection> {
    match value {
        qaqh_config_schema::provider::SettingValue::Use { value } => {
            qaqh_protocol::SettingOverride::Use(model_selection_to_vocab(value))
        }
        qaqh_config_schema::provider::SettingValue::Inherit => qaqh_protocol::SettingOverride::Inherit,
    }
}

pub(crate) fn model_selection_to_vocab(
    selection: qaqh_config_schema::provider::ModelSelection,
) -> qaqh_protocol::ModelSelection {
    qaqh_protocol::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_protocol::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
            provider_routing: selection.options.provider_routing.map(|r| {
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

pub(crate) fn read(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Option<SessionMeta> {
    let owned = session_id.to_string();
    let found = owners
        .db()
        .read_blocking(move |conn| {
            qaqh_session::db::sessions::session_row_with_turn_count(conn, &owned)
        })
        .ok()?
        ?;
    let (row, turn_count) = found;
    Some(SessionMeta {
        session_id: row.session_id,
        title: Some(row.title).filter(|title| !title.is_empty()),
        cwd: row.cwd,
        model: row.model.unwrap_or_default(),
        tool_mode: row.tool_mode.unwrap_or_default(),
        model_selection: row
            .model_selection
            .map(model_selection_to_types),
        settings_revision: row.settings_revision,
        custom_tools: row.custom_tools,
        frozen_annotation: row.frozen_annotation,
        archived: row.archived,
        ephemeral: row.ephemeral,
        handoff_from_session_id: row.handoff_from_session_id,
        turn_count: turn_count.max(0) as usize,
        created_at: (row.created_at_ms.max(0) as u64) / 1000,
        created_at_ms: Some(row.created_at_ms.max(0) as u64),
        updated_at: (row.updated_at_ms.max(0) as u64) / 1000,
        ..SessionMeta::default()
    })
}

pub(crate) async fn patch(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
) -> Result<(), String> {
    patch_columns(owners, session_id, patch, None)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) async fn patch_with_settings_revision(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
    expected_revision: u64,
) -> Result<u64, MetadataPatchError> {
    patch_columns(owners, session_id, patch, Some(expected_revision)).await
}

pub(crate) use qaqh_session::owner::MetadataPatchError;

async fn patch_columns(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    patch: SessionMetadataPatch,
    expected_revision: Option<u64>,
) -> Result<u64, MetadataPatchError> {
    let increment_settings_revision = patch.model.is_some()
        || patch.tool_mode.is_some()
        || patch.model_selection.is_some()
        || patch.custom_tools.is_some()
        || patch.frozen_annotation.is_some();
    let columns = qaqh_session::db::sessions::SessionColumnPatch {
        title: None,
        title_source: None,
        cwd: patch.cwd.clone(),
        model: patch.model.clone(),
        tool_mode: patch.tool_mode.clone(),
        model_selection: patch
            .model_selection
            .clone()
            .map(crate::session_meta::setting_value_to_override),
        custom_tools: patch.custom_tools.clone(),
        frozen_annotation: patch.frozen_annotation.clone(),
        archived: patch.archived,
        ephemeral: patch.ephemeral,
        expected_settings_revision: expected_revision,
        increment_settings_revision,
    };

    owners
        .get_or_create(session_id)
        .update_metadata(columns)
        .await
}

pub(crate) async fn set_title(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    title: &str,
    source: TitleSource,
) -> Result<(), String> {
    let source_text = match source {
        TitleSource::User => "user",
        TitleSource::Auto => "auto",
        TitleSource::Migration => "migration",
    };
    owners
        .get_or_create(session_id)
        .update_metadata(qaqh_session::db::sessions::SessionColumnPatch {
            title: Some(title.to_string()),
            title_source: Some(source_text.to_string()),
            ..Default::default()
        })
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}
