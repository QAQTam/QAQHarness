
pub mod types;

mod catalog;
mod dsaccount;
mod probe;

pub use types::{ProviderUpsertDto, SecretWrite};

use qaqh_protocol::SettingOverride;
use qaqh_protocol::{SessionSettingsPatch, ToolsSettingPatch};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;
use crate::session_meta::SessionMetadataPatch;

impl QaqhService {

    pub async fn patch_session_settings(
        &self,
        session_id: &str,
        patch: SessionSettingsPatch,
        expected_revision: u64,
    ) -> QaqhResult<u64> {
        let SessionSettingsPatch {
            model_selection,
            tools,
            team_mode,
        } = &patch;
        if model_selection.is_none() && tools.is_none() && team_mode.is_none() {
            return Err(QaqhError::invalid(
                "session.settings.patch: at least one setting is required",
            ));
        }

        let mut meta = SessionMetadataPatch::default();
        if let Some(selection) = model_selection {

            if let SettingOverride::Use(value) = selection {
                let catalog = qaqh_config::watch::authoritative()
                    .map(|cfg| cfg.profiles_catalog.clone())
                    .unwrap_or_default();
                qaqh_config_schema::profile::resolve_model_selection(
                    &catalog,
                    &crate::session_meta::model_selection_to_types(value.clone()),
                )
                .map_err(QaqhError::message)?;
            }

            meta.model_selection = Some(match selection {
                SettingOverride::Use(value) => qaqh_config_schema::provider::SettingValue::Use {
                    value: crate::session_meta::model_selection_to_types(value.clone()),
                },
                SettingOverride::Inherit => qaqh_config_schema::provider::SettingValue::Inherit,
            });
            meta.requested_model_selection = meta.model_selection.clone();
        }
        if let Some(tools) = tools {
            self.ensure_tool_surface_mutable(session_id)
                .map_err(|message| QaqhError::Conflict { message })?;
            apply_tools_patch(&mut meta, tools)?;
        }

        if let Some(flag) = team_mode {
            if self
                .owners
                .session_parent(session_id)
                .map_err(QaqhError::message)?
                .is_some()
            {
                return Err(QaqhError::invalid(
                    "session.settings.patch: team_mode is root-only; descendants inherit the root",
                ));
            }
            let root = session_id.to_string();
            let flag = *flag;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or_default();
            self.owners
                .db()
                .write_blocking(move |conn| {
                    qaqh_session::db::sessions::set_session_team_mode(&conn, &root, flag, now_ms)
                })
                .map_err(|error| QaqhError::context("team_mode write failed", error.to_string()))?;
        }

        let revision = crate::session_meta::patch_with_settings_revision(
            &self.owners,
            session_id,
            meta,
            expected_revision,
        )
        .await
        .map_err(|error| match error {
            crate::session_meta::MetadataPatchError::NotFound { session_id } => {
                QaqhError::not_found(format!("session {session_id} not found"))
            }
            crate::session_meta::MetadataPatchError::RevisionConflict { expected, actual } => {
                QaqhError::Conflict {
                    message: format!(
                        "settings revision conflict: expected {expected}, current {actual}"
                    ),
                }
            }
            crate::session_meta::MetadataPatchError::Storage(error) => {
                QaqhError::context("session.settings.patch write failed", error)
            }
        })?;

        self.dispatch_session_command(
            session_id,
            crate::actors::InternalSessionCommand::ReloadConfig,
        )
        .await?;
        Ok(revision)
    }
}

fn apply_tools_patch(meta: &mut SessionMetadataPatch, tools: &ToolsSettingPatch) -> QaqhResult<()> {
    match tools {
        ToolsSettingPatch::Core => {
            meta.tool_mode = Some(qaqh_tool_core::tool_mode::MINIMAL.to_string());
            meta.custom_tools = Some(Vec::new());
        }
        ToolsSettingPatch::Standard => {
            meta.tool_mode = Some(qaqh_tool_core::tool_mode::STANDARD.to_string());
            meta.custom_tools = Some(Vec::new());
        }
        ToolsSettingPatch::Ptc => {
            meta.tool_mode = Some(qaqh_tool_core::tool_mode::PTC.to_string());
            meta.custom_tools = Some(Vec::new());
        }
        ToolsSettingPatch::Custom { tools } => {
            if tools.is_empty() {
                return Err(QaqhError::invalid(
                    "tools.custom requires a non-empty allowlist",
                ));
            }
            meta.tool_mode = Some(qaqh_tool_core::tool_mode::CUSTOM.to_string());
            meta.custom_tools = Some(tools.clone());
        }
    }
    Ok(())
}
