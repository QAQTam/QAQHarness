
use serde::Deserialize;
use serde_json::Value;

use crate::dsaccount::error::{DsCode, DsError};

pub fn is_decimal(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0usize;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - frac_start;
    }
    if int_digits == 0 && frac_digits == 0 {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == bytes.len()
}

pub fn decimal_to_f64(value: &str) -> Option<f64> {
    if !is_decimal(value) {
        return None;
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Wallet {

    pub currency: String,

    pub balance: String,

    #[serde(default)]
    pub token_estimation: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TotalCost {

    pub currency: String,

    pub amount: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Summary {

    #[serde(default)]
    pub normal_wallets: Vec<Wallet>,

    #[serde(default)]
    pub bonus_wallets: Vec<Wallet>,

    #[serde(default)]
    pub total_costs: Vec<TotalCost>,
}

impl Summary {

    pub fn recharge(&self, currency: &str) -> Option<&Wallet> {
        self.normal_wallets
            .iter()
            .find(|wallet| wallet.currency == currency)
    }

    pub fn bonus(&self, currency: &str) -> Option<&Wallet> {
        self.bonus_wallets
            .iter()
            .find(|wallet| wallet.currency == currency)
    }

    pub fn total_cost(&self, currency: &str) -> Option<&TotalCost> {
        self.total_costs
            .iter()
            .find(|cost| cost.currency == currency)
    }

    pub fn has_usable_balance(&self) -> bool {
        self.normal_wallets
            .iter()
            .chain(self.bonus_wallets.iter())
            .filter_map(|wallet| decimal_to_f64(&wallet.balance))
            .any(|balance| balance > 0.0)
    }
}

#[derive(Debug, Deserialize)]
struct RawUser {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    mobile: Option<String>,
    #[serde(default)]
    mobile_number: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    id_profile: Option<RawIdentity>,
}

#[derive(Debug, Deserialize)]
struct RawIdentity {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    picture: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    locale: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountProfile {

    pub id: Option<String>,

    pub name: Option<String>,

    pub avatar_url: Option<String>,

    pub contact: Option<String>,

    pub provider: Option<String>,

    pub locale: Option<String>,

    pub currency: Option<String>,
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

pub fn project_profile(user: &Value) -> Result<AccountProfile, DsError> {
    let raw: RawUser = serde_json::from_value(user.clone())
        .map_err(|error| DsError::new(DsCode::Protocol, format!("资料形状不符: {error}")))?;
    let identity = raw.id_profile.as_ref();
    Ok(AccountProfile {
        id: non_empty(&raw.id).map(str::to_string),
        name: identity
            .and_then(|value| non_empty(&value.name))
            .map(str::to_string),
        avatar_url: identity
            .and_then(|value| non_empty(&value.picture))
            .map(str::to_string),
        contact: non_empty(&raw.mobile)
            .or_else(|| non_empty(&raw.mobile_number))
            .or_else(|| non_empty(&raw.email))
            .map(str::to_string),
        provider: identity
            .and_then(|value| non_empty(&value.provider))
            .map(str::to_string),
        locale: identity
            .and_then(|value| non_empty(&value.locale))
            .map(str::to_string),
        currency: non_empty(&raw.currency).map(str::to_string),
    })
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Bonus {

    pub order_id: String,

    #[serde(default)]
    pub campaign: String,

    pub amount: String,

    pub currency: String,

    #[serde(default)]
    pub granted_at: String,

    #[serde(default)]
    pub expires_at: String,

    #[serde(default)]
    pub msg: String,
}

pub fn parse_bonuses(value: &Value) -> Result<Vec<Bonus>, DsError> {
    serde_json::from_value(value.clone())
        .map_err(|error| DsError::new(DsCode::Protocol, format!("赠额形状不符: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMMARY: &str = r#"{"normal_wallets":[{"currency":"CNY","balance":"0E-16","token_estimation":"0"}],"bonus_wallets":[{"currency":"CNY","balance":"0","token_estimation":"0"}],"total_costs":[{"currency":"CNY","amount":"12.3400000000000000"}]}"#;

    const USER: &str = r#"{"id":"00000000-0000-4000-8000-000000000000","email":"","mobile_number":"138******00","area_code":"+86","status":0,"id_profile":{"provider":"WECHAT","id":"11111111-1111-4111-8111-111111111111","picture":"https://static.deepseek.com/user-avatar/example","name":"测试用户","locale":"zh_CN","email":null},"feature_gates":{"PAYMENT":true,"APPLE_PAY_ENABLED":true},"currency":"CNY","register_client_type":"PLATFORM","balance_alert":{"CNY":{"enabled":false,"alert_bound":"1"}}}"#;

    #[test]
    fn decimal_grammar_accepts_what_the_platform_sends() {
        for valid in [
            "0",
            "0E-16",
            "1e+3",
            "12.3400000000000000",
            "-1.5",
            "1.",
            ".5",
            "-.5",
            "1E3",
        ] {
            assert!(is_decimal(valid), "{valid} 应当合法");
        }
        for invalid in [
            "", "-", ".", "abc", "1e", "1.2.3", "0x10", "NaN", "Infinity", "+1", " 1",
        ] {
            assert!(!is_decimal(invalid), "{invalid} 应当非法");
        }
    }

    #[test]
    fn decimal_projection_keeps_authority_in_the_raw_string() {

        assert_eq!(decimal_to_f64("0E-16"), Some(0.0));
        assert_eq!(decimal_to_f64("1e+3"), Some(1000.0));
        assert_eq!(decimal_to_f64("12.3400000000000000"), Some(12.34));
        assert_eq!(decimal_to_f64("oops"), None);
        assert_eq!(decimal_to_f64("1e400"), None, "超范围必须 None，不能是 inf");
    }

    #[test]
    fn summary_keeps_the_raw_amounts_and_the_fields_the_reference_drops() {
        let summary: Summary = serde_json::from_str(SUMMARY).expect("实测载荷必须能解");
        let recharge = summary.recharge("CNY").expect("充值钱包");
        assert_eq!(recharge.balance, "0E-16", "原串必须原样保留");
        assert_eq!(recharge.token_estimation.as_deref(), Some("0"));
        assert_eq!(summary.bonus("CNY").expect("赠金钱包").balance, "0");
        assert_eq!(
            summary.total_cost("CNY").expect("累计消费").amount,
            "12.3400000000000000",
            "参照实现的 schema 丢掉了 total_costs，我们必须留着"
        );
        assert!(!summary.has_usable_balance(), "0E-16 与 0 都不算有额度");
        assert!(summary.recharge("USD").is_none());
    }

    #[test]
    fn a_positive_wallet_counts_as_usable() {
        let summary: Summary = serde_json::from_str(
            r#"{"normal_wallets":[{"currency":"CNY","balance":"0"}],"bonus_wallets":[{"currency":"CNY","balance":"10.00"}]}"#,
        )
        .expect("载荷");
        assert!(summary.has_usable_balance());
        let unparsable: Summary =
            serde_json::from_str(r#"{"normal_wallets":[{"currency":"CNY","balance":"???"}]}"#)
                .expect("形状合法即可");
        assert!(!unparsable.has_usable_balance(), "解不出数不等于有额度");
    }

    #[test]
    fn profile_uses_the_masked_mobile_before_the_empty_email() {
        let user: Value = serde_json::from_str(USER).expect("用户对象");
        let profile = project_profile(&user).expect("投影");
        assert_eq!(
            profile.contact.as_deref(),
            Some("138******00"),
            "微信账号 email 为空，必须落到手机"
        );
        assert_eq!(profile.name.as_deref(), Some("测试用户"));
        assert_eq!(profile.provider.as_deref(), Some("WECHAT"));
        assert_eq!(profile.currency.as_deref(), Some("CNY"));
        assert_eq!(profile.locale.as_deref(), Some("zh_CN"));
        assert!(profile.avatar_url.is_some());
        assert!(profile.id.is_some());
    }

    #[test]
    fn bonuses_map_every_wire_field_and_tolerate_an_empty_list() {
        let empty: Value = serde_json::from_str("[]").expect("空数组");
        assert!(parse_bonuses(&empty).expect("空列表合法").is_empty());

        let list: Value = serde_json::from_str(
            r#"[{"order_id":"22222222-2222-4222-8222-222222222222","campaign":"welcome","amount":"10.00","currency":"CNY","granted_at":"2026-10-01T00:00:00Z","expires_at":"2026-11-01T00:00:00Z","msg":"新用户赠金"}]"#,
        )
        .expect("赠额数组");
        let bonuses = parse_bonuses(&list).expect("解析");
        assert_eq!(bonuses.len(), 1);
        assert_eq!(bonuses[0].amount, "10.00");
        assert_eq!(bonuses[0].currency, "CNY");
        assert_eq!(bonuses[0].msg, "新用户赠金");
        assert!(is_decimal(&bonuses[0].amount));
    }

    #[test]
    fn profile_projection_ignores_the_token_field_the_endpoint_echoes() {

        let user: Value = serde_json::from_str(
            r#"{"id":"00000000-0000-4000-8000-000000000000","token":"SECRET-SHOULD-NOT-SURVIVE","id_profile":{"name":"测试用户"}}"#,
        )
        .expect("用户对象");
        let profile = project_profile(&user).expect("投影");
        assert_eq!(profile.name.as_deref(), Some("测试用户"));
        assert!(
            !format!("{profile:?}").contains("SECRET-SHOULD-NOT-SURVIVE"),
            "投影不得携带 token：{profile:?}"
        );
    }
}
