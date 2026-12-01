
use std::time::Duration;

use serde_json::Value;

use crate::oauth::http::{HttpAgent, HttpFailure, RawResponse};

use crate::dsaccount::error::{DsCode, DsError};

#[derive(Debug, Clone)]
pub struct HttpResponse {

    pub status: u16,

    pub body: String,
}

const DIAGNOSTIC_PATHS: [&[&str]; 4] = [
    &["data", "biz_msg"],
    &["msg"],
    &["error", "message"],
    &["message"],
];

fn dig<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cursor = value;
    for key in path {
        cursor = cursor.get(*key)?;
    }
    Some(cursor)
}

impl HttpResponse {
    fn from_raw(raw: RawResponse) -> Self {
        Self {
            status: raw.status,
            body: raw.body,
        }
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn diagnostic(&self) -> String {
        if let Ok(value) = serde_json::from_str::<Value>(&self.body) {
            for path in DIAGNOSTIC_PATHS {
                if let Some(text) = dig(&value, path)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    return text.to_string();
                }
            }
        }
        format!("HTTP {}（响应体已省略：可能含凭据回显）", self.status)
    }

    pub fn business_code(&self) -> Option<i64> {
        let value: Value = serde_json::from_str(&self.body).ok()?;
        dig(&value, &["data", "biz_code"])
            .and_then(Value::as_i64)
            .or_else(|| value.get("code").and_then(Value::as_i64))
    }
}

#[derive(Debug, Clone)]
pub struct Http {
    agent: HttpAgent,
}

fn map_failure(failure: HttpFailure) -> DsError {

    DsError::new(DsCode::Network, failure.message)
}

impl Http {

    pub fn new(timeout: Duration) -> Self {
        Self {
            agent: HttpAgent::new(
                timeout,
                concat!("qaqh-dsaccount/", env!("CARGO_PKG_VERSION")),
                true,
            ),
        }
    }

    pub fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse, DsError> {
        let raw = self.agent.get(url, headers).map_err(map_failure)?;
        Ok(HttpResponse::from_raw(raw))
    }

    pub fn post_json(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &Value,
    ) -> Result<HttpResponse, DsError> {
        let raw = self
            .agent
            .post_json(url, headers, body)
            .map_err(map_failure)?;
        Ok(HttpResponse::from_raw(raw))
    }

    pub fn post_empty(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse, DsError> {
        let raw = self.agent.post_empty(url, headers).map_err(map_failure)?;
        Ok(HttpResponse::from_raw(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnostic_prefers_the_envelope_text() {
        let response = HttpResponse {
            status: 400,
            body: r#"{"code":0,"msg":"","data":{"biz_code":10001,"biz_msg":"订单不存在"}}"#.into(),
        };
        assert_eq!(response.diagnostic(), "订单不存在");
        assert!(!response.is_success());
    }

    #[test]
    fn diagnostic_never_echoes_the_body() {

        let response = HttpResponse {
            status: 200,
            body: r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":{"id":"u1","token":"SECRET-TOKEN-VALUE"}}}"#.into(),
        };
        let text = response.diagnostic();
        assert!(
            !text.contains("SECRET-TOKEN-VALUE"),
            "诊断里出现了凭据: {text}"
        );
        assert!(text.contains("已省略"), "{text}");
    }

    #[test]
    fn diagnostic_falls_back_for_non_json_and_plain_messages() {
        let html = HttpResponse {
            status: 502,
            body: "<html>bad gateway</html>".into(),
        };
        assert!(
            !html.diagnostic().contains("bad gateway"),
            "非 JSON 正文同样不回显"
        );
        let openai = HttpResponse {
            status: 401,
            body: json!({"error": {"message": "Authentication Fails"}}).to_string(),
        };
        assert_eq!(openai.diagnostic(), "Authentication Fails");
    }

    #[test]
    fn transport_failures_are_availability_not_credential_failures() {

        let http = Http::new(Duration::from_millis(500));
        let error = http
            .get("http://127.0.0.1:9/never", &[])
            .expect_err("连不上必须报错");
        assert_eq!(error.code(), DsCode::Network);
        assert!(!error.requires_reauth());
    }
}
