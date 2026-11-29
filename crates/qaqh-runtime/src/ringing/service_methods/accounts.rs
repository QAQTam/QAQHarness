//! Typed account RPC contracts. All methods require administrator scope.

use super::{READ_ADMIN, TypedMethodInfo, WRITE_ADMIN, validate_params};
use crate::QaqhService;
use crate::error::QaqhResult;
pub use qaqh_dsaccount::service::*;
pub use qaqh_siwc::service::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct AccountsEmptyParams {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct SiwcProfileParams {
    #[cfg_attr(feature = "ts", ts(optional))]
    pub profile_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct SiwcSignInStartParams {
    #[cfg_attr(feature = "ts", ts(optional))]
    pub profile_id: Option<String>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub new_profile: Option<bool>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub label: Option<String>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reconsent: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct SiwcFlowParams {
    pub flow_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct SiwcProfileSelectParams {
    pub profile_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountSignInStartParams {
    #[cfg_attr(feature = "ts", ts(optional))]
    pub locale: Option<String>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub port: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountAttemptParams {
    pub attempt_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
pub struct DsAccountBonusAckParams {
    pub order_id: String,
}

macro_rules! method {
    ($method:expr, $params:ty, $result:ty, $result_name:literal, $info:expr) => {
        TypedMethodInfo {
            method: $method,
            params_type: stringify!($params),
            result_type: $result_name,
            info: $info,
            validate_params: validate_params::<$params>,
        }
    };
}

/// Exact DTO and authorization descriptors for all account methods.
pub const TYPED_METHODS: &[TypedMethodInfo] = &[
    method!(
        qaqh_siwc::methods::STATUS,
        AccountsEmptyParams,
        SiwcStatusResult,
        "SiwcStatusResult",
        READ_ADMIN
    ),
    method!(
        qaqh_siwc::methods::PROFILES,
        AccountsEmptyParams,
        SiwcProfilesResult,
        "SiwcProfilesResult",
        READ_ADMIN
    ),
    method!(
        qaqh_siwc::methods::MODELS,
        SiwcProfileParams,
        Vec<SiwcModel>,
        "SiwcModel[]",
        READ_ADMIN
    ),
    method!(
        qaqh_siwc::methods::SIGN_IN_START,
        SiwcSignInStartParams,
        SiwcSignInStartResult,
        "SiwcSignInStartResult",
        WRITE_ADMIN
    ),
    method!(
        qaqh_siwc::methods::SIGN_IN_STATUS,
        SiwcFlowParams,
        SiwcSignInStatusResult,
        "SiwcSignInStatusResult",
        READ_ADMIN
    ),
    method!(
        qaqh_siwc::methods::SIGN_IN_CANCEL,
        SiwcFlowParams,
        (),
        "null",
        WRITE_ADMIN
    ),
    method!(
        qaqh_siwc::methods::PROFILE_SELECT,
        SiwcProfileSelectParams,
        SiwcStatusResult,
        "SiwcStatusResult",
        WRITE_ADMIN
    ),
    method!(
        qaqh_siwc::methods::SIGN_OUT,
        SiwcProfileParams,
        SiwcSignOutResult,
        "SiwcSignOutResult",
        WRITE_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::STATUS,
        AccountsEmptyParams,
        DsAccountStatusResult,
        "DsAccountStatusResult",
        READ_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::BALANCE,
        AccountsEmptyParams,
        DsAccountBalanceResult,
        "DsAccountBalanceResult",
        READ_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::BONUSES,
        AccountsEmptyParams,
        Vec<DsAccountBonus>,
        "DsAccountBonus[]",
        READ_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::SIGN_IN_START,
        DsAccountSignInStartParams,
        DsAccountSignInStartResult,
        "DsAccountSignInStartResult",
        WRITE_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::SIGN_IN_STATUS,
        AccountsEmptyParams,
        DsAccountSignInStatusResult,
        "DsAccountSignInStatusResult",
        READ_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::SIGN_IN_CANCEL,
        DsAccountAttemptParams,
        (),
        "null",
        WRITE_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::SIGN_OUT,
        AccountsEmptyParams,
        (),
        "null",
        WRITE_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::ACK_BONUS,
        DsAccountBonusAckParams,
        (),
        "null",
        WRITE_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::MODELS,
        AccountsEmptyParams,
        Vec<DsAccountModel>,
        "DsAccountModel[]",
        READ_ADMIN
    ),
    method!(
        qaqh_dsaccount::methods::VERIFY,
        AccountsEmptyParams,
        DsAccountVerifyResult,
        "DsAccountVerifyResult",
        WRITE_ADMIN
    ),
];

fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|error| format!("invalid account DTO: {error}"))
}

fn encode<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("cannot serialize account DTO: {error}"))
}

/// 仅测试可见：断言服务 DTO 的 serde 形状不许漂移。
///
/// v4.12 P6-1 起生产路径已是强类型直连（`service/accounts/`），不再需要
/// 运行时投影；但 DTO 仍要经 `encode` 上线缆，形状漂移必须由测试挡住。
#[cfg(test)]
fn project<T: DeserializeOwned + Serialize>(value: Value) -> Result<Value, String> {
    encode(decode::<T>(&value)?)
}

/// Called by the parent dispatch after method lookup and parameter validation.
/// Returning None leaves unrelated methods to the other service modules.
pub(super) fn dispatch(
    service: &QaqhService,
    method: &str,
    params: &Value,
) -> Option<Result<Value, String>> {
    if !TYPED_METHODS.iter().any(|entry| entry.method == method) {
        return None;
    }
    Some(dispatch_account(service, method, params))
}

/// `QaqhService` 的账号方法返回 `QaqhResult`；本文件是 `P6-2` 前的过渡
/// JSON 面，错误在这里降级回原有字符串口径（文案不变）。
fn service_call<T>(result: QaqhResult<T>) -> Result<T, String> {
    result.map_err(|error| error.to_string())
}

/// v4.12 P6-1：实现体已迁到 `service::accounts`（强类型 `impl QaqhService`），
/// 这里只做 JSON 边界的解包/装箱——**不存在第二份业务逻辑**，`P6-2` 随本
/// 文件一起删除。
fn dispatch_account(service: &QaqhService, method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "siwc.status" => encode(service_call(service.siwc_status())?),
        "siwc.profiles" => encode(service_call(service.siwc_profiles())?),
        "siwc.models" => {
            let params: SiwcProfileParams = decode(params)?;
            encode(service_call(
                service.siwc_models(params.profile_id.as_deref()),
            )?)
        }
        "siwc.sign_in.start" => {
            let params: SiwcSignInStartParams = decode(params)?;
            encode(service_call(service.siwc_login_start(
                params.profile_id,
                params.new_profile.unwrap_or(false),
                params.label,
                params.reconsent.unwrap_or(false),
            ))?)
        }
        "siwc.sign_in.status" => {
            let params: SiwcFlowParams = decode(params)?;
            encode(service_call(service.siwc_login_poll(&params.flow_id))?)
        }
        "siwc.sign_in.cancel" => {
            let params: SiwcFlowParams = decode(params)?;
            service_call(service.siwc_login_cancel(&params.flow_id))?;
            encode(())
        }
        "siwc.profile.select" => {
            let params: SiwcProfileSelectParams = decode(params)?;
            encode(service_call(
                service.siwc_profile_select(&params.profile_id),
            )?)
        }
        "siwc.sign_out" => {
            let params: SiwcProfileParams = decode(params)?;
            encode(service_call(
                service.siwc_logout(params.profile_id.as_deref()),
            )?)
        }
        "dsaccount.status" => encode(service_call(service.ds_status())?),
        "dsaccount.balance" => encode(service_call(service.ds_balance())?),
        "dsaccount.bonuses" => encode(service_call(service.ds_bonuses())?),
        "dsaccount.sign_in.start" => {
            let params: DsAccountSignInStartParams = decode(params)?;
            encode(service_call(
                service.ds_login_start(params.locale.as_deref(), params.port),
            )?)
        }
        "dsaccount.sign_in.status" => encode(service_call(service.ds_login_poll())?),
        "dsaccount.sign_in.cancel" => {
            let params: DsAccountAttemptParams = decode(params)?;
            service_call(service.ds_login_cancel(&params.attempt_id))?;
            encode(())
        }
        "dsaccount.sign_out" => {
            service_call(service.ds_logout())?;
            encode(())
        }
        "dsaccount.bonus.ack" => {
            let params: DsAccountBonusAckParams = decode(params)?;
            service_call(service.ds_bonus_ack(&params.order_id))?;
            encode(())
        }
        "dsaccount.models" => encode(service_call(service.ds_models())?),
        "dsaccount.verify" => encode(service_call(service.ds_verify())?),
        _ => Err(format!("unknown account service method: {method}")),
    }
}

/// Export every account service root and its transitive DTO dependencies.
#[cfg(feature = "ts")]
pub fn export_types(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    use ts_rs::TS;
    macro_rules! roots { ($($ty:ty),* $(,)?) => { $(<$ty>::export_all(config)?;)* }; }
    roots!(
        AccountsEmptyParams,
        SiwcProfileParams,
        SiwcSignInStartParams,
        SiwcFlowParams,
        SiwcProfileSelectParams,
        DsAccountSignInStartParams,
        DsAccountAttemptParams,
        DsAccountBonusAckParams,
        SiwcStatusResult,
        SiwcProfilesResult,
        SiwcModel,
        SiwcSignInStartResult,
        SiwcSignInStatusResult,
        SiwcSignOutResult,
        DsAccountStatusResult,
        DsAccountBalanceResult,
        DsAccountBonus,
        DsAccountSignInStartResult,
        DsAccountSignInStatusResult,
        DsAccountVerifyResult,
        DsAccountModel,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor(method: &str) -> &TypedMethodInfo {
        TYPED_METHODS
            .iter()
            .find(|entry| entry.method == method)
            .expect("account descriptor")
    }

    #[test]
    fn descriptors_cover_both_account_catalogs_exactly_and_require_admin() {
        let mut actual: Vec<_> = TYPED_METHODS
            .iter()
            .map(|entry| {
                assert!(
                    entry.info.admin_only,
                    "{} must remain admin-only",
                    entry.method
                );
                assert!(!entry.info.requires_session);
                assert_eq!(Some(entry.info), super::super::lookup(entry.method));
                entry.method
            })
            .collect();
        let mut expected: Vec<_> = qaqh_siwc::methods::ALL
            .iter()
            .chain(qaqh_dsaccount::methods::ALL)
            .copied()
            .collect();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        actual.dedup();
        assert_eq!(actual.len(), TYPED_METHODS.len());
        assert_eq!(descriptor("dsaccount.verify").info, WRITE_ADMIN);
    }

    #[test]
    fn required_account_parameters_and_types_are_enforced() {
        for method in [
            "siwc.sign_in.status",
            "siwc.sign_in.cancel",
            "siwc.profile.select",
            "dsaccount.sign_in.cancel",
            "dsaccount.bonus.ack",
        ] {
            assert!(
                (descriptor(method).validate_params)(&json!({})).is_err(),
                "{method}"
            );
        }
        for (method, invalid) in [
            ("siwc.models", json!({"profile_id": 7})),
            ("siwc.sign_in.start", json!({"new_profile": "true"})),
            ("siwc.sign_in.start", json!({"reconsent": 1})),
            ("siwc.sign_out", json!({"profile_id": false})),
            ("dsaccount.sign_in.start", json!({"locale": false})),
            ("dsaccount.sign_in.start", json!({"port": -1})),
            ("dsaccount.sign_in.start", json!({"port": 1.5})),
            ("dsaccount.sign_in.start", json!({"port": "1234"})),
        ] {
            assert!(
                (descriptor(method).validate_params)(&invalid).is_err(),
                "{method}"
            );
        }
        // Keep the existing port fallback for values outside u16, not a wire change.
        (descriptor("dsaccount.sign_in.start").validate_params)(&json!({"port": 65536})).unwrap();
        (descriptor("siwc.sign_in.start").validate_params)(&json!({})).unwrap();
        (descriptor("siwc.models").validate_params)(&json!({})).unwrap();
    }

    #[test]
    fn result_fixtures_cover_every_account_method() {
        // P1-4：结果形状由具体 DTO 直接 round-trip 断言——descriptor 的
        // `validate_result` 运行时往返已物理删除，这里的类型清单即唯一形状权威。
        fn check<T: DeserializeOwned>(seen: &mut usize, method: &str, value: Value) {
            *seen += 1;
            serde_json::from_value::<T>(value)
                .unwrap_or_else(|error| panic!("{method}: {error}"));
            assert!(
                serde_json::from_value::<T>(json!(42)).is_err(),
                "{method} 的 DTO 不得接受 number 结果"
            );
        }
        let siwc_status = json!({"status": "disconnected", "sharing": false, "profiles": 0,
            "usageUrl": "https://example.invalid/usage", "apiBase": "https://example.invalid/v1"});
        let ds_flow = json!({"attempt_id": null, "state": "idle", "authorize_url": null,
            "expires_at_ms": 0, "error": null});
        let mut seen = 0usize;
        check::<SiwcStatusResult>(&mut seen, "siwc.status", siwc_status.clone());
        check::<SiwcProfilesResult>(&mut seen, "siwc.profiles", json!({"active": null, "profiles": [], "pending": []}));
        check::<Vec<SiwcModel>>(&mut seen, "siwc.models", json!([{"slug": "model", "displayName": "Model"}]));
        check::<SiwcSignInStartResult>(&mut seen, "siwc.sign_in.start", json!({"flowId": "flow", "authorizeUrl": "https://example.invalid/auth",
                "redirectUri": "http://127.0.0.1:1234/callback", "expiresAtMs": 123,
                "usageUrl": "https://example.invalid/usage"}));
        check::<SiwcSignInStatusResult>(&mut seen, "siwc.sign_in.status", json!({"flowId": "flow", "state": "pending", "expiresAtMs": 123}));
        check::<()>(&mut seen, "siwc.sign_in.cancel", Value::Null);
        check::<SiwcStatusResult>(&mut seen, "siwc.profile.select", siwc_status.clone());
        check::<SiwcSignOutResult>(&mut seen, "siwc.sign_out", json!({"profileId": "profile", "revoked": false, "hadRefreshToken": true,
                "usageUrl": "https://example.invalid/usage"}));
        check::<DsAccountStatusResult>(&mut seen, "dsaccount.status", json!({"signedIn": false, "account": null, "storageError": null,
                "inferenceOrigin": "https://example.invalid", "usageUrl": "https://example.invalid/usage",
                "topUpUrl": "https://example.invalid/topup", "flow": {"attemptId": null,
                    "state": "idle", "authorizeUrl": null, "expiresAtMs": 0, "error": null},
                "revoke": {"state": "idle", "attempts": 0, "message": null}}));
        check::<DsAccountBalanceResult>(&mut seen, "dsaccount.balance", json!({"recharge": [{"currency": "CNY", "balance": "0E-16",
                "tokenEstimation": null}], "bonus": [], "totalCost": [{"currency": "CNY", "amount": "1.23"}],
                "hasUsableBalance": false}));
        check::<Vec<DsAccountBonus>>(&mut seen, "dsaccount.bonuses", json!([{"orderId": "order", "campaign": "campaign", "amount": "10",
                "currency": "CNY", "grantedAt": "2026-01-01", "expiresAt": "2027-01-01", "message": "bonus"}]));
        check::<DsAccountSignInStartResult>(&mut seen, "dsaccount.sign_in.start", json!({"attemptId": "attempt", "authorizeUrl": "https://example.invalid/auth",
                "redirectUri": "http://127.0.0.1:1234/callback", "expiresIn": 120}));
        check::<DsAccountSignInStatusResult>(&mut seen, "dsaccount.sign_in.status", ds_flow.clone());
        check::<()>(&mut seen, "dsaccount.sign_in.cancel", Value::Null);
        check::<()>(&mut seen, "dsaccount.sign_out", Value::Null);
        check::<()>(&mut seen, "dsaccount.bonus.ack", Value::Null);
        check::<Vec<DsAccountModel>>(&mut seen, "dsaccount.models", json!([{"id": "model", "effort": {"supported_levels": ["high"]}}]));
        check::<DsAccountVerifyResult>(&mut seen, "dsaccount.verify", json!({"valid": false, "reason": "synthetic failure", "cleared": false}));
        assert_eq!(seen, TYPED_METHODS.len());
    }

    #[test]
    fn tagged_flow_results_reject_bad_discriminants_and_missing_variant_fields() {
        for value in [
            json!({"flowId": "f", "state": "unknown"}),
            json!({"flowId": "f", "state": "completed"}),
            json!({"flowId": "f", "state": "pending"}),
            json!({"flowId": "f", "state": "failed", "error": {"message": "failed"}}),
        ] {
            assert!(serde_json::from_value::<SiwcSignInStatusResult>(value).is_err());
        }
        for state in [
            "idle",
            "authorizing",
            "exchanging",
            "signed-in",
            "failed",
            "cancelled",
        ] {
            serde_json::from_value::<DsAccountSignInStatusResult>(json!({"attempt_id": null,
                "state": state, "authorize_url": null, "expires_at_ms": 0, "error": null}))
            .unwrap();
        }
        assert!(serde_json::from_value::<Vec<DsAccountModel>>(json!([{"effort": {}}])).is_err());
    }

    #[test]
    fn present_nullable_fields_are_not_optional_keys() {
        assert!(serde_json::from_value::<SiwcProfilesResult>(
            json!({"profiles": [], "pending": []})
        )
        .is_err());
        assert!(serde_json::from_value::<DsAccountVerifyResult>(
            json!({"valid": true, "cleared": false})
        )
        .is_err());
        assert!(serde_json::from_value::<DsAccountSignInStatusResult>(
            json!({"state": "idle", "expires_at_ms": 0})
        )
        .is_err());
    }

    #[test]
    fn response_dtos_preserve_presence_amounts_and_model_extensions_without_secrets() {
        let status = json!({"status": "connected", "sharing": true, "profiles": 1, "profileId": "p",
            "label": "Synthetic", "usageUrl": "https://example.invalid", "apiBase": "https://example.invalid/v1",
            "access_token": "synthetic-secret", "credentials": "synthetic-ciphertext"});
        let projected = project::<SiwcStatusResult>(status.clone()).unwrap();
        assert!(projected.get("access_token").is_none());
        assert!(projected.get("credentials").is_none());
        assert!(projected.get("email").is_none());
        assert_eq!(projected["profileId"], status["profileId"]);
        let model = json!([{"id": "synthetic", "context_length": 12345,
            "effort": {"supported_levels": ["high", "low"]}, "provider_extension": {"x": true}}]);
        assert_eq!(
            project::<Vec<DsAccountModel>>(model.clone()).unwrap(),
            model
        );
        let wallet = json!({"currency": "CNY", "balance": "0E-16", "tokenEstimation": null});
        assert_eq!(project::<DsAccountWallet>(wallet.clone()).unwrap(), wallet);
    }
}
