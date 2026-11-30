
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "kebab-case")]
pub enum DsAccountFlowState {

    Idle,

    Authorizing,

    Exchanging,

    SignedIn,

    Failed,

    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum DsAccountRevokeState {

    Idle,

    Running,

    Done,

    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountPublicAccount {

    pub user_id: String,

    pub label: String,

    #[serde(deserialize_with = "required_nullable")]
    pub provider: Option<String>,

    #[serde(deserialize_with = "required_nullable")]
    pub currency: Option<String>,

    pub inference_origin: String,

    pub saved_at_ms: u64,

    pub has_credential: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountSignInStatusResult {

    #[serde(deserialize_with = "required_nullable")]
    pub attempt_id: Option<String>,

    pub state: DsAccountFlowState,

    #[serde(deserialize_with = "required_nullable")]
    pub authorize_url: Option<String>,

    pub expires_at_ms: u64,

    #[serde(deserialize_with = "required_nullable")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountStatusFlow {

    #[serde(deserialize_with = "required_nullable")]
    pub attempt_id: Option<String>,

    pub state: DsAccountFlowState,

    #[serde(deserialize_with = "required_nullable")]
    pub authorize_url: Option<String>,

    pub expires_at_ms: u64,

    #[serde(deserialize_with = "required_nullable")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountRevoke {

    pub state: DsAccountRevokeState,

    pub attempts: u32,

    #[serde(deserialize_with = "required_nullable")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountStatusResult {

    pub signed_in: bool,

    #[serde(deserialize_with = "required_nullable")]
    pub account: Option<DsAccountPublicAccount>,

    #[serde(deserialize_with = "required_nullable")]
    pub storage_error: Option<String>,

    pub inference_origin: String,

    pub usage_url: String,

    pub top_up_url: String,

    pub flow: DsAccountStatusFlow,

    pub revoke: DsAccountRevoke,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountWallet {

    pub currency: String,

    pub balance: String,

    #[serde(deserialize_with = "required_nullable")]
    pub token_estimation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountTotalCost {

    pub currency: String,

    pub amount: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountBalanceResult {

    pub recharge: Vec<DsAccountWallet>,

    pub bonus: Vec<DsAccountWallet>,

    pub total_cost: Vec<DsAccountTotalCost>,

    pub has_usable_balance: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountBonus {

    pub order_id: String,

    pub campaign: String,

    pub amount: String,

    pub currency: String,

    pub granted_at: String,

    pub expires_at: String,

    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "camelCase")]
pub struct DsAccountSignInStartResult {

    pub attempt_id: String,

    pub authorize_url: String,

    pub redirect_uri: String,

    pub expires_in: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountVerifyResult {

    pub valid: bool,

    #[serde(deserialize_with = "required_nullable")]
    pub reason: Option<String>,

    pub cleared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountModel {

    pub id: String,

    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountStore, DsAccountManager, DsClientConfig};

    #[test]
    fn actual_idle_polling_matches_public_dto_without_camelcase_normalization() {
        let dir = tempfile::tempdir().unwrap();
        let manager = DsAccountManager::new(
            AccountStore::new(dir.path().join("account.json")),
            DsClientConfig::default(),
        );
        let value = manager.sign_in_status();
        let dto: DsAccountSignInStatusResult = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(dto).unwrap(), value);
        assert!(value.get("attempt_id").is_some());
        assert!(value.get("attemptId").is_none());
    }

    #[test]
    fn stored_account_projection_keeps_nulls_but_never_credentials() {
        let stored = crate::StoredAccount {
            user_id: "synthetic-user".into(),
            label: "Synthetic".into(),
            provider: None,
            currency: Some("CNY".into()),
            inference_origin: "https://example.invalid".into(),
            credential: "synthetic-ciphertext".into(),
            saved_at_ms: 123,
        };
        let value = stored.to_public_json();
        let dto: DsAccountPublicAccount = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(dto).unwrap(), value);
        assert_eq!(value["provider"], Value::Null);
        assert!(value.get("credential").is_none());
        assert!(value.get("token").is_none());
    }
}
