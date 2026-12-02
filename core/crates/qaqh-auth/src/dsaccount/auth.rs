
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dsaccount::account::{AccountProfile, project_profile};
use crate::dsaccount::error::DsError;
use crate::dsaccount::pkce::Pkce;
use crate::dsaccount::protocol::{Locale, callback_uri};

pub const CHALLENGE_METHOD: &str = "S256";

pub const LOGIN_SOURCE_DESKTOP: &str = "desktop";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {

    pub device_id: String,

    pub device_model: String,

    pub os_version: String,
}

impl DeviceInfo {

    pub fn current() -> Self {
        Self {
            device_id: crate::oauth::util::random_uuid_v4(),
            device_model: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            os_version: std::env::consts::OS.to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AuthInitBody {

    pub code_challenge: String,

    pub code_challenge_method: String,

    pub state: String,

    pub redirect_uri: String,

    pub locale: String,

    pub login_source: String,
}

impl AuthInitBody {

    pub fn new(pkce: &Pkce, port: u16, locale: Locale, login_source: &str) -> Self {
        Self {
            code_challenge: pkce.challenge().to_string(),
            code_challenge_method: CHALLENGE_METHOD.to_string(),
            state: pkce.state().to_string(),
            redirect_uri: callback_uri(port),
            locale: locale.wire().to_string(),
            login_source: login_source.to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct AuthInit {

    pub authorize_url: String,

    pub authorize_id: String,

    pub expires_in: u64,
}

#[derive(Debug, Serialize)]
pub struct AuthExchangeBody {

    pub code: String,

    pub code_verifier: String,

    pub redirect_uri: String,

    pub device_id: String,

    pub device_model: String,

    pub os_version: String,
}

impl AuthExchangeBody {

    pub fn new(code: &str, pkce: &Pkce, port: u16, device: &DeviceInfo) -> Self {
        Self {
            code: code.to_string(),
            code_verifier: pkce.verifier().to_string(),
            redirect_uri: callback_uri(port),
            device_id: device.device_id.clone(),
            device_model: device.device_model.clone(),
            os_version: device.os_version.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AuthSession {

    pub token: String,

    #[serde(default)]
    pub authorized_url: Option<String>,

    #[serde(default)]
    pub user: Option<Value>,
}

impl AuthSession {

    pub fn profile(&self) -> Result<AccountProfile, DsError> {
        match &self.user {
            Some(user) => project_profile(user),
            None => Ok(AccountProfile::default()),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AuthCancelBody {

    pub authorize_id: String,

    pub code_verifier: String,
}

impl AuthCancelBody {

    pub fn new(authorize_id: &str, pkce: &Pkce) -> Self {
        Self {
            authorize_id: authorize_id.to_string(),
            code_verifier: pkce.verifier().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_of<T: Serialize>(body: &T) -> Value {
        serde_json::to_value(body).expect("序列化")
    }

    #[test]
    fn auth_init_body_has_exactly_the_fields_the_platform_reads() {
        let pkce = Pkce::new();
        let body = AuthInitBody::new(&pkce, 51337, Locale::ZhCn, LOGIN_SOURCE_DESKTOP);
        let value = value_of(&body);

        let mut keys: Vec<&str> = value
            .as_object()
            .expect("对象")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        let mut expected = [
            "code_challenge",
            "code_challenge_method",
            "state",
            "redirect_uri",
            "locale",
            "login_source",
        ];
        expected.sort_unstable();
        assert_eq!(
            keys, expected,
            "字段集合是与平台的契约，多一个少一个都要显式改这里"
        );
        assert_eq!(
            value["code_challenge"],
            value_of(&pkce.challenge().to_string())
        );
        assert_eq!(value["code_challenge_method"], "S256");
        assert_eq!(value["state"], value_of(&pkce.state().to_string()));
        assert_eq!(
            value["redirect_uri"],
            "http://127.0.0.1:51337/oauth/callback"
        );
        assert_eq!(value["locale"], "zh_CN");
        assert_eq!(value["login_source"], "desktop");

        assert!(
            !value.to_string().contains(pkce.verifier()),
            "verifier 泄进了 auth_init"
        );
    }

    #[test]
    fn auth_exchange_body_carries_the_code_the_verifier_and_the_device() {
        let pkce = Pkce::new();
        let device = DeviceInfo {
            device_id: "11111111-1111-4111-8111-111111111111".to_string(),
            device_model: "windows-x86_64".to_string(),
            os_version: "10.0.26300".to_string(),
        };
        let body = AuthExchangeBody::new("the-code", &pkce, 51337, &device);
        let value = value_of(&body);
        assert_eq!(value["code"], "the-code");
        assert_eq!(value["code_verifier"], pkce.verifier());
        assert_eq!(
            value["redirect_uri"],
            "http://127.0.0.1:51337/oauth/callback"
        );
        assert_eq!(value["device_id"], "11111111-1111-4111-8111-111111111111");
        assert_eq!(value["device_model"], "windows-x86_64");
        assert_eq!(value["os_version"], "10.0.26300");
    }

    #[test]
    fn cancel_body_pairs_the_authorize_id_with_the_same_verifier() {
        let pkce = Pkce::new();
        let value = value_of(&AuthCancelBody::new("auth-id-1", &pkce));
        assert_eq!(value["authorize_id"], "auth-id-1");
        assert_eq!(value["code_verifier"], pkce.verifier());
    }

    #[test]
    fn a_session_without_a_user_still_projects() {
        let session: AuthSession =
            serde_json::from_str(r#"{"token":"t","authorized_url":"https://x/dsh/authorized"}"#)
                .expect("载荷");
        let profile = session.profile().expect("缺 user 不该失败");
        assert_eq!(profile, AccountProfile::default());
        assert_eq!(
            session.authorized_url.as_deref(),
            Some("https://x/dsh/authorized")
        );
    }

    #[test]
    fn a_session_with_a_user_projects_the_profile() {
        let session: AuthSession = serde_json::from_str(
            r#"{"token":"t","user":{"id":"u-1","id_profile":{"name":"测试用户","provider":"WECHAT"}}}"#,
        )
        .expect("载荷");
        let profile = session.profile().expect("投影");
        assert_eq!(profile.id.as_deref(), Some("u-1"));
        assert_eq!(profile.name.as_deref(), Some("测试用户"));
    }

    #[test]
    fn device_info_is_shaped_like_a_model_string() {
        let device = DeviceInfo::current();
        assert_eq!(device.device_id.len(), 36, "UUIDv4 形态");
        assert!(
            device.device_model.contains('-'),
            "os-arch: {}",
            device.device_model
        );
        assert!(!device.os_version.is_empty());
    }
}
