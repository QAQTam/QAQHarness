
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;

use crate::dsaccount::account::{AccountProfile, Bonus, Summary};
use crate::dsaccount::auth::{AuthCancelBody, AuthExchangeBody, AuthInitBody, DeviceInfo};
use crate::dsaccount::client::{DsClient, DsClientConfig};
use crate::dsaccount::error::{DsCode, DsError};
use crate::dsaccount::loopback::CallbackListener;
use crate::dsaccount::pkce::Pkce;
use crate::dsaccount::protocol::Locale;
use crate::dsaccount::store::{AccountStore, StoredAccount};
use crate::oauth::util::{now_ms, random_uuid_v4};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlowState {

    #[default]
    Idle,

    Authorizing,

    Exchanging,

    SignedIn,

    Failed,

    Cancelled,
}

impl FlowState {

    pub fn wire(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Authorizing => "authorizing",
            Self::Exchanging => "exchanging",
            Self::SignedIn => "signed-in",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_running(self) -> bool {
        matches!(self, Self::Authorizing | Self::Exchanging)
    }
}

#[derive(Debug, Clone)]
pub struct SignInStart {

    pub attempt_id: String,

    pub authorize_url: String,

    pub expires_in: u64,

    pub redirect_uri: String,
}

struct AttemptSecrets {
    pkce: Pkce,
    authorize_id: String,
    port: u16,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Default)]
struct FlowView {
    attempt_id: Option<String>,
    state: FlowState,
    authorize_url: Option<String>,
    expires_at_ms: u64,
    error: Option<String>,
}

impl FlowView {
    fn to_json(&self) -> Value {
        serde_json::json!({
            "attempt_id": self.attempt_id,
            "state": self.state.wire(),
            "authorize_url": self.authorize_url,
            "expires_at_ms": self.expires_at_ms,
            "error": self.error,
        })
    }
}

#[derive(Default)]
struct Flow {
    view: FlowView,
    secrets: Option<Arc<AttemptSecrets>>,
}

struct Inner {
    store: AccountStore,
    config: DsClientConfig,
    flow: Mutex<Flow>,

    revoke: Mutex<Option<RevokeOutcome>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RevokeOutcome {

    state: &'static str,

    attempts: u32,

    message: Option<String>,
}

impl RevokeOutcome {
    fn to_json(&self) -> Value {
        serde_json::json!({
            "state": self.state,
            "attempts": self.attempts,
            "message": self.message,
        })
    }
}

#[derive(Clone)]
pub struct DsAccountManager {
    inner: Arc<Inner>,
}

impl DsAccountManager {

    pub fn new(store: AccountStore, config: DsClientConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                config,
                flow: Mutex::new(Flow::default()),
                revoke: Mutex::new(None),
            }),
        }
    }

    pub fn store(&self) -> &AccountStore {
        &self.inner.store
    }

    pub fn config(&self) -> &DsClientConfig {
        &self.inner.config
    }

    pub fn status(&self) -> Value {
        let (account, storage_error) = match self.inner.store.load() {
            Ok(account) => (account, None),
            Err(error) => (None, Some(error.message().to_string())),
        };
        let flow = self.lock();
        serde_json::json!({
            "signed_in": account.is_some(),
            "account": account.as_ref().map(StoredAccount::to_public_json),
            "storage_error": storage_error,
            "inference_origin": self.inner.config.inference_origin,
            "flow": flow.view.to_json(),
            "revoke": self.revoke_json(),
        })
    }

    fn revoke_json(&self) -> Value {
        let guard = self
            .inner
            .revoke
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_ref() {
            Some(outcome) => outcome.to_json(),
            None => serde_json::json!({ "state": "idle", "attempts": 0, "message": null }),
        }
    }

    pub fn token(&self) -> Result<String, DsError> {
        let Some(account) = self.inner.store.load()? else {
            return Err(DsError::new(
                DsCode::NotSignedIn,
                "尚未登录 DeepSeek 账号（账号额度不会回退到 API key）",
            ));
        };
        account.token_for(&self.inner.config.inference_origin)
    }

    pub fn sign_in_status(&self) -> Value {
        let flow = self.lock();
        flow.view.to_json()
    }

    pub fn sign_in_start(
        &self,
        locale: Locale,
        login_source: &str,
        preferred_port: u16,
    ) -> Result<SignInStart, DsError> {
        self.abort_running("被新的登录尝试取代");

        let listener = CallbackListener::bind(preferred_port)?;
        let redirect_uri = listener.redirect_uri().to_string();
        let pkce = Pkce::new();
        let client = DsClient::new(self.inner.config.clone());
        let init = client.auth_init(&AuthInitBody::new(
            &pkce,
            listener.port(),
            locale,
            login_source,
        ))?;

        let attempt_id = random_uuid_v4();
        let secrets = Arc::new(AttemptSecrets {
            pkce,
            authorize_id: init.authorize_id.clone(),
            port: listener.port(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        {
            let mut flow = self.lock();
            flow.view = FlowView {
                attempt_id: Some(attempt_id.clone()),
                state: FlowState::Authorizing,
                authorize_url: Some(init.authorize_url.clone()),
                expires_at_ms: now_ms().saturating_add(init.expires_in.saturating_mul(1000)),
                error: None,
            };
            flow.secrets = Some(Arc::clone(&secrets));
        }

        let inner = Arc::clone(&self.inner);
        let worker_id = attempt_id.clone();

        std::thread::spawn(move || {
            run_attempt(
                &inner,
                &secrets,
                listener,
                &worker_id,
                Duration::from_secs(init.expires_in.clamp(30, 900)),
            );
        });

        Ok(SignInStart {
            attempt_id,
            authorize_url: init.authorize_url,
            expires_in: init.expires_in,
            redirect_uri,
        })
    }

    pub fn sign_in_cancel(&self, attempt_id: &str) -> Result<(), DsError> {
        let secrets = {
            let flow = self.lock();
            match flow.view.attempt_id.as_deref() {
                Some(current) if current == attempt_id => flow.secrets.clone(),
                _ => {
                    return Err(DsError::new(
                        DsCode::Protocol,
                        "这次登录尝试已经不是当前尝试，忽略取消",
                    ));
                }
            }
        };
        if let Some(secrets) = secrets {
            secrets.cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    pub fn sign_out(&self) -> Result<(), DsError> {
        let existing = self.inner.store.load().unwrap_or(None);
        self.inner.store.clear()?;
        self.abort_running("登出");
        if let Some(account) = existing
            && let Ok(token) = account.token()
        {
            set_revoke(
                &self.inner,
                RevokeOutcome {
                    state: "running",
                    attempts: 0,
                    message: None,
                },
            );
            let inner = Arc::clone(&self.inner);

            std::thread::spawn(move || {
                revoke_remote(&inner, &token);
            });
        }
        Ok(())
    }

    pub fn balance(&self) -> Result<Summary, DsError> {
        let token = self.token()?;
        self.clear_if_reauth(DsClient::new(self.inner.config.clone()).summary(&token))
    }

    pub fn bonuses(&self) -> Result<Vec<Bonus>, DsError> {
        let token = self.token()?;
        self.clear_if_reauth(DsClient::new(self.inner.config.clone()).bonuses(&token))
    }

    pub fn ack_bonus(&self, order_id: &str) -> Result<(), DsError> {
        let token = self.token()?;
        self.clear_if_reauth(DsClient::new(self.inner.config.clone()).ack_bonus(&token, order_id))
    }

    pub fn profile(&self) -> Result<AccountProfile, DsError> {
        let token = self.token()?;
        self.clear_if_reauth(DsClient::new(self.inner.config.clone()).current_user(&token))
    }

    pub fn models(&self) -> Result<serde_json::Value, DsError> {
        let token = self.token()?;
        self.clear_if_reauth(DsClient::new(self.inner.config.clone()).models(&token))
    }

    fn clear_if_reauth<T>(&self, result: Result<T, DsError>) -> Result<T, DsError> {
        if let Err(ref error) = result
            && error.requires_reauth()
            && self.inner.store.clear().is_ok()
        {
            log::info!("[dsaccount] 平台返回凭据失效，已自动清除本地凭据");
        }
        result
    }

    pub fn verify(&self) -> Value {
        match self.models() {
            Ok(_) => serde_json::json!({ "valid": true, "reason": null, "cleared": false }),
            Err(error) => {
                let cleared = error.requires_reauth() && self.inner.store.clear().is_ok();
                if cleared {
                    log::info!("[dsaccount] 验证发现凭据已失效，已清除本地凭据");
                }
                serde_json::json!({
                    "valid": false,
                    "reason": error.message(),
                    "cleared": cleared,
                })
            }
        }
    }

    fn abort_running(&self, reason: &str) {
        let secrets = {
            let mut flow = self.lock();
            let secrets = flow.secrets.take();
            if flow.view.state.is_running() {
                flow.view.state = FlowState::Cancelled;
                flow.view.error = Some(reason.to_string());
            }
            secrets
        };
        if let Some(secrets) = secrets {
            secrets.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn finish(&self, attempt_id: &str, state: FlowState, error: Option<String>) {
        let mut flow = self.lock();
        if flow.view.attempt_id.as_deref() != Some(attempt_id) {
            return;
        }
        flow.view.state = state;
        flow.view.error = error;
        if !state.is_running() {
            flow.secrets = None;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Flow> {

        self.inner
            .flow
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn set_revoke(inner: &Arc<Inner>, outcome: RevokeOutcome) {
    let mut guard = inner
        .revoke
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(outcome);
}

fn revoke_remote(inner: &Arc<Inner>, token: &str) {
    let client = DsClient::new(inner.config.clone());
    let policy = inner.config.logout_retry;
    for attempt in 0..=policy.max_retries {
        let attempts = attempt + 1;
        match client.logout(token) {
            Ok(()) => {
                set_revoke(
                    inner,
                    RevokeOutcome {
                        state: "done",
                        attempts,
                        message: None,
                    },
                );
                return;
            }
            Err(error) if error.requires_reauth() => {

                log::info!("[dsaccount] 远端撤销：平台判为凭据已失效，视为撤销完成");
                set_revoke(
                    inner,
                    RevokeOutcome {
                        state: "done",
                        attempts,
                        message: None,
                    },
                );
                return;
            }
            Err(error) => {
                let message = error.message().to_string();
                if attempt == policy.max_retries {
                    log::warn!("[dsaccount] 远端撤销 {attempts} 次后放弃（本地已登出）: {error}");
                    set_revoke(
                        inner,
                        RevokeOutcome {
                            state: "failed",
                            attempts,
                            message: Some(message),
                        },
                    );
                    return;
                }
                log::info!("[dsaccount] 远端撤销第 {attempts} 次失败，退避后重试: {error}");
                set_revoke(
                    inner,
                    RevokeOutcome {
                        state: "running",
                        attempts,
                        message: Some(message),
                    },
                );
                // ALLOW-POLL: 远端 token 撤销的指数退避跑在专用线程上，无退出信号可唤醒
                std::thread::sleep(
                    policy
                        .base_delay
                        .saturating_mul(2u32.saturating_pow(attempt)),
                );
            }
        }
    }
}

fn run_attempt(
    inner: &Arc<Inner>,
    secrets: &Arc<AttemptSecrets>,
    mut listener: CallbackListener,
    attempt_id: &str,
    timeout: Duration,
) {
    let manager = DsAccountManager {
        inner: Arc::clone(inner),
    };
    let code = match listener.wait(secrets.pkce.state(), timeout, &secrets.cancel) {
        Ok(code) => code,
        Err(error) => {

            if matches!(error.code(), DsCode::Cancelled | DsCode::Expired) {
                cancel_remote(inner, secrets);
            }
            let state = if error.code() == DsCode::Cancelled {
                FlowState::Cancelled
            } else {
                FlowState::Failed
            };
            manager.finish(attempt_id, state, Some(error.message().to_string()));
            return;
        }
    };

    manager.finish(attempt_id, FlowState::Exchanging, None);

    let client = DsClient::new(inner.config.clone());
    let body = AuthExchangeBody::new(&code, &secrets.pkce, secrets.port, &DeviceInfo::current());
    let session = match client.auth_exchange(&body) {
        Ok(session) => session,

        Err(error) => {
            manager.finish(
                attempt_id,
                FlowState::Failed,
                Some(error.message().to_string()),
            );
            return;
        }
    };

    let profile = session.profile().unwrap_or_default();
    let saved = StoredAccount::new(
        profile.id.clone().unwrap_or_default(),
        profile.name.clone().unwrap_or_default(),
        profile.provider.clone(),
        profile.currency.clone(),
        inner.config.inference_origin.clone(),
        &session.token,
    )
    .and_then(|account| inner.store.save(&account));

    match saved {

        Ok(()) => manager.finish(attempt_id, FlowState::SignedIn, None),
        Err(error) => manager.finish(
            attempt_id,
            FlowState::Failed,
            Some(error.message().to_string()),
        ),
    }
}

fn cancel_remote(inner: &Arc<Inner>, secrets: &Arc<AttemptSecrets>) {
    let client = DsClient::new(inner.config.clone());
    let body = AuthCancelBody::new(&secrets.authorize_id, &secrets.pkce);
    if let Err(error) = client.auth_cancel(&body) {
        log::info!("[dsaccount] 远端待授权作废失败（本地已取消）: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn manager(dir: &TempDir) -> DsAccountManager {
        let config = DsClientConfig {

            platform_origin: "http://127.0.0.1:9".to_string(),
            inference_origin: crate::dsaccount::protocol::INFERENCE_ORIGIN.to_string(),
            ..DsClientConfig::default()
        };
        DsAccountManager::new(
            AccountStore::new(dir.path().join("deepseek-account.json")),
            config,
        )
    }

    #[test]
    fn a_fresh_manager_is_signed_out_and_refuses_to_invent_a_token() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        let status = manager.status();
        assert_eq!(status["signed_in"], false);
        assert!(status["account"].is_null());
        assert!(status["storage_error"].is_null());
        assert_eq!(status["flow"]["state"], "idle");

        let error = manager.token().expect_err("没登录必须报错");
        assert_eq!(error.code(), DsCode::NotSignedIn);
        assert!(!error.requires_reauth());
        assert!(
            error.message().contains("不会回退到 API key"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn a_saved_account_shows_up_in_the_projection_and_yields_its_token() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        let record = StoredAccount::new(
            "user-1",
            "测试用户",
            Some("WECHAT".to_string()),
            Some("CNY".to_string()),
            crate::dsaccount::protocol::INFERENCE_ORIGIN,
            "secret-token",
        )
        .expect("构造");
        manager.store().save(&record).expect("落盘");

        assert_eq!(manager.token().expect("解密"), "secret-token");
        let status = manager.status();
        assert_eq!(status["signed_in"], true);
        assert_eq!(status["account"]["label"], "测试用户");
        assert!(
            !status.to_string().contains("secret-token"),
            "投影不得带凭据: {status}"
        );
    }

    #[test]
    fn a_corrupt_credential_is_reported_as_damage_not_as_signed_out() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        std::fs::write(manager.store().path(), "{ not json").expect("写坏");
        let status = manager.status();
        assert_eq!(status["signed_in"], false);
        assert!(
            status["storage_error"].is_string(),
            "损坏必须显式暴露: {status}"
        );
        assert!(manager.token().is_err());
    }

    #[test]
    fn sign_in_start_fails_cleanly_when_the_platform_is_unreachable() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        let error = manager
            .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
            .expect_err("连不上平台必须报错");
        assert_eq!(error.code(), DsCode::Network);

        assert_eq!(manager.sign_in_status()["state"], "idle");
    }

    #[test]
    fn cancelling_a_stale_attempt_is_refused() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        let error = manager
            .sign_in_cancel("not-an-attempt")
            .expect_err("不存在的尝试");
        assert_eq!(error.code(), DsCode::Protocol);
    }

    #[test]
    fn sign_out_is_idempotent_and_clears_the_local_credential_first() {
        let dir = TempDir::new().expect("tempdir");
        let manager = manager(&dir);
        let record = StoredAccount::new(
            "user-1",
            "测试用户",
            None,
            None,
            crate::dsaccount::protocol::INFERENCE_ORIGIN,
            "secret-token",
        )
        .expect("构造");
        manager.store().save(&record).expect("落盘");

        manager.sign_out().expect("登出");
        assert!(manager.store().load().expect("读").is_none());
        manager.sign_out().expect("再登出一次也必须成功");
        assert_eq!(manager.status()["signed_in"], false);
    }

    #[test]
    fn flow_state_wire_names_are_stable() {
        for (state, wire) in [
            (FlowState::Idle, "idle"),
            (FlowState::Authorizing, "authorizing"),
            (FlowState::Exchanging, "exchanging"),
            (FlowState::SignedIn, "signed-in"),
            (FlowState::Failed, "failed"),
            (FlowState::Cancelled, "cancelled"),
        ] {
            assert_eq!(state.wire(), wire);
        }
        assert!(FlowState::Authorizing.is_running());
        assert!(!FlowState::SignedIn.is_running());
    }

    #[test]
    fn reauth_errors_on_account_calls_clear_local_credential_while_5xx_preserves_it() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            for (status, body) in [
                (500, r#"{"code":50000,"msg":"server busy","data":null}"#),
                (
                    401,
                    r#"{"code":40003,"msg":"Authorization Failed (invalid token)","data":null}"#,
                ),
            ] {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 {status} Done\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });

        let dir = TempDir::new().expect("tempdir");
        let base = format!("http://127.0.0.1:{port}");
        let manager = DsAccountManager::new(
            AccountStore::new(dir.path().join("deepseek-account.json")),
            DsClientConfig {
                platform_origin: base.clone(),
                inference_origin: base,
                ..DsClientConfig::default()
            },
        );
        let record = StoredAccount::new(
            "user-1",
            "测试用户",
            None,
            None,
            manager.config().inference_origin.clone(),
            "secret-token",
        )
        .expect("构造");
        manager.store().save(&record).expect("落盘");

        let err_500 = manager.balance().expect_err("500 必须报错");
        assert!(!err_500.requires_reauth());
        assert!(
            manager.store().load().expect("读").is_some(),
            "5xx 不得清本地凭据"
        );

        let err_401 = manager.balance().expect_err("401 必须报错");
        assert!(err_401.requires_reauth());
        assert!(
            manager.store().load().expect("读").is_none(),
            "401/40003 必须自动清除本地凭据"
        );
        let _ = handle.join();
    }
}
