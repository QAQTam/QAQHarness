pub use qaqh_auth::dsaccount::service::*;
pub use qaqh_auth::siwc::service::*;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

static RECONCILED_DS_ATTEMPT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn mark_ds_attempt_reconciled(attempt_id: Option<&str>) -> bool {
    let key = attempt_id.unwrap_or_default();
    let mut guard = RECONCILED_DS_ATTEMPT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.as_deref() == Some(key) {
        return false;
    }
    *guard = Some(key.to_string());
    true
}

fn account_dto<T: DeserializeOwned>(value: Value) -> QaqhResult<T> {
    serde_json::from_value(value)
        .map_err(|error| QaqhError::message(format!("invalid account DTO: {error}")))
}

impl QaqhService {

    pub fn siwc_status(&self) -> QaqhResult<SiwcStatusResult> {
        account_dto(self.siwc()?.status())
    }

    pub fn siwc_profiles(&self) -> QaqhResult<SiwcProfilesResult> {
        account_dto(self.siwc()?.profiles())
    }

    pub fn siwc_models(&self, profile_id: Option<&str>) -> QaqhResult<Vec<SiwcModel>> {
        let models = self
            .siwc()?
            .list_models(profile_id)
            .map_err(|error| QaqhError::message(error))?;
        Ok(models
            .into_iter()
            .map(|model| SiwcModel {
                slug: model.slug,
                display_name: model.display_name,
            })
            .collect())
    }

    pub fn siwc_login_start(
        &self,
        profile_id: Option<String>,
        new_profile: bool,
        label: Option<String>,
        reconsent: bool,
    ) -> QaqhResult<SiwcSignInStartResult> {
        let start = self
            .siwc()?
            .begin_sign_in(qaqh_auth::siwc::SignInOptions {
                profile_id,
                new_profile,
                label,
                reconsent,
            })
            .map_err(|error| QaqhError::message(error))?;
        Ok(SiwcSignInStartResult {
            flow_id: start.flow_id,
            authorize_url: start.authorize_url,
            redirect_uri: start.redirect_uri,
            expires_at_ms: start.expires_at_ms,
            usage_url: qaqh_auth::siwc::SiwcManager::usage_url().to_string(),
        })
    }

    pub fn siwc_login_poll(&self, flow_id: &str) -> QaqhResult<SiwcSignInStatusResult> {
        account_dto(
            self.siwc()?
                .sign_in_status(flow_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    pub fn siwc_login_cancel(&self, flow_id: &str) -> QaqhResult<()> {
        self.siwc()?
            .cancel_sign_in(flow_id)
            .map_err(|error| QaqhError::message(error))
    }

    pub fn siwc_profile_select(&self, profile_id: &str) -> QaqhResult<SiwcStatusResult> {
        account_dto(
            self.siwc()?
                .select_profile(profile_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    pub fn siwc_logout(&self, profile_id: Option<&str>) -> QaqhResult<SiwcSignOutResult> {
        account_dto(
            self.siwc()?
                .sign_out(profile_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    pub fn ds_status(&self) -> QaqhResult<DsAccountStatusResult> {
        let raw = self.dsaccount()?.status();
        let field = |name: &str| raw.get(name).cloned().unwrap_or(Value::Null);
        let flow: DsAccountSignInStatusResult = account_dto(field("flow"))?;
        Ok(DsAccountStatusResult {
            signed_in: account_dto(field("signed_in"))?,
            account: account_dto(field("account"))?,
            storage_error: account_dto(field("storage_error"))?,
            inference_origin: account_dto(field("inference_origin"))?,
            usage_url: qaqh_auth::dsaccount::protocol::USAGE_URL.to_string(),
            top_up_url: qaqh_auth::dsaccount::protocol::TOP_UP_URL.to_string(),
            flow: DsAccountStatusFlow {
                attempt_id: flow.attempt_id,
                state: flow.state,
                authorize_url: flow.authorize_url,
                expires_at_ms: flow.expires_at_ms,
                error: flow.error,
            },
            revoke: account_dto(field("revoke"))?,
        })
    }

    pub fn ds_balance(&self) -> QaqhResult<DsAccountBalanceResult> {
        let summary = self
            .dsaccount()?
            .balance()
            .map_err(|error| QaqhError::message(error.message()))?;
        let wallet = |wallets: &[qaqh_auth::dsaccount::Wallet]| {
            wallets
                .iter()
                .map(|wallet| DsAccountWallet {
                    currency: wallet.currency.clone(),
                    balance: wallet.balance.clone(),
                    token_estimation: wallet.token_estimation.clone(),
                })
                .collect()
        };
        Ok(DsAccountBalanceResult {
            recharge: wallet(&summary.normal_wallets),
            bonus: wallet(&summary.bonus_wallets),
            total_cost: summary
                .total_costs
                .iter()
                .map(|cost| DsAccountTotalCost {
                    currency: cost.currency.clone(),
                    amount: cost.amount.clone(),
                })
                .collect(),
            has_usable_balance: summary.has_usable_balance(),
        })
    }

    pub fn ds_bonuses(&self) -> QaqhResult<Vec<DsAccountBonus>> {
        let bonuses = self
            .dsaccount()?
            .bonuses()
            .map_err(|error| QaqhError::message(error.message()))?;
        Ok(bonuses
            .into_iter()
            .map(|bonus| DsAccountBonus {
                order_id: bonus.order_id,
                campaign: bonus.campaign,
                amount: bonus.amount,
                currency: bonus.currency,
                granted_at: bonus.granted_at,
                expires_at: bonus.expires_at,
                message: bonus.msg,
            })
            .collect())
    }

    pub fn ds_login_start(
        &self,
        locale: Option<&str>,
        port: Option<u64>,
    ) -> QaqhResult<DsAccountSignInStartResult> {
        let locale = qaqh_auth::dsaccount::Locale::from_ui_language(locale.unwrap_or("zh"));
        let port = port
            .map(|port| u16::try_from(port).unwrap_or(0))
            .unwrap_or(qaqh_auth::dsaccount::protocol::DEFAULT_CALLBACK_PORT);
        let start = self
            .dsaccount()?
            .sign_in_start(locale, qaqh_auth::dsaccount::auth::LOGIN_SOURCE_DESKTOP, port)
            .map_err(|error| QaqhError::message(error.message()))?;
        Ok(DsAccountSignInStartResult {
            attempt_id: start.attempt_id,
            authorize_url: start.authorize_url,
            redirect_uri: start.redirect_uri,
            expires_in: start.expires_in,
        })
    }

    pub async fn ds_login_poll(&self) -> QaqhResult<DsAccountSignInStatusResult> {
        let flow: DsAccountSignInStatusResult = account_dto(self.dsaccount()?.sign_in_status())?;
        if matches!(flow.state, DsAccountFlowState::SignedIn)
            && mark_ds_attempt_reconciled(flow.attempt_id.as_deref())
        {
            self.sync_dsaccount_catalog_best_effort().await;
        }
        Ok(flow)
    }

    pub fn ds_login_cancel(&self, attempt_id: &str) -> QaqhResult<()> {
        self.dsaccount()?
            .sign_in_cancel(attempt_id)
            .map_err(|error| QaqhError::message(error.message()))
    }

    pub fn ds_logout(&self) -> QaqhResult<()> {
        self.dsaccount()?
            .sign_out()
            .map_err(|error| QaqhError::message(error.message()))
    }

    pub fn ds_bonus_ack(&self, order_id: &str) -> QaqhResult<()> {
        self.dsaccount()?
            .ack_bonus(order_id)
            .map_err(|error| QaqhError::message(error.message()))
    }

    pub async fn ds_models(&self) -> QaqhResult<Vec<DsAccountModel>> {
        let manager = self.dsaccount()?.clone();
        let origin = manager.config().inference_origin.clone();
        let catalog = tokio::task::spawn_blocking(move || manager.models())
            .await
            .map_err(|error| QaqhError::message(format!("dsaccount.models task: {error}")))?
            .map_err(|error| QaqhError::message(error.message()))?;
        let data = catalog
            .get("data")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let models: Vec<DsAccountModel> = account_dto(data)?;
        self.reconcile_dsaccount_catalog(&origin, &models).await;
        Ok(models)
    }

    pub fn ds_verify(&self) -> QaqhResult<DsAccountVerifyResult> {
        account_dto(self.dsaccount()?.verify())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::service::QaqhService;

    async fn isolated_ds_service(
        data_dir: &std::path::Path,
        manager: qaqh_auth::dsaccount::DsAccountManager,
    ) -> QaqhService {
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(data_dir.join("qaqh.db"))
                .expect("open owners db"),
        );
        let service = QaqhService {
            roots: Arc::new(OnceLock::new()),
            shells: Arc::new(crate::shell::ShellRegistry::new()),
            hub: OnceLock::new(),
            owners: Arc::clone(&owners),
            siwc: OnceLock::new(),
            dsaccount: OnceLock::new(),
        };
        let tool_hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
        let trusted_folders = Arc::new(qaqh_workspace::TrustedFolderStore::load_default());
        let directory = Arc::new(crate::actors::RootDirectory::new(
            owners,
            Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
            trusted_folders,
            tool_hosts,
        ));
        let _ = service.roots.set(directory);
        service
            .dsaccount
            .set(manager)
            .unwrap_or_else(|_| panic!("fresh OnceLock"));
        service
    }

    async fn spawn_in_process_models_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind local models server");
        let port = listener.local_addr().expect("local addr").port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"data":[{"id":"deepseek-flash","metadata":{"name":"DeepSeek Flash","context_window":131072,"max_output_tokens":32768}}]}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ds_models_and_sync_do_not_block_current_thread_runtime() {
        let _env_guard = crate::test_env::ENV_LOCK.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev_data_dir = std::env::var_os("QAQH_DATA_DIR");
        let prev_home = std::env::var_os("HOME");

        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
            std::env::set_var("HOME", tmp.path());
        }

        let (origin, server_task) = spawn_in_process_models_server().await;
        let store = qaqh_auth::dsaccount::AccountStore::new(tmp.path().join("ds-account.json"));
        let account = qaqh_auth::dsaccount::StoredAccount::new(
            "u-test",
            "Test User",
            Some("deepseek".into()),
            Some("CNY".into()),
            origin.clone(),
            "test-token",
        )
        .expect("stored account");
        store.save(&account).expect("save stored account");

        let config = qaqh_auth::dsaccount::DsClientConfig {
            platform_origin: origin.clone(),
            inference_origin: origin.clone(),
            ..qaqh_auth::dsaccount::DsClientConfig::default()
        };
        let manager = qaqh_auth::dsaccount::DsAccountManager::new(store, config);
        let service = isolated_ds_service(tmp.path(), manager).await;

        let models = tokio::time::timeout(Duration::from_secs(3), service.ds_models())
            .await
            .expect("ds_models must not starve current_thread runtime")
            .expect("ds_models succeeds");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "deepseek-flash");

        tokio::time::timeout(
            Duration::from_secs(3),
            service.sync_dsaccount_catalog_best_effort(),
        )
        .await
        .expect("sync_dsaccount_catalog_best_effort must not starve current_thread runtime");

        server_task.abort();

        #[allow(unsafe_code)]
        unsafe {
            match prev_data_dir {
                Some(v) => std::env::set_var("QAQH_DATA_DIR", v),
                None => std::env::remove_var("QAQH_DATA_DIR"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}
