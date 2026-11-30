
pub const PLATFORM_ORIGIN: &str = "https://platform.deepseek.com";

pub const INFERENCE_ORIGIN: &str = "https://api.deepseek.com";

pub const CALLBACK_PATH: &str = "/oauth/callback";

pub const DEFAULT_CALLBACK_PORT: u16 = 51337;

pub const AUTH_INIT_PATH: &str = "/auth-api/v0/dsh/auth_init";

pub const AUTH_EXCHANGE_PATH: &str = "/auth-api/v0/dsh/auth_exchange";

pub const AUTH_CANCEL_PATH: &str = "/auth-api/v0/dsh/auth_cancel";

pub const USERS_CURRENT_PATH: &str = "/auth-api/v0/users/current";

pub const USERS_LOGOUT_PATH: &str = "/auth-api/v0/users/logout";

pub const USER_SUMMARY_PATH: &str = "/api/v0/users/get_user_summary";

pub const UNNOTIFIED_BONUSES_PATH: &str = "/api/v0/users/get_unnotified_bonuses";

pub const ACK_BONUS_PATH: &str = "/api/v0/users/ack_bonus_notified";

pub const WEB_SEARCH_PATH: &str = "/v1/tools/search";

pub const WEB_FETCH_PATH: &str = "/v1/tools/fetch";

pub const AUTH_TOKEN_HEADER: &str = "x-dsh-auth-token";

pub const USAGE_URL: &str = "https://platform.deepseek.com/usage";

pub const TOP_UP_URL: &str = "https://platform.deepseek.com/top_up";

pub const CLIENT_BUNDLE_ID: &str = "x-client-bundle-id";

pub const CLIENT_PLATFORM: &str = "x-client-platform";

pub const CLIENT_VERSION: &str = "x-client-version";

pub const CLIENT_LOCALE: &str = "x-client-locale";

pub const CLIENT_TIMEZONE_OFFSET: &str = "x-client-timezone-offset";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdentity {

    pub version: String,

    pub locale: Locale,

    pub timezone_offset_seconds: i64,

    pub platform: ClientPlatform,
}

impl ClientIdentity {

    pub fn headers(&self) -> [(&'static str, String); 5] {
        [

            (CLIENT_BUNDLE_ID, String::new()),
            (CLIENT_PLATFORM, self.platform.wire().to_string()),
            (CLIENT_VERSION, self.version.clone()),
            (CLIENT_LOCALE, self.locale.wire().to_string()),
            (
                CLIENT_TIMEZONE_OFFSET,
                self.timezone_offset_seconds.to_string(),
            ),
        ]
    }

    pub fn system_timezone_offset_seconds() -> i64 {

        std::env::var("DSACCOUNT_TZ_OFFSET_SECONDS")
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(28_800)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {

    ZhCn,

    EnUs,
}

impl Locale {

    pub fn wire(self) -> &'static str {
        match self {
            Self::ZhCn => "zh_CN",
            Self::EnUs => "en_US",
        }
    }

    pub fn from_ui_language(tag: &str) -> Self {
        let primary = tag
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if primary == "zh" {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPlatform {

    Web,

    DesktopWin,

    DesktopMac,
}

impl ClientPlatform {

    pub fn wire(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::DesktopWin => "desktop-win",
            Self::DesktopMac => "desktop-mac",
        }
    }

    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::DesktopWin
        } else if cfg!(target_os = "macos") {
            Self::DesktopMac
        } else {
            Self::Web
        }
    }
}

pub fn callback_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK_PATH}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_normalizes_only_a_chinese_primary_subtag() {
        for tag in ["zh", "zh-CN", "ZH_hans", "zh-Hans-CN", "zh_TW"] {
            assert_eq!(Locale::from_ui_language(tag), Locale::ZhCn, "{tag}");
        }
        for tag in ["en", "en-US", "fr-FR", "English", "", "zhx"] {
            assert_eq!(Locale::from_ui_language(tag), Locale::EnUs, "{tag}");
        }
    }

    #[test]
    fn client_headers_are_the_five_the_platform_expects() {
        let identity = ClientIdentity {
            version: "2.0.0-beta.3".to_string(),
            locale: Locale::ZhCn,
            timezone_offset_seconds: 28_800,
            platform: ClientPlatform::DesktopWin,
        };
        let headers = identity.headers();
        let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            vec![
                "x-client-bundle-id",
                "x-client-platform",
                "x-client-version",
                "x-client-locale",
                "x-client-timezone-offset",
            ]
        );
        let values: Vec<&str> = headers.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(
            values,
            vec!["", "desktop-win", "2.0.0-beta.3", "zh_CN", "28800"]
        );
    }

    #[test]
    fn callback_uri_is_loopback_with_the_fixed_path() {
        assert_eq!(callback_uri(51337), "http://127.0.0.1:51337/oauth/callback");
        assert_eq!(
            callback_uri(DEFAULT_CALLBACK_PORT),
            "http://127.0.0.1:51337/oauth/callback"
        );

        assert!(callback_uri(1).ends_with(CALLBACK_PATH));
        assert!(callback_uri(1).starts_with("http://127.0.0.1:"));
    }

    #[test]
    fn tz_offset_prefers_the_injected_env_and_defaults_to_utc8() {

        assert_eq!(
            ClientIdentity::system_timezone_offset_seconds(),
            std::env::var("DSACCOUNT_TZ_OFFSET_SECONDS")
                .ok()
                .and_then(|value| value.trim().parse::<i64>().ok())
                .unwrap_or(28_800)
        );
    }
}
