
pub use qaqh_dsaccount::service::*;
pub use qaqh_siwc::service::*;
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
            .begin_sign_in(qaqh_siwc::SignInOptions {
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
            usage_url: qaqh_siwc::SiwcManager::usage_url().to_string(),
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
            usage_url: qaqh_dsaccount::protocol::USAGE_URL.to_string(),
            top_up_url: qaqh_dsaccount::protocol::TOP_UP_URL.to_string(),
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
        let wallet = |wallets: &[qaqh_dsaccount::Wallet]| {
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
        let locale = qaqh_dsaccount::Locale::from_ui_language(locale.unwrap_or("zh"));
        let port = port
            .map(|port| u16::try_from(port).unwrap_or(0))
            .unwrap_or(qaqh_dsaccount::protocol::DEFAULT_CALLBACK_PORT);
        let start = self
            .dsaccount()?
            .sign_in_start(locale, qaqh_dsaccount::auth::LOGIN_SOURCE_DESKTOP, port)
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
        let manager = self.dsaccount()?;
        let catalog = manager
            .models()
            .map_err(|error| QaqhError::message(error.message()))?;
        let data = catalog
            .get("data")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let models: Vec<DsAccountModel> = account_dto(data)?;
        self.reconcile_dsaccount_catalog(&manager.config().inference_origin, &models)
            .await;
        Ok(models)
    }

    pub fn ds_verify(&self) -> QaqhResult<DsAccountVerifyResult> {
        account_dto(self.dsaccount()?.verify())
    }
}
