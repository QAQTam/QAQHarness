
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum SiwcCode {

    DiscoveryUnavailable,

    IdentityVerificationUnavailable,

    InvalidIdToken,

    RegistrationIncomplete,

    AccountMismatch,

    InvalidTokenResponse,

    InvalidGrant,

    InvalidClient,

    CallbackPortUnavailable,

    CallbackFailed,

    SignInCancelled,

    SignInRequired,

    RefreshNotReady,

    SharingNotEnabled,

    ConnectionBusy,

    ProfileNotFound,

    StoreFailure,

    InvalidConfig,

    #[serde(rename = "transport_error")]
    Transport,

    #[serde(rename = "subscription_sharing_usage_limit_exceeded")]
    UsageLimitExceeded,

    #[serde(rename = "subscription_sharing_user_not_eligible")]
    UserNotEligible,

    #[serde(rename = "subscription_sharing_usage_unavailable")]
    UsageUnavailable,

    #[serde(rename = "subscription_sharing_unsupported_capability")]
    UnsupportedCapability,

    #[serde(rename = "subscription_sharing_route_not_supported")]
    RouteNotSupported,

    #[serde(rename = "subscription_sharing_invalid_user")]
    InvalidUser,

    #[serde(rename = "chatpass_v2_scope_not_authorized")]
    ScopeNotAuthorized,

    ProviderError,
}

impl SiwcCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryUnavailable => "discovery_unavailable",
            Self::IdentityVerificationUnavailable => "identity_verification_unavailable",
            Self::InvalidIdToken => "invalid_id_token",
            Self::RegistrationIncomplete => "registration_incomplete",
            Self::AccountMismatch => "account_mismatch",
            Self::InvalidTokenResponse => "invalid_token_response",
            Self::InvalidGrant => "invalid_grant",
            Self::InvalidClient => "invalid_client",
            Self::CallbackPortUnavailable => "callback_port_unavailable",
            Self::CallbackFailed => "callback_failed",
            Self::SignInCancelled => "sign_in_cancelled",
            Self::SignInRequired => "sign_in_required",
            Self::RefreshNotReady => "refresh_not_ready",
            Self::SharingNotEnabled => "sharing_not_enabled",
            Self::ConnectionBusy => "connection_busy",
            Self::ProfileNotFound => "profile_not_found",
            Self::StoreFailure => "store_failure",
            Self::InvalidConfig => "invalid_config",
            Self::Transport => "transport_error",
            Self::UsageLimitExceeded => "subscription_sharing_usage_limit_exceeded",
            Self::UserNotEligible => "subscription_sharing_user_not_eligible",
            Self::UsageUnavailable => "subscription_sharing_usage_unavailable",
            Self::UnsupportedCapability => "subscription_sharing_unsupported_capability",
            Self::RouteNotSupported => "subscription_sharing_route_not_supported",
            Self::InvalidUser => "subscription_sharing_invalid_user",
            Self::ScopeNotAuthorized => "chatpass_v2_scope_not_authorized",
            Self::ProviderError => "provider_error",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Transport
                | Self::UsageUnavailable
                | Self::RefreshNotReady
                | Self::CallbackPortUnavailable
        )
    }

    pub fn requires_reauth(self) -> bool {
        matches!(
            self,
            Self::InvalidGrant | Self::InvalidClient | Self::InvalidUser | Self::AccountMismatch
        )
    }

    pub fn needs_user_action(self) -> bool {
        matches!(
            self,
            Self::UsageLimitExceeded | Self::UserNotEligible | Self::ScopeNotAuthorized
        )
    }
}

impl std::fmt::Display for SiwcCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct SiwcError {
    code: SiwcCode,
    message: String,
    request_id: Option<String>,
}

impl SiwcError {
    pub fn new(code: SiwcCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            request_id: None,
        }
    }

    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    pub fn code(&self) -> SiwcCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "code": self.code.as_str(),
            "message": self.message,
            "retryable": self.code.retryable(),
            "requiresReauth": self.code.requires_reauth(),
        });
        if let Some(request_id) = &self.request_id
            && let Some(map) = value.as_object_mut()
        {
            map.insert("requestId".into(), json!(request_id));
        }
        value
    }
}

impl std::fmt::Display for SiwcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for SiwcError {}

impl From<SiwcError> for String {
    fn from(error: SiwcError) -> Self {
        format!("{}: {}", error.code.as_str(), error.message)
    }
}

pub fn classify_provider_error(status: u16, code: Option<&str>) -> SiwcCode {
    match code {
        Some("subscription_sharing_usage_limit_exceeded") => SiwcCode::UsageLimitExceeded,
        Some("subscription_sharing_user_not_eligible") => SiwcCode::UserNotEligible,
        Some("subscription_sharing_usage_unavailable") => SiwcCode::UsageUnavailable,
        Some("subscription_sharing_user_unavailable") => SiwcCode::UsageUnavailable,
        Some("subscription_sharing_unsupported_capability") => SiwcCode::UnsupportedCapability,
        Some("subscription_sharing_route_not_supported") => SiwcCode::RouteNotSupported,
        Some("subscription_sharing_invalid_user") => SiwcCode::InvalidUser,
        Some("chatpass_v2_scope_not_authorized") => SiwcCode::ScopeNotAuthorized,
        Some("chatpass_v2_invalid_authorization_context") => SiwcCode::ScopeNotAuthorized,
        Some("invalid_grant") => SiwcCode::InvalidGrant,
        Some("invalid_refresh_token") | Some("token_expired") | Some("refresh_token_expired") => {
            SiwcCode::InvalidGrant
        }
        Some("refresh_token_invalidated") | Some("refresh_token_reused") => SiwcCode::InvalidGrant,
        Some("invalid_client") => SiwcCode::InvalidClient,
        _ => match status {
            401 => SiwcCode::InvalidUser,
            403 => SiwcCode::UserNotEligible,
            429 => SiwcCode::UsageLimitExceeded,
            500..=599 => SiwcCode::Transport,
            _ => SiwcCode::ProviderError,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_token_family_requires_reauth_but_5xx_does_not() {
        for code in [
            "invalid_grant",
            "invalid_refresh_token",
            "token_expired",
            "refresh_token_expired",
            "refresh_token_invalidated",
            "refresh_token_reused",
        ] {
            let classified = classify_provider_error(400, Some(code));
            assert_eq!(classified, SiwcCode::InvalidGrant, "{code}");
            assert!(classified.requires_reauth(), "{code} 必须要求重登");
            assert!(!classified.retryable(), "{code} 不该无限重试");
        }
        let outage = classify_provider_error(503, None);
        assert_eq!(outage, SiwcCode::Transport);
        assert!(outage.retryable());
        assert!(!outage.requires_reauth(), "5xx 绝不清凭据");
    }

    #[test]
    fn plan_usage_codes_map_to_user_facing_states() {
        assert_eq!(
            classify_provider_error(429, Some("subscription_sharing_usage_limit_exceeded")),
            SiwcCode::UsageLimitExceeded
        );
        assert!(
            classify_provider_error(429, Some("subscription_sharing_usage_limit_exceeded"))
                .needs_user_action()
        );
        assert_eq!(
            classify_provider_error(400, Some("subscription_sharing_unsupported_capability")),
            SiwcCode::UnsupportedCapability
        );
        assert!(
            !classify_provider_error(400, Some("subscription_sharing_unsupported_capability"))
                .retryable(),
            "发错字段重试同体没有意义"
        );
        assert_eq!(
            classify_provider_error(403, Some("chatpass_v2_invalid_authorization_context")),
            SiwcCode::ScopeNotAuthorized
        );
    }

    #[test]
    fn error_json_never_carries_token_fields() {
        let value = SiwcError::new(SiwcCode::UsageLimitExceeded, "limit reached")
            .with_request_id(Some("req_123".to_string()))
            .to_json();
        let text = value.to_string();
        for banned in ["access_token", "refresh_token", "id_token", "token\":"] {
            assert!(!text.contains(banned), "错误载荷出现 {banned}: {text}");
        }
        assert_eq!(value["code"], "subscription_sharing_usage_limit_exceeded");
        assert_eq!(value["requestId"], "req_123");
    }
}
