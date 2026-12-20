use std::collections::BTreeSet;

use qaqh_protocol::JsonText;
use qaqh_protocol::{
    AccountRequest, AccountResponse, ClientKind, ConfigRequest, ConfigResponse, ConfigSection,
    DaemonEvent, DeviceView, ErrorCode, PairingRequest, PairingResponse, RpcError,
};
use qaqh_engine::QaqhService;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{RealBackend, bad_request, internal, json_text};
use crate::v3_server::error::{denied, not_found, rpc};
use crate::v3_server::facade::CallContext;

mod account_map;
mod hooks;
mod sandbox;
mod support;

use support::{identity_scope, now_ms, redact};

#[rustfmt::skip]
pub(crate) async fn handle_config(
    backend: &RealBackend,
    context: &CallContext,
    request: ConfigRequest,
) -> Result<ConfigResponse, RpcError> {
    if matches!(
        request,
        ConfigRequest::Set { .. }
            | ConfigRequest::Reload
            | ConfigRequest::PatchFull { .. }
            | ConfigRequest::UpsertProvider { .. }
            | ConfigRequest::DeleteProvider { .. }
            | ConfigRequest::UpsertProviderModel { .. }
            | ConfigRequest::DeleteProviderModel { .. }
            | ConfigRequest::SetDefaultModel { .. }
            | ConfigRequest::ReloadAgents
            | ConfigRequest::UpsertAcpAgent { .. }
            | ConfigRequest::DeleteAcpAgent { .. }
            | ConfigRequest::SetProjectHooksTrust { .. }
            | ConfigRequest::StartSandboxPreflight { .. }
    ) {
        context.identity.require_owner("Config::Write/Reload")?;
    }
    match request {
        ConfigRequest::Get { section } => {
            let value = config_section(backend, section).await?;
            Ok(ConfigResponse::Value {
                section,
                value: json_text(&redact(value))?,
            })
        }
        ConfigRequest::Set { section, value } => {
            set_config_section(backend, section, &value).await?;
            backend.publish_daemon_event(DaemonEvent::ConfigChanged);
            Ok(ConfigResponse::Stored)
        }
        ConfigRequest::Reload => {
            tokio::task::spawn_blocking(qaqh_config::Config::load)
                .await
                .map_err(|error| internal(format!("config load task: {error}")))?
                .map_err(|error| internal(error.to_string()))?;
            backend.publish_daemon_event(DaemonEvent::ConfigChanged);
            Ok(ConfigResponse::Reloaded)
        }
        ConfigRequest::LoadFull => {
            let value = load_config(backend).await?;
            Ok(ConfigResponse::FullDocument {
                raw: json_text(&redact(value))?,
            })
        }
        ConfigRequest::PatchFull { patch } => {
            let patch = parse_json(&patch, "ConfigPatch")?;
            let value = save_patch(backend, patch).await?;
            backend.publish_daemon_event(DaemonEvent::ConfigChanged);
            Ok(ConfigResponse::FullDocument {
                raw: json_text(&redact(value))?,
            })
        }
        ConfigRequest::ListProviders => providers_response(backend).await,
        ConfigRequest::ListProviderPresets => {
            let service = backend.service.clone();
            let presets = tokio::task::spawn_blocking(move || {
                service.provider_presets().map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("provider presets task: {error}")))?
            .map_err(internal)?;
            let entries = presets
                .as_array()
                .ok_or_else(|| internal("provider presets must be an array"))?;
            let mut views = Vec::with_capacity(entries.len());
            for entry in entries {
                let id = entry["id"]
                    .as_str()
                    .ok_or_else(|| internal("provider preset missing id"))?
                    .to_string();
                let name = entry["name"]
                    .as_str()
                    .ok_or_else(|| internal("provider preset missing name"))?
                    .to_string();
                let base_url = entry["baseUrl"]
                    .as_str()
                    .ok_or_else(|| internal("provider preset missing baseUrl"))?
                    .to_string();
                let wire = match entry["wire"].as_str() {
                    Some("chat") => qaqh_protocol::Wire::Chat,
                    Some("responses") => qaqh_protocol::Wire::Responses,
                    Some("messages") => qaqh_protocol::Wire::Messages,
                    Some("gemini") => qaqh_protocol::Wire::Gemini,
                    other => {
                        return Err(internal(format!(
                            "unknown provider preset wire: {other:?}"
                        )));
                    }
                };
                let credential = match entry["credential"].as_str() {
                    Some("api_key") => qaqh_protocol::CredentialSource::ApiKey,
                    Some("chatgpt_plan") => qaqh_protocol::CredentialSource::ChatgptPlan,
                    Some("deepseek_account") => qaqh_protocol::CredentialSource::DeepseekAccount,
                    other => {
                        return Err(internal(format!(
                            "unknown provider preset credential: {other:?}"
                        )));
                    }
                };
                views.push(qaqh_protocol::ProviderPresetView {
                    id,
                    name,
                    base_url,
                    wire,
                    credential,
                });
            }
            Ok(ConfigResponse::ProviderPresets(views))
        }
        ConfigRequest::ListAcpAgents => {
            #[cfg(feature = "desktop")]
            {
                Ok(ConfigResponse::AcpAgents(backend.acp_clients.list_agents()))
            }
            #[cfg(not(feature = "desktop"))]
            {
                Ok(ConfigResponse::AcpAgents(Vec::new()))
            }
        }
        ConfigRequest::ScanAcpAgents => {
            #[cfg(feature = "desktop")]
            {
                Ok(ConfigResponse::AcpAgents(backend.acp_clients.scan_agents()))
            }
            #[cfg(not(feature = "desktop"))]
            {
                Ok(ConfigResponse::AcpAgents(Vec::new()))
            }
        }
        ConfigRequest::UpsertAcpAgent { agent } => {
            #[cfg(feature = "desktop")]
            {
                backend
                    .acp_clients
                    .upsert_agent(agent)
                    .map(ConfigResponse::AcpAgents)
                    .map_err(|error| bad_request(error))
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = agent;
                Err(bad_request("ACP 配置仅在桌面端可用"))
            }
        }
        ConfigRequest::DeleteAcpAgent { agent_id } => {
            #[cfg(feature = "desktop")]
            {
                backend
                    .acp_clients
                    .delete_agent(&agent_id)
                    .map(ConfigResponse::AcpAgents)
                    .map_err(|error| bad_request(error))
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = agent_id;
                Err(bad_request("ACP 配置仅在桌面端可用"))
            }
        }
        ConfigRequest::ProbeAcpAgent { agent_id } => {
            #[cfg(feature = "desktop")]
            {
                let manager = std::sync::Arc::clone(&backend.acp_clients);
                let result = manager
                    .probe_agent(&agent_id)
                    .await
                    .map_err(|error| bad_request(error))?;
                Ok(ConfigResponse::AcpProbe(result))
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = agent_id;
                Err(bad_request("ACP 探测仅在桌面端可用"))
            }
        }
        ConfigRequest::InspectHooks { workspace_root } => {
            hooks::inspect_hooks(workspace_root).await
        }
        ConfigRequest::SetProjectHooksTrust {
            workspace_root,
            trusted,
            expected_digest,
        } => {
            let response =
                hooks::set_project_hooks_trust(workspace_root, trusted, expected_digest).await?;
            backend.publish_daemon_event(DaemonEvent::ConfigChanged);
            Ok(response)
        }
        ConfigRequest::StartSandboxPreflight { force } => sandbox::start_preflight(force).await,
        ConfigRequest::SandboxPreflightStatus => sandbox::preflight_status().await,
        ConfigRequest::UpsertProvider {
            provider,
            expected_revision,
        } => {
            let provider: Value = parse_json(&provider, "ProviderUpsertDto")?;
            let id = provider
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("ProviderUpsertDto requires id"))?
                .to_string();
            let dto = serde_json::from_value(provider)
                .map_err(|error| bad_request(format!("invalid ProviderUpsertDto: {error}")))?;
            backend
                .service
                .provider_upsert(&id, &dto, Some(expected_revision))
                .await
                .map_err(|error| internal(error.to_string()))?;
            providers_written(backend).await
        }
        ConfigRequest::DeleteProvider {
            provider_id,
            expected_revision,
        } => {
            backend
                .service
                .provider_delete(&provider_id, Some(expected_revision))
                .await
                .map_err(|error| internal(error.to_string()))?;
            providers_written(backend).await
        }
        ConfigRequest::UpsertProviderModel {
            provider_id,
            model,
            expected_revision,
        } => {

            let value: Value = parse_json(&model, "ModelDef")?;
            let model_id = value
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("ModelDef requires id"))?
                .to_string();

            let model = serde_json::from_value(value)
                .map_err(|error| bad_request(format!("invalid provider model: {error}")))?;
            backend
                .service
                .provider_model_upsert(&provider_id, &model_id, Some(expected_revision), model)
                .await
                .map_err(|error| internal(error.to_string()))?;
            providers_written(backend).await
        }
        ConfigRequest::DeleteProviderModel {
            provider_id,
            model_id,
            expected_revision,
        } => {
            backend
                .service
                .provider_model_delete(&provider_id, &model_id, Some(expected_revision))
                .await
                .map_err(|error| internal(error.to_string()))?;
            providers_written(backend).await
        }
        ConfigRequest::SetDefaultModel {
            selection,
            expected_revision,
        } => {
            let selection = super::session::model_selection_stored(selection);
            backend
                .service
                .set_default_model_selection(Some(expected_revision), selection)
                .await
                .map_err(|error| internal(error.to_string()))?;
            providers_written(backend).await
        }
        ConfigRequest::ReloadAgents => {
            for session in backend.state.sessions() {
                backend
                    .service
                    .dispatch_session_command(
                        session.id.as_str(),
                        qaqh_engine::actors::InternalSessionCommand::ReloadConfig,
                    )
                    .await
                    .map_err(|error| internal(error.to_string()))?;
            }
            Ok(ConfigResponse::Reloaded)
        }
    }
}

/// 服务商/模型目录的权威视图（`ConfigResponse::Providers` 的唯一构造点）。
async fn providers_response(backend: &RealBackend) -> Result<ConfigResponse, RpcError> {
    let raw = provider_catalog(backend).await?;
    let revision = revision(&raw)?;
    Ok(ConfigResponse::Providers {
        raw: json_text(&redact(raw))?,
        revision,
    })
}

/// 服务商写口落库后：广播 `ProvidersChanged` 并直返权威目录（零级联 GET）。
async fn providers_written(backend: &RealBackend) -> Result<ConfigResponse, RpcError> {
    backend.publish_daemon_event(DaemonEvent::ProvidersChanged);
    providers_response(backend).await
}

async fn provider_catalog(backend: &RealBackend) -> Result<Value, RpcError> {

    let service = backend.service.clone();
    tokio::task::spawn_blocking(move || service.provider_catalog().map_err(|error| error.to_string()))
        .await
        .map_err(|error| internal(format!("provider catalog task: {error}")))?
        .map_err(internal)
}

async fn load_config(backend: &RealBackend) -> Result<Value, RpcError> {

    let service = backend.service.clone();
    tokio::task::spawn_blocking(move || service.load_config_json().map_err(|error| error.to_string()))
        .await
        .map_err(|error| internal(format!("config load task: {error}")))?
        .map_err(internal)
}

async fn config_section(backend: &RealBackend, section: ConfigSection) -> Result<Value, RpcError> {
    if section == ConfigSection::Providers {
        return provider_catalog(backend).await;
    }
    let full = load_config(backend).await?;
    match section {
        ConfigSection::Providers => unreachable!(),
        ConfigSection::Tools => Ok(json!({
            "toolAllowlistEnabled": &full["toolAllowlistEnabled"],
            "toolAllowlist": &full["toolAllowlist"]
        })),
        ConfigSection::Sandbox => Ok(full["sandbox"].clone()),
        ConfigSection::Ui => Ok(json!({
            "lang": &full["lang"], "fontFamily": &full["fontFamily"],
            "theme": &full["theme"], "notificationsEnabled": &full["notificationsEnabled"]
        })),
        ConfigSection::Hooks => {
            tokio::task::spawn_blocking(move || {
                let config = qaqh_config::Config::load().map_err(|error| error.to_string())?;
                serde_json::to_value(config.hooks).map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("config hooks task: {error}")))?
            .map_err(internal)
        }
    }
}

async fn set_config_section(
    backend: &RealBackend,
    section: ConfigSection,
    value: &JsonText,
) -> Result<(), RpcError> {
    let value: Value = parse_json(value, "config section")?;
    if !value.is_object() {
        return Err(bad_request("config section must be a JSON object"));
    }
    match section {
        ConfigSection::Providers => Err(bad_request(
            "whole-catalog Config::Set is unsupported; use UpsertProvider/DeleteProvider",
        )),
        ConfigSection::Tools | ConfigSection::Sandbox => {
            save_patch(backend, value).await.map(|_| ())
        }
        ConfigSection::Ui | ConfigSection::Hooks => {
            tokio::task::spawn_blocking(move || {
                qaqh_config::Config::update(|config| {
                    if section == ConfigSection::Ui {
                        apply_ui(config, &value)?;
                    } else {
                        config.hooks = serde_json::from_value(value)
                            .map_err(|error| format!("invalid hooks: {error}"))?;
                        hooks::validate_config(&config.hooks)?;
                    }
                    Ok(())
                })
                .map(|_| ())
                .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("config update task: {error}")))?
            .map_err(internal)
        }
    }
}

fn apply_ui(config: &mut qaqh_config::Config, value: &Value) -> Result<(), String> {
    let allowed = ["lang", "fontFamily", "theme", "notificationsEnabled"];
    if value
        .as_object()
        .expect("validated object")
        .keys()
        .any(|key| !allowed.contains(&key.as_str()))
    {
        return Err(format!("unknown UI config field; allowed: {allowed:?}"));
    }
    if let Some(value) = value.get("lang") {
        config.lang = Some(required_string(value)?.to_string());
    }
    if let Some(value) = value.get("fontFamily") {
        config.font_family = required_string(value)?.to_string();
    }
    if let Some(value) = value.get("theme") {
        config.theme = Some(required_string(value)?.to_string());
    }
    if let Some(value) = value.get("notificationsEnabled") {
        config.notifications_enabled = Some(
            value
                .as_bool()
                .ok_or("notificationsEnabled must be boolean")?,
        );
    }
    Ok(())
}

async fn save_patch(backend: &RealBackend, patch: Value) -> Result<Value, RpcError> {
    let patch: qaqh_config::profile::ConfigPatch = serde_json::from_value(patch)
        .map_err(|error| bad_request(format!("invalid config.save payload: {error}")))?;
    backend
        .service
        .save_config_patch(patch)
        .await
        .map_err(|error| internal(error.to_string()))?;

    let service = backend.service.clone();
    tokio::task::spawn_blocking(move || service.load_config_json().map_err(|error| error.to_string()))
        .await
        .map_err(|error| internal(format!("config reload task: {error}")))?
        .map_err(internal)
}

#[rustfmt::skip]
pub(crate) async fn handle_account(
    backend: &RealBackend,
    context: &CallContext,
    request: AccountRequest,
) -> Result<AccountResponse, RpcError> {
    context.identity.require_owner("Account")?;
    match request {
        AccountRequest::List | AccountRequest::Current | AccountRequest::Select { .. } | AccountRequest::Logout { .. } => {
            Err(rpc(ErrorCode::Unavailable, "generic account manager does not exist; use provider-specific SIWC/DeepSeek account operations"))
        }
        AccountRequest::SiwcStatus => Ok(account_map::siwc_status(
            account_op(backend, "siwc.status", |service| service.siwc_status()).await?,
        )),
        AccountRequest::SiwcProfiles => Ok(account_map::siwc_profiles(
            account_op(backend, "siwc.profiles", |service| service.siwc_profiles()).await?,
        )),
        AccountRequest::SiwcModels => Ok(account_map::siwc_models(
            account_op(backend, "siwc.models", |service| service.siwc_models(None)).await?,
        )),
        AccountRequest::SiwcSignInStart => Ok(account_map::siwc_sign_in_start(
            account_op(backend, "siwc.sign_in.start", |service| {
                service.siwc_login_start(None, false, None, false)
            })
            .await?,
        )),
        AccountRequest::SiwcSignInPoll { flow_id } => Ok(account_map::siwc_sign_in_poll(
            account_op(backend, "siwc.sign_in.status", move |service| {
                service.siwc_login_poll(&flow_id)
            })
            .await?,
        )),
        AccountRequest::SiwcSignInCancel { flow_id } => {
            account_op(backend, "siwc.sign_in.cancel", move |service| {
                service.siwc_login_cancel(&flow_id)
            })
            .await?;
            Ok(AccountResponse::Ack)
        }
        AccountRequest::SiwcSignOut { profile_id } => Ok(account_map::siwc_sign_out(
            account_op(backend, "siwc.sign_out", move |service| {
                service.siwc_logout(profile_id.as_deref())
            })
            .await?,
        )),
        AccountRequest::DsStatus => Ok(account_map::ds_status(
            account_op(backend, "dsaccount.status", |service| service.ds_status()).await?,
        )),
        AccountRequest::DsSignInStart { locale } => Ok(account_map::ds_sign_in_start(
            account_op(backend, "dsaccount.sign_in.start", move |service| {
                service.ds_login_start(Some(locale.as_str()), None)
            })
            .await?,
        )),
        AccountRequest::DsSignInPoll { attempt_id } => {
            let status = backend
                .service
                .ds_login_poll()
                .await
                .map_err(|error| internal(format!("account operation dsaccount.sign_in.status: {error}")))?;
            account_map::ds_sign_in_poll(status, &attempt_id)
        }
        AccountRequest::DsSignInCancel { attempt_id } => {
            account_op(backend, "dsaccount.sign_in.cancel", move |service| {
                service.ds_login_cancel(&attempt_id)
            })
            .await?;
            Ok(AccountResponse::Ack)
        }
        AccountRequest::DsSignOut => {
            account_op(backend, "dsaccount.sign_out", |service| service.ds_logout()).await?;
            Ok(AccountResponse::Ack)
        }
        AccountRequest::DsVerify => Ok(account_map::ds_verify(
            account_op(backend, "dsaccount.verify", |service| service.ds_verify()).await?,
        )),
        AccountRequest::DsBalance => Ok(account_map::ds_balance(
            account_op(backend, "dsaccount.balance", |service| service.ds_balance()).await?,
        )),
        AccountRequest::DsBonuses => Ok(account_map::ds_bonuses(
            account_op(backend, "dsaccount.bonuses", |service| service.ds_bonuses()).await?,
        )),
        AccountRequest::DsAckBonus { order_id } => {
            account_op(backend, "dsaccount.bonus.ack", move |service| {
                service.ds_bonus_ack(&order_id)
            })
            .await?;
            Ok(AccountResponse::Ack)
        }
        AccountRequest::DsModels => account_map::ds_models(
            backend
                .service
                .ds_models()
                .await
                .map_err(|error| internal(format!("account operation dsaccount.models: {error}")))?,
        ),
    }
}

async fn account_op<T, F>(
    backend: &RealBackend,
    label: &'static str,
    operation: F,
) -> Result<T, RpcError>
where
    T: Send + 'static,
    F: FnOnce(&QaqhService) -> qaqh_engine::QaqhResult<T> + Send + 'static,
{

    let service = backend.service.clone();
    tokio::task::spawn_blocking(move || operation(&service).map_err(|error| error.to_string()))
        .await
        .map_err(|error| internal(format!("account operation {label}: task join: {error}")))?
        .map_err(|error| internal(format!("account operation {label}: {error}")))
}

#[rustfmt::skip]
pub(crate) async fn handle_pairing(
    backend: &RealBackend,
    context: &CallContext,
    request: PairingRequest,
) -> Result<PairingResponse, RpcError> {
    context.identity.require_owner("Pairing")?;
    match request {
        PairingRequest::CreateInvite { ttl_ms } => {
            let (code, actual_ttl) = {
                let mut pairings = backend
                    .pairings
                    .lock()
                    .map_err(|_| internal("pairing lock poisoned"))?;
                if ttl_ms != pairings.ttl_ms() {
                    return Err(bad_request(format!(
                        "pairing TTL must be {} ms",
                        pairings.ttl_ms()
                    )));
                }
                (
                    pairings.issue(crate::ringing_state::Scope::Interact, "paired device".into()),
                    ttl_ms,
                )
            };
            let expires_at_ms = now_ms().saturating_add(actual_ttl);
            Ok(PairingResponse::Invite {
                code,
                expires_at_ms,
            })
        }
        PairingRequest::Redeem { code, client_kind } => {
            let grant = backend
                .pairings
                .lock()
                .map_err(|_| internal("pairing lock poisoned"))?
                .consume(&code)
                .map_err(|error| denied(format!("pairing token rejected: {error}")))?;
            let platform = match client_kind {
                ClientKind::Desktop => "desktop",
                ClientKind::Mobile => "mobile",
                ClientKind::Headless => "headless",
            };
            let name = if grant.device_name.trim().is_empty() {
                platform.to_string()
            } else {
                grant.device_name
            };
            let (device_id, token) = backend
                .devices
                .issue(&name, platform, grant.scope)
                .await
                .map_err(|error| internal(format!("register paired device: {error}")))?;
            let record = backend
                .devices
                .get(&device_id)
                .await
                .map_err(|error| internal(format!("read paired device: {error}")))?
                .ok_or_else(|| internal("issued device missing from persistent registry"))?;
            backend.state.identity.register_device_digest(
                &record.token_digest,
                &record.device_id,
                &record.name,
                identity_scope(record.scope),
                record.created_at_ms,
            );
            Ok(PairingResponse::Redeemed { device_id, token })
        }
        PairingRequest::ListDevices => {
            let records = backend
                .devices
                .list()
                .await
                .map_err(|error| internal(format!("list devices: {error}")))?;
            let online: BTreeSet<String> = backend
                .state
                .sessions()
                .into_iter()
                .flat_map(|session| session.attached().into_keys())
                .collect();
            let devices = records
                .into_iter()
                .map(|record| DeviceView {
                    online: online.contains(&format!("device-digest:{}", record.token_digest)),
                    device_id: record.device_id,
                    label: record.name,
                    paired_at_ms: record.created_at_ms,
                })
                .collect();
            Ok(PairingResponse::Devices(devices))
        }
        PairingRequest::RevokeDevice { device_id } => {
            if backend
                .devices
                .get(&device_id)
                .await
                .map_err(|error| internal(format!("get device: {error}")))?
                .is_none()
            {
                return Err(not_found(format!("unknown device `{device_id}`")));
            }
            backend
                .devices
                .revoke(&device_id)
                .await
                .map_err(|error| internal(format!("revoke device: {error}")))?;
            let key = backend
                .state
                .identity
                .revoke_device_with_key(&device_id)
                .ok_or_else(|| {
                    internal(format!("device `{device_id}` missing from identity table"))
                })?;
            for session in backend.state.sessions() {
                session.evict_device(&key);
            }
            backend.service.shutdown_shells_of(&device_id);
            Ok(PairingResponse::Revoked)
        }
    }
}

fn parse_json<T: DeserializeOwned>(text: &JsonText, what: &str) -> Result<T, RpcError> {
    serde_json::from_str(text.as_str())
        .map_err(|error| bad_request(format!("invalid {what}: {error}")))
}

fn revision(value: &Value) -> Result<u64, RpcError> {
    value["revision"]
        .as_u64()
        .ok_or_else(|| internal("provider catalog missing revision"))
}

fn required_string(value: &Value) -> Result<&str, &'static str> {
    value.as_str().ok_or("UI config values must be strings")
}
