use qaqh_config_schema::profile::ModelDef;
use qaqh_config_schema::provider::CredentialSource;
use qaqh_protocol::ProbedModelView;
use serde_json::{Value, json};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;
use crate::service::providers::catalog::{check_revision, load_catalog, refresh_config};

impl QaqhService {
    pub async fn probe_provider_models(
        &self,
        provider_id: &str,
    ) -> QaqhResult<Vec<ProbedModelView>> {
        let store = load_catalog()?;
        let provider = store
            .document()
            .providers
            .get(provider_id)
            .ok_or_else(|| QaqhError::not_found(format!("provider {provider_id:?} not found")))?
            .clone();

        if provider.credential == CredentialSource::DeepseekAccount {
            return Err(QaqhError::invalid(
                "DeepSeek 账号请使用「同步账号模型」获取模型列表",
            ));
        }

        let api_key = qaqh_config::secrets::SecretStore::default_location()
            .load_provider_key(provider_id)
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                QaqhError::invalid(format!(
                    "服务商 {provider_id:?} 尚未配置 API Key，请先编辑填入密钥后再探测"
                ))
            })?;

        let probed = qaqh_llm::probe_models(
            &provider.base_url,
            provider.wire,
            &api_key,
            &provider.headers,
        )
        .await
        .map_err(QaqhError::message)?;

        Ok(probed
            .into_iter()
            .map(|m| ProbedModelView {
                already_configured: provider.models.contains_key(&m.id),
                id: m.id,
                display_name: m.display_name,
                context_window: m.context_window,
                max_output_tokens: m.max_output_tokens,
                image_input: m.image_input,
                tool_calls: m.tool_calls,
                reasoning: m.reasoning,
                reasoning_levels: m.reasoning_levels,
                default_reasoning_effort: m.default_reasoning_effort,
            })
            .collect())
    }

    pub async fn provider_models_upsert_batch(
        &self,
        provider_id: &str,
        expected_revision: Option<u64>,
        models: Vec<(String, ModelDef)>,
    ) -> QaqhResult<Value> {
        if models.is_empty() {
            return Err(QaqhError::invalid("至少需要选择一个模型"));
        }
        for (model_id, model) in &models {
            if model_id.trim().is_empty() {
                return Err(QaqhError::invalid("模型 ID 不能为空"));
            }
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
        }
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        store
            .upsert_models(provider_id, models)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }
}
