//! provider 目录读写面（BYOK 目录体系的类型化业务适配）。
//!
//! 统一切换设计 §8.7：这些方法只被 V3 桥强类型直连调用，**不进**任何
//! `(method, Value)` 字符串解码面；旧 service 方法名不登记，也不开别名。
//!
//! 凭据纪律：API key 明文只进 `secrets.toml` 加密槽（`providers.<id>`），
//! `providers.toml` 只落 `"set"` 标记；任何路径不得把明文写进目录、日志或回执。

use qaqh_profile::{ModelDef, ModelSelection, ProfilesStore, ProviderDef};
use serde_json::{Value, json};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;
use crate::service::providers::types::{ProviderUpsertDto, SecretWrite};

pub(crate) fn load_catalog() -> QaqhResult<ProfilesStore> {
    ProfilesStore::load_or_create(&qaqh_profile::default_providers_path())
        .map_err(|error| QaqhError::context("load providers catalog failed", error))
}

/// provider id 兼作 secrets 槽名：与 profile 名同一字符集（小写字母/数字/
/// `_`/`-`，≤64）。进不了槽位的 id 无法自带密钥，直接拒绝。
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

/// base_url 必须是 http(s) 绝对 URL 且带主机名。只查形状不做连通性探测：
/// 端点族纪律是提交侧 fail-fast，坏 URL 不留到第一回合才炸。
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

fn check_revision(store: &ProfilesStore, expected: Option<u64>) -> QaqhResult<()> {
    if let Some(expected) = expected {
        store
            .check_revision(expected)
            .map_err(|error| match error {
                // CAS 冲突必须以 Conflict 语义上抛(409),与 settings_revision
                // 同档——目录漂移是并发修订事实,不是"参数非法"。
                qaqh_profile::ProfileStoreError::RevisionConflict { expected, actual } => {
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

/// 目录变更后的统一收口：Config 单写口重载（内部重新装载 providers.toml →
/// `profiles_catalog`/`default_model_selection`），并广播所有 worker 重读。
pub(crate) async fn refresh_config(service: &QaqhService, revision: u64) -> QaqhResult<()> {
    service
        .update_config_and_reload(|_cfg| Ok(()))
        .await
        .map_err(QaqhError::message)?;
    log::info!("[providers] catalog updated, revision={revision}");
    Ok(())
}

impl QaqhService {
    /// 会话实时工具目录：模型能力从权威 provider 目录解析，工具视图来自
    /// 该会话自己的 `WorkspaceToolPort`，不重建第二份注册表。
    pub async fn session_tool_catalog(
        &self,
        session_id: &str,
    ) -> QaqhResult<qaqh_core_vocab::ToolCatalog> {
        let meta = self
            .session_meta(session_id)
            .ok_or_else(|| QaqhError::not_found(format!("session {session_id} not found")))?;
        let store = load_catalog()?;
        let selection = meta
            .model_selection
            .or_else(|| store.document().default_model_selection.clone())
            .ok_or_else(|| QaqhError::invalid("请先在电脑端设置默认服务商和模型"))?;
        let effective = qaqh_profile::resolve_model_selection(store.document(), &selection)
            .map_err(QaqhError::message)?;
        let mode = match meta.tool_mode.as_str() {
            "minimal" | "minimal:b" | "minimal:c" => qaqh_core_vocab::ToolMode::Core,
            "custom" => qaqh_core_vocab::ToolMode::Custom,
            _ => qaqh_core_vocab::ToolMode::Standard,
        };
        self.resume_session(session_id).await?;
        // v4.10 P5-3：工具目录从目标树访客读（树锁内纯内存）。
        self.root_directory()
            .with_tree_read(session_id, |registry| {
                registry.tool_catalog(session_id, mode, &effective.capabilities)
            })?
            .map_err(QaqhError::message)
    }

    /// 目录全量读（脱敏：api_key 只含 "set" 标记，无明文）。
    pub fn provider_catalog(&self) -> QaqhResult<Value> {
        let store = load_catalog()?;
        serde_json::to_value(store.document())
            .map_err(|error| QaqhError::invalid(format!("serialize catalog: {error}")))
    }

    /// 内置预设静态表（Spec §3.2）：只读快照，预设 id → 默认 endpoint/协议/
    /// 凭据类型。选择预设 = 前端把默认值复制进 provider.upsert 落自己的目录。
    pub fn provider_presets(&self) -> QaqhResult<Value> {
        serde_json::to_value(qaqh_profile::PROVIDER_PRESETS)
            .map_err(|error| QaqhError::invalid(format!("serialize presets: {error}")))
    }

    /// 新增或整体替换一个 Provider，目录 revision 由调用方携带。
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
        if dto.credential == qaqh_types::CredentialSource::DeepseekAccount {
            if dto.wire != qaqh_types::Wire::Responses {
                return Err(QaqhError::invalid(
                    "DeepSeek account credential requires wire = responses",
                ));
            }
            if !qaqh_dsaccount::is_known_inference_origin(dto.base_url.trim()) {
                return Err(QaqhError::invalid(format!(
                    "DeepSeek account credential requires base_url = {}",
                    qaqh_dsaccount::protocol::INFERENCE_ORIGIN
                )));
            }
        }
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;

        let existing = store.document().providers.get(id).cloned();
        // api_key 三态：Keep 保留现有标记；Set 写加密槽 + "set"；Clear 删槽 + 无标记。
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

    /// 删除 Provider（目录守卫：被 profile 或 default_model_selection 引用时拒绝）。
    pub async fn provider_delete(&self, id: &str, expected_revision: Option<u64>) -> QaqhResult<Value> {
        validate_provider_id(id)?;
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        store.delete_provider(id).map_err(QaqhError::message)?;
        // 目录已不再引用该 id；密钥槽随删。失败只告警——目录里已无引用条目。
        if let Err(error) =
            qaqh_config::secrets::SecretStore::default_location().delete_provider_key(id)
        {
            log::warn!("[providers] secret cleanup for provider {id:?} skipped: {error}");
        }
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }

    /// 新增/替换一个模型定义（挂在指定 Provider 下）。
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

    /// 删除模型定义（被 profile/default_model_selection 引用时目录守卫拒绝）。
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

    /// 设置全局默认模型选择。落盘前先做一次权威解析（fail-fast：不存在的
    /// provider/model、禁用模型、非法档位在提交侧即拒绝，不留脏默认值）。
    pub async fn set_default_model_selection(
        &self,
        expected_revision: Option<u64>,
        selection: ModelSelection,
    ) -> QaqhResult<Value> {
        let mut store = load_catalog()?;
        check_revision(&store, expected_revision)?;
        qaqh_profile::resolve_model_selection(store.document(), &selection)
            .map_err(QaqhError::message)?;
        store
            .set_default_model_selection(selection)
            .map_err(QaqhError::message)?;
        let revision = store.document().revision;
        refresh_config(self, revision).await?;
        Ok(json!({ "revision": revision }))
    }
}
