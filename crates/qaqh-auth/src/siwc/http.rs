
use std::time::Duration;

use crate::oauth::http::{HttpAgent, HttpFailureKind, RawResponse};
use serde_json::Value;

use crate::siwc::error::{SiwcCode, SiwcError};

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
    pub request_id: Option<String>,
}

impl HttpResponse {
    fn from_raw(raw: RawResponse) -> Self {
        Self {
            status: raw.status,
            body: raw.body,
            request_id: raw.request_id,
        }
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Result<Value, SiwcError> {
        serde_json::from_str(&self.body).map_err(|e| {
            SiwcError::new(
                SiwcCode::Transport,
                format!("响应非 JSON（HTTP {}）: {e}", self.status),
            )
            .with_request_id(self.request_id.clone())
        })
    }

    pub fn error_code(&self) -> Option<String> {
        let value: Value = serde_json::from_str(&self.body).ok()?;
        value
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .or_else(|| value.get("code").and_then(Value::as_str))
            .map(str::to_owned)
    }

    pub fn error_message(&self) -> String {
        if let Ok(value) = serde_json::from_str::<Value>(&self.body) {
            for path in [["error", "message"], ["detail", ""], ["message", ""]] {
                let target = if path[1].is_empty() {
                    value.get(path[0])
                } else {
                    value.get(path[0]).and_then(|v| v.get(path[1]))
                };
                if let Some(text) = target.and_then(Value::as_str) {
                    return text.to_owned();
                }
            }
        }
        self.body.chars().take(400).collect()
    }
}

#[derive(Debug, Clone)]
pub struct Http {
    agent: HttpAgent,
}

impl Http {
    pub fn new(timeout: Duration) -> Self {
        Self {
            agent: HttpAgent::new(
                timeout,
                concat!("qaqh-siwc/", env!("CARGO_PKG_VERSION")),
                false,
            ),
        }
    }

    pub fn get(&self, url: &str, bearer: Option<&str>) -> Result<HttpResponse, SiwcError> {
        let bearer_header = format!("Bearer {}", bearer.unwrap_or_default());
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if bearer.is_some() {
            headers.push(("authorization", bearer_header.as_str()));
        }
        self.map(self.agent.get(url, &headers))
    }

    pub fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, SiwcError> {
        self.map(self.agent.post_form(url, form))
    }

    fn map(
        &self,
        result: Result<RawResponse, crate::oauth::http::HttpFailure>,
    ) -> Result<HttpResponse, SiwcError> {
        result
            .map(HttpResponse::from_raw)
            .map_err(|failure| match failure.kind {
                HttpFailureKind::Transport | HttpFailureKind::BodyRead => {

                    SiwcError::new(SiwcCode::Transport, failure.message)
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_response_helpers_read_provider_error_shape() {
        let response = HttpResponse {
            status: 429,
            body: r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}"#
                .to_string(),
            request_id: Some("req_1".into()),
        };
        assert!(!response.is_success());
        assert_eq!(
            response.error_code().as_deref(),
            Some("subscription_sharing_usage_limit_exceeded")
        );
        assert_eq!(response.error_message(), "limit");
    }

    #[test]
    fn http_response_helpers_tolerate_non_json_bodies() {
        let response = HttpResponse {
            status: 503,
            body: "<html>gateway</html>".to_string(),
            request_id: None,
        };
        assert!(response.error_code().is_none());
        assert!(response.json().is_err());
        assert!(response.error_message().contains("gateway"));
    }

    #[test]
    fn detail_bodies_are_surfaced_as_diagnostics() {

        let response = HttpResponse {
            status: 403,
            body: r#"{"detail":"region not permitted"}"#.into(),
            request_id: None,
        };
        assert_eq!(response.error_message(), "region not permitted");
        assert!(response.error_code().is_none());
    }
}
