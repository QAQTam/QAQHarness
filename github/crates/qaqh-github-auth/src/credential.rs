use std::fmt;

use qaqh_github_types::{AuthCapabilities, AuthSnapshot};
use serde::{Deserialize, Serialize};

use crate::error::AuthError;

pub const DEFAULT_WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthToken {
    access_token: String,
    token_type: String,
    scopes: Vec<String>,
    obtained_at_unix: i64,
    login: Option<String>,
    #[serde(default)]
    expires_at_unix: Option<i64>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    refresh_token_expires_at_unix: Option<i64>,
}

impl OAuthToken {
    pub fn new(
        access_token: String,
        token_type: String,
        scopes: Vec<String>,
        obtained_at_unix: i64,
        login: Option<String>,
    ) -> Result<Self, AuthError> {
        let trimmed = access_token.trim();
        if trimmed.is_empty() {
            return Err(AuthError::InvalidPayload(
                "access_token must not be empty".into(),
            ));
        }
        Ok(Self {
            access_token: trimmed.to_owned(),
            token_type: if token_type.trim().is_empty() {
                "bearer".to_owned()
            } else {
                token_type.trim().to_owned()
            },
            scopes,
            obtained_at_unix,
            login,
            expires_at_unix: None,
            refresh_token: None,
            refresh_token_expires_at_unix: None,
        })
    }

    pub fn with_expiry(
        mut self,
        expires_at_unix: Option<i64>,
        refresh_token: Option<String>,
        refresh_token_expires_at_unix: Option<i64>,
    ) -> Self {
        self.expires_at_unix = expires_at_unix;
        self.refresh_token = refresh_token.filter(|s| !s.trim().is_empty());
        self.refresh_token_expires_at_unix = refresh_token_expires_at_unix;
        self
    }

    pub fn expires_at_unix(&self) -> Option<i64> {
        self.expires_at_unix
    }

    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    pub fn refresh_token_expires_at_unix(&self) -> Option<i64> {
        self.refresh_token_expires_at_unix
    }

    pub fn is_expired_at(&self, now_unix: i64, skew_secs: i64) -> bool {
        self.expires_at_unix
            .is_some_and(|exp| now_unix.saturating_add(skew_secs) >= exp)
    }

    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn token_type(&self) -> &str {
        &self.token_type
    }

    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    pub fn obtained_at_unix(&self) -> i64 {
        self.obtained_at_unix
    }

    pub fn login(&self) -> Option<&str> {
        self.login.as_deref()
    }

    pub fn with_login(mut self, login: Option<String>) -> Self {
        self.login = login;
        self
    }

    pub fn authorization_header(&self) -> String {
        format!("Bearer {}", self.access_token)
    }
}

impl fmt::Debug for OAuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthToken")
            .field("access_token", &"[REDACTED]")
            .field("token_type", &self.token_type)
            .field("scopes", &self.scopes)
            .field("obtained_at_unix", &self.obtained_at_unix)
            .field("login", &self.login)
            .field("expires_at_unix", &self.expires_at_unix)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token_expires_at_unix",
                &self.refresh_token_expires_at_unix,
            )
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub expires_unix: Option<i64>,
}

impl fmt::Debug for WebCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebCookie")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .field("domain", &self.domain)
            .field("http_only", &self.http_only)
            .field("expires_unix", &self.expires_unix)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSession {
    cookies: Vec<WebCookie>,
    user_agent: String,
    captured_at_unix: i64,
}

impl WebSession {
    pub fn from_cookies(
        cookies: Vec<WebCookie>,
        user_agent: Option<String>,
        captured_at_unix: i64,
    ) -> Result<Self, AuthError> {
        let filtered: Vec<WebCookie> = cookies
            .into_iter()
            .filter(|c| is_github_cookie_domain(&c.domain))
            .filter(|c| !c.name.trim().is_empty() && !c.value.is_empty())
            .filter(|c| !contains_header_ctl(&c.name) && !contains_header_ctl(&c.value))
            .collect();

        let has_user_session = filtered
            .iter()
            .any(|c| c.name == "user_session" && !c.value.is_empty());
        if !has_user_session {
            return Err(AuthError::MissingUserSessionCookie);
        }

        let ua = user_agent
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_WEB_USER_AGENT.to_owned());

        Ok(Self {
            cookies: filtered,
            user_agent: ua,
            captured_at_unix,
        })
    }

    /// Parses Playwright `storage-state.json` (same format produced by `D:\githubapi\probes\ts\login.ts`).
    pub fn from_playwright_storage_state_json(
        raw_json: &str,
        captured_at_unix: i64,
    ) -> Result<Self, AuthError> {
        #[derive(Deserialize)]
        struct StorageState {
            cookies: Vec<PlaywrightCookie>,
        }
        #[derive(Deserialize)]
        struct PlaywrightCookie {
            name: String,
            value: String,
            domain: String,
            #[serde(rename = "httpOnly", default)]
            http_only: bool,
            #[serde(default)]
            expires: Option<f64>,
        }

        let parsed: StorageState = serde_json::from_str(raw_json)
            .map_err(|e| AuthError::InvalidPayload(format!("storage-state json: {e}")))?;
        let cookies = parsed
            .cookies
            .into_iter()
            .map(|c| WebCookie {
                name: c.name,
                value: c.value,
                domain: c.domain,
                http_only: c.http_only,
                expires_unix: c
                    .expires
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v as i64),
            })
            .collect();
        Self::from_cookies(cookies, None, captured_at_unix)
    }

    pub fn cookie_header(&self) -> String {
        let mut out = String::new();
        for (idx, c) in self.cookies.iter().enumerate() {
            if idx > 0 {
                out.push_str("; ");
            }
            out.push_str(&c.name);
            out.push('=');
            out.push_str(&c.value);
        }
        out
    }

    pub fn cookie_names(&self) -> Vec<&str> {
        self.cookies.iter().map(|c| c.name.as_str()).collect()
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    pub fn captured_at_unix(&self) -> i64 {
        self.captured_at_unix
    }
}

impl fmt::Debug for WebSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSession")
            .field("cookie_count", &self.cookies.len())
            .field("cookie_names", &self.cookie_names())
            .field("captured_at_unix", &self.captured_at_unix)
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub oauth: Option<OAuthToken>,
    pub web: Option<WebSession>,
}

impl StoredCredentials {
    pub fn snapshot(&self) -> AuthSnapshot {
        AuthSnapshot {
            login: self
                .oauth
                .as_ref()
                .and_then(|t| t.login().map(ToOwned::to_owned)),
            scopes: self
                .oauth
                .as_ref()
                .map(|t| t.scopes().to_vec())
                .unwrap_or_default(),
            capabilities: AuthCapabilities {
                has_oauth_token: self.oauth.is_some(),
                has_web_session: self.web.is_some(),
            },
        }
    }
}

fn is_github_cookie_domain(domain: &str) -> bool {
    let lower = domain.trim().to_ascii_lowercase();
    lower == "github.com" || lower == ".github.com"
}

fn contains_header_ctl(raw: &str) -> bool {
    raw.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_and_cookies_in_debug_output() {
        let token = OAuthToken::new(
            "gho_super_secret_value_12345".into(),
            "bearer".into(),
            vec!["repo".into()],
            1_700_000_000,
            Some("QAQTam".into()),
        )
        .expect("token");
        let dbg = format!("{token:?}");
        assert!(!dbg.contains("gho_super_secret_value_12345"));
        assert!(dbg.contains("[REDACTED]"));

        let session = WebSession::from_cookies(
            vec![
                WebCookie {
                    name: "user_session".into(),
                    value: "secret_cookie_xyz".into(),
                    domain: "github.com".into(),
                    http_only: true,
                    expires_unix: None,
                },
                WebCookie {
                    name: "evil".into(),
                    value: "drop_me".into(),
                    domain: "evil.example".into(),
                    http_only: false,
                    expires_unix: None,
                },
            ],
            None,
            1_700_000_000,
        )
        .expect("session");
        let sdbg = format!("{session:?}");
        assert!(!sdbg.contains("secret_cookie_xyz"));
        assert_eq!(session.cookie_names(), vec!["user_session"]);
        assert_eq!(session.cookie_header(), "user_session=secret_cookie_xyz");
    }

    #[test]
    fn fails_closed_without_user_session_cookie() {
        let err = WebSession::from_cookies(
            vec![WebCookie {
                name: "logged_in".into(),
                value: "yes".into(),
                domain: ".github.com".into(),
                http_only: false,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect_err("must reject missing user_session");
        assert!(matches!(err, AuthError::MissingUserSessionCookie));
    }

    #[test]
    fn imports_playwright_storage_state_json() {
        let json = r#"{
            "cookies": [
                {"name": "user_session", "value": "abc123", "domain": "github.com", "httpOnly": true, "expires": -1},
                {"name": "logged_in", "value": "yes", "domain": ".github.com", "httpOnly": true, "expires": 1800000000.0},
                {"name": "other", "value": "nope", "domain": "gist.github.com", "httpOnly": false, "expires": -1}
            ]
        }"#;
        let session =
            WebSession::from_playwright_storage_state_json(json, 1_700_000_000).expect("import");
        assert_eq!(session.cookie_names(), vec!["user_session", "logged_in"]);
    }
}
