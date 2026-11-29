//! provider 目录 + 会话设置写面（v4.12 P6-2 自 `service/handlers/providers.rs`
//! 拆分：原 828 行超 600 行门禁）。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | [`types`] | `provider.upsert` 的请求 DTO（`ProviderUpsertDto`/`SecretWrite`） |
//! | [`catalog`] | BYOK 目录读写（provider / model / 默认选择 / 会话工具目录） |
//! | [`dsaccount`] | DeepSeek 账号目录 best-effort 对账 |
//!
//! 本文件只留**会话设置 patch**（它读写的是会话行，不是 provider 目录）与
//! 目录变更后的统一收口。

pub mod types;

mod catalog;
mod dsaccount;

pub use types::{ProviderUpsertDto, SecretWrite};

use qaqh_core_vocab::SettingOverride;
use qaqh_ringing_v3::{SessionSettingsPatch, ToolsSettingPatch};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;
use crate::session_meta::SessionMetadataPatch;

impl QaqhService {
    /// 会话设置 patch（§8.1）：model_selection / mode / tools 一次提交；
    /// 落 meta 后定向 reload 目标会话，worker 下一轮应用。空 patch 拒绝。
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
            // 提交侧 fail-fast：选择必须能在当前目录解析（禁用/缺档位即拒绝）。
            if let SettingOverride::Use(value) = selection {
                let catalog = qaqh_config::watch::authoritative()
                    .map(|cfg| cfg.profiles_catalog.clone())
                    .unwrap_or_default();
                qaqh_profile::resolve_model_selection(
                    &catalog,
                    &crate::session_meta::model_selection_to_types(value.clone()),
                )
                .map_err(QaqhError::message)?;
            }
            // 业务行存 `qaqh_types::ModelSelection`（wire 形状）与 vocab 覆写
            // 两端同源：`SettingOverride` 与 `qaqh_types::SettingValue` 同型同义。
            meta.model_selection = Some(match selection {
                SettingOverride::Use(value) => qaqh_types::SettingValue::Use {
                    value: crate::session_meta::model_selection_to_types(value.clone()),
                },
                SettingOverride::Inherit => qaqh_types::SettingValue::Inherit,
            });
            meta.requested_model_selection = meta.model_selection.clone();
        }
        if let Some(tools) = tools {
            self.ensure_tool_surface_mutable(session_id)
                .map_err(|message| QaqhError::Conflict { message })?;
            apply_tools_patch(&mut meta, tools)?;
        }

        // ADR-0033:team_mode 仅根可改(后代继承存活根);独立写路径,
        // 与 settings revision 解耦(切换不 bump settings revision)。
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
        // 定向重载（只影响目标会话）；worker 下一轮按 meta 的新选择装配请求。
        self.dispatch_session_command(
            session_id,
            crate::actors::InternalSessionCommand::ReloadConfig,
        )
        .await?;
        Ok(revision)
    }
}

/// tools patch → tool_mode/custom_tools 映射。词表真源是
/// `qaqh_types::tool_mode`（standard/minimal|minimal:b|minimal:c/custom）。
fn apply_tools_patch(meta: &mut SessionMetadataPatch, tools: &ToolsSettingPatch) -> QaqhResult<()> {
    match tools {
        ToolsSettingPatch::Core => {
            meta.tool_mode = Some(qaqh_types::tool_mode::MINIMAL.to_string());
            meta.custom_tools = Some(Vec::new());
        }
        ToolsSettingPatch::Standard => {
            meta.tool_mode = Some(qaqh_types::tool_mode::STANDARD.to_string());
            meta.custom_tools = Some(Vec::new());
        }
        ToolsSettingPatch::Custom { tools } => {
            if tools.is_empty() {
                return Err(QaqhError::invalid(
                    "tools.custom requires a non-empty allowlist",
                ));
            }
            meta.tool_mode = Some(qaqh_types::tool_mode::CUSTOM.to_string());
            meta.custom_tools = Some(tools.clone());
        }
    }
    Ok(())
}
