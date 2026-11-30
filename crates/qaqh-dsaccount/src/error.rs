
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DsCode {

    Protocol,

    Network,

    Expired,

    Cancelled,

    Callback,

    Unauthorized,

    NotSignedIn,

    Business(i64),

    Storage,
}

pub const BIZ_INVALID_AUTHORIZATION: i64 = 40003;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DsError {
    code: DsCode,
    message: String,
}

impl DsError {

    pub fn new(code: DsCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> DsCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn requires_reauth(&self) -> bool {
        matches!(self.code, DsCode::Unauthorized)
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self.code, DsCode::Network)
    }
}

impl fmt::Display for DsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            DsCode::Business(code) => write!(f, "平台业务失败 {code}: {}", self.message),
            other => write!(f, "{other:?}: {}", self.message),
        }
    }
}

impl std::error::Error for DsError {}

pub fn classify_http_status(status: u16) -> DsCode {
    match status {
        401 => DsCode::Unauthorized,
        500..=599 => DsCode::Network,
        400..=499 => DsCode::Protocol,
        _ => DsCode::Protocol,
    }
}

pub fn classify_biz_code(code: i64) -> DsCode {
    if code == BIZ_INVALID_AUTHORIZATION {
        DsCode::Unauthorized
    } else {
        DsCode::Business(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unauthorized_requires_clearing_the_credential() {
        for code in [
            DsCode::Protocol,
            DsCode::Network,
            DsCode::Expired,
            DsCode::Cancelled,
            DsCode::Callback,
            DsCode::NotSignedIn,
            DsCode::Business(10001),
            DsCode::Storage,
        ] {
            let error = DsError::new(code, "x");
            assert!(!error.requires_reauth(), "{code:?} 不该清凭据");
        }
        assert!(DsError::new(DsCode::Unauthorized, "x").requires_reauth());
    }

    #[test]
    fn http_status_splits_request_shape_from_availability() {
        assert_eq!(classify_http_status(401), DsCode::Unauthorized);
        assert_eq!(classify_http_status(403), DsCode::Protocol);
        assert_eq!(classify_http_status(429), DsCode::Protocol);
        assert_eq!(classify_http_status(500), DsCode::Network);
        assert_eq!(classify_http_status(503), DsCode::Network);

        assert_eq!(classify_http_status(302), DsCode::Protocol);
    }

    #[test]
    fn the_invalid_authorization_business_code_is_the_only_reauth_business_code() {
        assert_eq!(classify_biz_code(40003), DsCode::Unauthorized);
        assert!(DsError::new(classify_biz_code(40003), "invalid authorization").requires_reauth());
        assert_eq!(classify_biz_code(0), DsCode::Business(0));
        assert_eq!(classify_biz_code(10001), DsCode::Business(10001));
        assert!(!DsError::new(classify_biz_code(10001), "x").requires_reauth());
    }

    #[test]
    fn retryable_is_only_the_availability_class() {
        assert!(DsError::new(DsCode::Network, "timeout").is_retryable());
        assert!(!DsError::new(DsCode::Unauthorized, "401").is_retryable());
        assert!(!DsError::new(DsCode::Business(1), "biz").is_retryable());
    }
}
