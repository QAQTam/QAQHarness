
use qaqh_config_schema::profile::{ModelDef, ModelSelection, ProfilesStore, ProviderDef};
use serde_json::{Value, json};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;
use crate::service::providers::types::{ProviderUpsertDto, SecretWrite};

pub(crate) fn load_catalog() -> QaqhResult<ProfilesStore> {
    ProfilesStore::load_or_create(&qaqh_config_schema::profile::default_providers_path())
        .map_err(|error| QaqhError::context("load providers catalog failed", error))
}

fn validate_provider_id(id: &str) -> QaqhResult<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(QaqhError::invalid(format!(
            "provider id {id:?} is invalid: must be 1..=64 chars of [a-z0-9_-]"
        )))
    }
}

fn validate_base_url(raw: &str) -> QaqhResult<()> {
    let ok = raw.trim().split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && rest
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|host| !host.is_empty())
            && !rest.contains(' ')
    });
    if ok {
        Ok(())
    } else {
        Err(QaqhError::invalid(format!(
            "provider base_url {raw:?} is invalid: must be http(s)://<host>"
        )))
    }
}

pub(crate) fn check_revision(store: &ProfilesStore, expected: Option<u64>) -> QaqhResult<()> {
    if let Some(expected) = expected {
        store
            .check_revision(expected)
            .map_err(|error| match error {

                qaqh_config_schema::profile::ProfileStoreError::RevisionConflict { expected, actual } => {
                    QaqhError::Conflict {
                        message: format!(
                            "config revision conflict: expected {expected}, current {actual}"
                        ),
                    }
                }
                other => QaqhError::message(other.to_string()),
            })?;
    }
    Ok(())
}

pub(crate) async fn refresh_config(service: &QaqhService, revision: u64) -> QaqhResult<()> {
    service
        .update_config_and_reload(|_cfg| Ok(()))
        .await
        .map_err(QaqhError::message)?;
    log::info!("[providers] catalog updated, revision={revision}");
    Ok(())
}

impl QaqhService {

    pub async fn session_tool_catalog(
        &self,
        session_id: &str,
    ) -> QaqhResult<qaqh_protocol::ToolCatalog> {
        let meta = self
            .session_meta(session_id)
            .ok_or_else(|| QaqhError::not_found(format!("session {session_id} not found")))?;
        let store = load_catalog()?;
        let selection = meta
            .model_selection
            .or_else(|| store.document().default_model_selection.clone())
            .ok_or_else(|| QaqhError::invalid("请先在电脑端设置默认服务商和模型"))?;
        let effective = qaqh_config_schema::profile::resolve_model_selection(store.document(), &selection)
            .map_err(QaqhError::message)?;
        let mode = match meta.tool_mode.as_str() {
            "minimal" | "minimal:b" | "minimal:c" => qaqh_protocol::ToolMode::Core,
            "ptc" => qaqh_protocol::ToolMode::Ptc,
            "custom" => qaqh_protocol::ToolMode::Custom,
            _ => qaqh_protocol::ToolMode::Standard,
        };
        self.resume_session(session_id).await?;

        self.root_directory()
            .with_tree_read(session_id, |registry| {
                registry.tool_catalog(session_id, mode, &effective.capabilities)
            })?
            .map_err(QaqhError::message)
    }

    pub fn provider_catalog(&self) -> QaqhResult<Value> {
        let store = load_catalog()?;
        serde_json::to_value(store.document())
            .map_err(|error| QaqhError::invalid(format!("serialize catalog: {error}")))
    }

    pub fn provider_presets(&self) -> QaqhResult<Value> {
        serde_json::to_value(qaqh_config_schema::profile::PROVIDER_PRESETS)
            .map_err(|error| QaqhError::invalid(format!("serialize presets: {error}")))
    }

    pub async fn provider_upsert(
        &self,
        id: &str,
        dto: &ProviderUpsertDto,
        expected_revision: Option<u64>,
    ) -> QaqhResult<Value> {
        validate_provider_id(id)?;
        if dto.name.trim().is_empty() {
            return Err(QaqhError::invalid("provider name must be non-empty"));
        }
        if dto.base_url.trim().is_empty() {
            return Err(QaqhError::invalid("provider base_url must be non-empty"));
        }
        validate_base_url(&dto.base_url)?;
        if dto.credential == qaqh_config_schema::provider::CredentialSource::DeepseekAccount {
            if dto.wire != qaqh_config_schema::provider::Wire::Responses {
                return Err(QaqhError::invalid(
                    "DeepSeek account credential requires wire = responses",
                ));
            }
            if !qaqh_auth::dsaccount::is_known_inference_origin(dto.base_url.trim()) {
                return Err(QaqhError::invalid(format!(
                    "DeepSeek account credential requires base_url = {}",
                    qaqh_auth::dsaccount::protocol::INFERENCE_ORIGIN
                )));
            }
        }
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;

        let existing = store.document().providers.get(id).cloned();

        let api_key = match &dto.api_key {
            SecretWrite::Keep => existing.as_ref().and_then(|p| p.api_key.clone()),
            SecretWrite::Set(key) => {
                if key.is_empty() {
                    return Err(QaqhError::invalid("provider api_key must be non-empty"));
                }
                qaqh_config::secrets::SecretStore::default_location()
                    .set_provider_key(id, key)
                    .map_err(QaqhError::message)?;
                Some("set".to_string())
            }
            SecretWrite::Clear => {
                qaqh_config::secrets::SecretStore::default_location()
                    .delete_provider_key(id)
                    .map_err(QaqhError::message)?;
                None
            }
        };

        let models = existing.map(|p| p.models).unwrap_or_default();
        let def = ProviderDef {
            name: dto.name.trim().to_string(),
            base_url: dto.base_url.trim().to_string(),
            wire: dto.wire,
            credential: dto.credential,
            api_key,
            headers: dto.headers.clone(),
            compat: dto.compat.clone(),
            models,
        };
        store
            .upsert_provider(id.to_string(), def)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }

    pub async fn provider_delete(&self, id: &str, expected_revision: Option<u64>) -> QaqhResult<Value> {
        validate_provider_id(id)?;
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        store.delete_provider(id).map_err(QaqhError::message)?;

        if let Err(error) =
            qaqh_config::secrets::SecretStore::default_location().delete_provider_key(id)
        {
            log::warn!("[providers] secret cleanup for provider {id:?} skipped: {error}");
        }
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }

    pub async fn provider_model_upsert(
        &self,
        provider_id: &str,
        model_id: &str,
        expected_revision: Option<u64>,
        model: ModelDef,
    ) -> QaqhResult<Value> {
        if model.max_output_tokens == 0 {
            return Err(QaqhError::invalid(format!(
                "model {provider_id}/{model_id}: max_tokens must be greater than 0"
            )));
        }
        if model.context_window == 0 {
            return Err(QaqhError::invalid(format!(
                "model {provider_id}/{model_id}: context_window must be greater than 0"
            )));
        }
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        store
            .upsert_model(provider_id, model_id, model)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }

    pub async fn provider_model_delete(
        &self,
        provider_id: &str,
        model_id: &str,
        expected_revision: Option<u64>,
    ) -> QaqhResult<Value> {
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        store
            .delete_model(provider_id, model_id)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }

    pub async fn set_default_model_selection(
        &self,
        expected_revision: Option<u64>,
        selection: ModelSelection,
    ) -> QaqhResult<Value> {
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        qaqh_config_schema::profile::resolve_model_selection(store.document(), &selection)
            .map_err(QaqhError::message)?;
        store
            .set_default_model_selection(selection)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }
}
