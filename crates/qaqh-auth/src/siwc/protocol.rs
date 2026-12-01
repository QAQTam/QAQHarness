
use serde_json::Value;

use crate::siwc::error::{SiwcCode, SiwcError};
use crate::siwc::http::Http;

pub const ISSUER: &str = "https://auth.openai.com";

pub const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";

pub const RESOURCE: &str = "https://api.openai.com/v1";

pub const API_BASE: &str = "https://api.openai.com/v1";

pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

pub const SHARING_SCOPE: &str = "chatgpt.tokens.use.direct";

pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";

pub const CALLBACK_PATH: &str = "/auth/callback";

pub const DEFAULT_CALLBACK_PORT: u16 = 1455;

pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";

pub const SIGN_IN_TTL_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub revocation_endpoint: Option<String>,
}

impl Discovery {
    pub fn document_url(issuer: &str) -> String {
        format!("{issuer}{DISCOVERY_PATH}")
    }

    pub fn load(http: &Http, issuer: &str) -> Result<Self, SiwcError> {
        let response = http.get(&Self::document_url(issuer), None)?;
        if !response.is_success() {
            return Err(SiwcError::new(
                SiwcCode::DiscoveryUnavailable,
                format!("discovery 返回 HTTP {}", response.status),
            )
            .with_request_id(response.request_id.clone()));
        }
        Self::parse(&response.body, issuer)
    }

    pub fn parse(raw: &str, expected_issuer: &str) -> Result<Self, SiwcError> {
        let value: Value = serde_json::from_str(raw).map_err(|e| {
            SiwcError::new(
                SiwcCode::DiscoveryUnavailable,
                format!("discovery JSON 非法: {e}"),
            )
        })?;
        Self::from_json(&value, expected_issuer)
    }

    pub fn from_json(value: &Value, expected_issuer: &str) -> Result<Self, SiwcError> {
        let issuer = value
            .get("issuer")
            .and_then(Value::as_str)
            .ok_or_else(|| SiwcError::new(SiwcCode::DiscoveryUnavailable, "discovery 缺 issuer"))?;
        if issuer != expected_issuer {
            return Err(SiwcError::new(
                SiwcCode::DiscoveryUnavailable,
                format!("discovery issuer 非预期: {issuer}（期望 {expected_issuer}）"),
            ));
        }
        let required = |key: &str| -> Result<String, SiwcError> {
            let raw = value.get(key).and_then(Value::as_str).ok_or_else(|| {
                SiwcError::new(
                    SiwcCode::DiscoveryUnavailable,
                    format!("discovery 缺 {key}"),
                )
            })?;
            if !same_origin(raw, expected_issuer) {
                return Err(SiwcError::new(
                    SiwcCode::DiscoveryUnavailable,
                    format!("discovery {key} 越出 issuer origin: {raw}"),
                ));
            }
            Ok(raw.to_owned())
        };
        let revocation_endpoint = match value.get("revocation_endpoint") {
            Some(Value::String(raw)) => {
                if !same_origin(raw, expected_issuer) {
                    return Err(SiwcError::new(
                        SiwcCode::DiscoveryUnavailable,
                        format!("discovery revocation_endpoint 越出 issuer origin: {raw}"),
                    ));
                }
                Some(raw.clone())
            }
            _ => None,
        };
        Ok(Self {
            issuer: issuer.to_owned(),
            authorization_endpoint: required("authorization_endpoint")?,
            token_endpoint: required("token_endpoint")?,
            jwks_uri: required("jwks_uri")?,
            revocation_endpoint,
        })
    }
}

fn same_origin(candidate: &str, reference: &str) -> bool {
    fn origin(raw: &str) -> Option<(String, String, Option<u16>)> {
        let (scheme, rest) = raw.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let authority = rest.split(['/', '?', '#']).next()?;
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse::<u16>().ok()),
            None => (authority, None),
        };
        Some((scheme, host.to_ascii_lowercase(), port))
    }
    match (origin(candidate), origin(reference)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{
        "issuer": "https://auth.openai.com",
        "authorization_endpoint": "https://auth.openai.com/api/accounts/authorize",
        "token_endpoint": "https://auth.openai.com/api/accounts/oauth/token",
        "jwks_uri": "https://auth.openai.com/.well-known/jwks.json",
        "revocation_endpoint": "https://auth.openai.com/api/accounts/oauth/revoke"
    }"#;

    #[test]
    fn parses_production_discovery() {
        let discovery = Discovery::parse(GOOD, ISSUER).expect("good discovery");
        assert_eq!(discovery.issuer, ISSUER);
        assert_eq!(
            discovery.token_endpoint,
            "https://auth.openai.com/api/accounts/oauth/token"
        );
        assert!(discovery.revocation_endpoint.is_some());
        assert_eq!(
            Discovery::document_url(ISSUER),
            "https://auth.openai.com/.well-known/openid-configuration"
        );
    }

    #[test]
    fn rejects_foreign_issuer_or_endpoint() {
        let foreign_issuer = GOOD.replace(
            "\"issuer\": \"https://auth.openai.com\"",
            "\"issuer\": \"https://evil.example\"",
        );
        assert_eq!(
            Discovery::parse(&foreign_issuer, ISSUER)
                .expect_err("must reject")
                .code(),
            SiwcCode::DiscoveryUnavailable
        );

        let hijacked = GOOD.replace(
            "https://auth.openai.com/api/accounts/oauth/token",
            "https://evil.example/oauth/token",
        );
        assert_eq!(
            Discovery::parse(&hijacked, ISSUER)
                .expect_err("must reject")
                .code(),
            SiwcCode::DiscoveryUnavailable
        );
    }

    #[test]
    fn issuer_is_injectable_for_loopback_providers() {
        let mock = r#"{
            "issuer": "http://127.0.0.1:9/",
            "authorization_endpoint": "http://127.0.0.1:9/authorize",
            "token_endpoint": "http://127.0.0.1:9/token",
            "jwks_uri": "http://127.0.0.1:9/jwks"
        }"#;
        let discovery = Discovery::parse(mock, "http://127.0.0.1:9/").expect("mock issuer");
        assert_eq!(discovery.token_endpoint, "http://127.0.0.1:9/token");

        assert!(Discovery::parse(mock, ISSUER).is_err());
    }

    #[test]
    fn revocation_endpoint_is_optional() {
        let json = serde_json::json!({
            "issuer": ISSUER,
            "authorization_endpoint": "https://auth.openai.com/authorize",
            "token_endpoint": "https://auth.openai.com/token",
            "jwks_uri": "https://auth.openai.com/jwks"
        });
        let discovery = Discovery::from_json(&json, ISSUER).expect("optional revocation");
        assert!(discovery.revocation_endpoint.is_none());
    }
}
