
use std::time::Duration;

use serde_json::Value;

use crate::dsaccount::account::{AccountProfile, Bonus, Summary, parse_bonuses, project_profile};
use crate::dsaccount::auth::{AuthCancelBody, AuthExchangeBody, AuthInit, AuthInitBody, AuthSession};
use crate::dsaccount::envelope;
use crate::dsaccount::error::{DsCode, DsError, classify_http_status};
use crate::dsaccount::http::{Http, HttpResponse};
use crate::dsaccount::protocol::{self, ClientIdentity, ClientPlatform, Locale};

pub fn is_known_inference_origin(origin: &str) -> bool {
    origin.trim_end_matches('/') == protocol::INFERENCE_ORIGIN
}

#[derive(Debug, Clone)]
pub struct DsClientConfig {

    pub platform_origin: String,

    pub inference_origin: String,

    pub timeout: Duration,

    pub identity: ClientIdentity,

    pub logout_retry: LogoutRetry,
}

impl Default for DsClientConfig {
    fn default() -> Self {
        Self {
            platform_origin: protocol::PLATFORM_ORIGIN.to_string(),
            inference_origin: protocol::INFERENCE_ORIGIN.to_string(),
            timeout: Duration::from_secs(30),
            identity: ClientIdentity {
                version: env!("CARGO_PKG_VERSION").to_string(),
                locale: Locale::ZhCn,
                timezone_offset_seconds: ClientIdentity::system_timezone_offset_seconds(),
                platform: ClientPlatform::current(),
            },
            logout_retry: LogoutRetry::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogoutRetry {

    pub max_retries: u32,

    pub base_delay: Duration,
}

impl Default for LogoutRetry {
    fn default() -> Self {
        Self {
            max_retries: 5,
            base_delay: Duration::from_secs(1),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DsClient {
    pub(crate) http: Http,
    pub(crate) config: DsClientConfig,
}

impl DsClient {

    pub fn new(config: DsClientConfig) -> Self {
        let http = Http::new(config.timeout);
        Self { http, config }
    }

    pub fn config(&self) -> &DsClientConfig {
        &self.config
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.platform_origin)
    }

    pub(crate) fn inference_url(&self, path: &str) -> String {
        format!("{}{path}", self.config.inference_origin)
    }

    pub(crate) fn headers(&self, token: Option<&str>) -> Vec<(&'static str, String)> {
        let mut headers: Vec<(&'static str, String)> = self.config.identity.headers().to_vec();
        if let Some(token) = token {
            headers.push((protocol::AUTH_TOKEN_HEADER, token.to_string()));
        }
        headers
    }

    pub(crate) fn pairs<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
        headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect()
    }

    pub(crate) fn ensure_success(response: &HttpResponse) -> Result<(), DsError> {
        if response.is_success() {
            return Ok(());
        }

        if response.business_code() == Some(crate::dsaccount::error::BIZ_INVALID_AUTHORIZATION) {
            return Err(DsError::new(DsCode::Unauthorized, response.diagnostic()));
        }
        Err(DsError::new(
            classify_http_status(response.status),
            response.diagnostic(),
        ))
    }

    fn get_body(&self, path: &str, token: Option<&str>) -> Result<String, DsError> {
        let headers = self.headers(token);
        let response = self.http.get(&self.url(path), &Self::pairs(&headers))?;
        Self::ensure_success(&response)?;
        Ok(response.body)
    }

    fn post_body(&self, path: &str, token: Option<&str>, body: &Value) -> Result<String, DsError> {
        let headers = self.headers(token);
        let response = self
            .http
            .post_json(&self.url(path), &Self::pairs(&headers), body)?;
        Self::ensure_success(&response)?;
        Ok(response.body)
    }

    fn to_value(body: &impl serde::Serialize) -> Result<Value, DsError> {
        serde_json::to_value(body)
            .map_err(|error| DsError::new(DsCode::Protocol, format!("请求体序列化失败: {error}")))
    }

    pub fn auth_init(&self, body: &AuthInitBody) -> Result<AuthInit, DsError> {
        let raw = self.post_body(protocol::AUTH_INIT_PATH, None, &Self::to_value(body)?)?;
        envelope::parse(&raw)
    }

    pub fn auth_exchange(&self, body: &AuthExchangeBody) -> Result<AuthSession, DsError> {
        let raw = self.post_body(protocol::AUTH_EXCHANGE_PATH, None, &Self::to_value(body)?)?;
        envelope::parse(&raw)
    }

    pub fn auth_cancel(&self, body: &AuthCancelBody) -> Result<(), DsError> {
        let raw = self.post_body(protocol::AUTH_CANCEL_PATH, None, &Self::to_value(body)?)?;
        envelope::parse_value(&raw).map(|_| ())
    }

    pub fn current_user(&self, token: &str) -> Result<AccountProfile, DsError> {
        let raw = self.get_body(protocol::USERS_CURRENT_PATH, Some(token))?;
        project_profile(&envelope::parse_value(&raw)?)
    }

    pub fn summary(&self, token: &str) -> Result<Summary, DsError> {
        let raw = self.get_body(protocol::USER_SUMMARY_PATH, Some(token))?;
        envelope::parse(&raw)
    }

    pub fn bonuses(&self, token: &str) -> Result<Vec<Bonus>, DsError> {
        let raw = self.get_body(protocol::UNNOTIFIED_BONUSES_PATH, Some(token))?;
        parse_bonuses(&envelope::parse_value(&raw)?)
    }

    pub fn ack_bonus(&self, token: &str, order_id: &str) -> Result<(), DsError> {
        let body = serde_json::json!({ "order_id": order_id });
        let raw = self.post_body(protocol::ACK_BONUS_PATH, Some(token), &body)?;
        envelope::parse_value(&raw).map(|_| ())
    }

    pub fn logout(&self, token: &str) -> Result<(), DsError> {
        let headers = self.headers(Some(token));
        let response = self.http.post_empty(
            &self.url(protocol::USERS_LOGOUT_PATH),
            &Self::pairs(&headers),
        )?;
        Self::ensure_success(&response)?;
        if !response.body.trim().is_empty() {
            envelope::parse_value(&response.body)?;
        }
        Ok(())
    }

    pub fn models(&self, token: &str) -> Result<Value, DsError> {
        let url = format!(
            "{}/models",
            self.config.inference_origin.trim_end_matches('/')
        );
        let headers = [(protocol::AUTH_TOKEN_HEADER, token)];
        let response = self.http.get(&url, &headers)?;
        Self::ensure_success(&response)?;
        serde_json::from_str(&response.body)
            .map_err(|error| DsError::new(DsCode::Protocol, format!("模型目录形状不符: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    struct Reply {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: String,
    }

    impl Reply {
        fn json(status: u16, body: &str) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: body.to_string(),
            }
        }

        fn redirect(to: &'static str) -> Self {
            Self {
                status: 302,
                headers: vec![("Location", to)],
                body: String::new(),
            }
        }
    }

    #[derive(Debug, Clone, Default)]
    struct Recorded {
        request_line: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Recorded {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }

        fn path(&self) -> String {
            self.request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string()
        }
    }

    struct FakePlatform {
        base: String,
        recorded: Arc<Mutex<Vec<Recorded>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl FakePlatform {
        fn start(replies: Vec<Reply>) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let recorded: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&recorded);
            let handle = std::thread::spawn(move || {
                for reply in replies {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    sink.lock().expect("lock").push(read_request(&mut stream));
                    write_reply(&mut stream, &reply);
                }
            });
            Self {
                base: format!("http://127.0.0.1:{port}"),
                recorded,
                handle: Some(handle),
            }
        }

        fn config(&self) -> DsClientConfig {
            DsClientConfig {
                platform_origin: self.base.clone(),
                inference_origin: self.base.clone(),
                timeout: Duration::from_secs(5),
                identity: ClientIdentity {
                    version: "0.0.0-test".to_string(),
                    locale: Locale::ZhCn,
                    timezone_offset_seconds: 28_800,
                    platform: ClientPlatform::DesktopWin,
                },
                logout_retry: LogoutRetry::default(),
            }
        }

        fn finish(mut self) -> Vec<Recorded> {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            let mut guard = self.recorded.lock().expect("lock");
            std::mem::take(&mut *guard)
        }
    }

    fn read_request(stream: &mut TcpStream) -> Recorded {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).unwrap_or(0);
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buffer[..end]).to_string();
                if buffer.len() >= end + 4 + content_length(&head) {
                    break;
                }
            }
            if buffer.len() > 64 * 1024 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buffer).to_string();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or_default().to_string();
        let headers = lines
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        Recorded {
            request_line,
            headers,
            body: body.to_string(),
        }
    }

    fn content_length(head: &str) -> usize {
        for line in head.split("\r\n") {
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
                && let Ok(parsed) = value.trim().parse::<usize>()
            {
                return parsed;
            }
        }
        0
    }

    fn write_reply(stream: &mut TcpStream, reply: &Reply) {
        let extra: String = reply
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let text = format!(
            "HTTP/1.1 {} Done\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.status,
            reply.body.len(),
            reply.body
        );
        let _ = stream.write_all(text.as_bytes());
        let _ = stream.flush();
    }

    const TOKEN: &str = "account-token-for-tests";

    #[test]
    fn summary_call_carries_the_account_header_and_parses_the_envelope() {
        let fake = FakePlatform::start(vec![Reply::json(
            200,
            r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":{"normal_wallets":[{"currency":"CNY","balance":"0E-16","token_estimation":"0"}],"bonus_wallets":[],"total_costs":[{"currency":"CNY","amount":"12.3400000000000000"}]}}}"#,
        )]);
        let client = DsClient::new(fake.config());
        let summary = client.summary(TOKEN).expect("余额必须能读到");
        assert_eq!(summary.recharge("CNY").expect("充值").balance, "0E-16");
        assert_eq!(
            summary.total_cost("CNY").expect("累计").amount,
            "12.3400000000000000"
        );

        let requests = fake.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path(), protocol::USER_SUMMARY_PATH);
        assert_eq!(requests[0].header(protocol::AUTH_TOKEN_HEADER), Some(TOKEN));
        assert_eq!(
            requests[0].header("authorization"),
            None,
            "账号凭据不带 Bearer"
        );

        for name in [
            protocol::CLIENT_BUNDLE_ID,
            protocol::CLIENT_PLATFORM,
            protocol::CLIENT_VERSION,
            protocol::CLIENT_LOCALE,
            protocol::CLIENT_TIMEZONE_OFFSET,
        ] {
            assert!(requests[0].header(name).is_some(), "缺少 {name}");
        }
    }

    #[test]
    fn a_401_on_a_revoked_token_is_a_reauth_failure() {

        let fake = FakePlatform::start(vec![Reply::json(
            401,
            r#"{"code":40003,"msg":"Authorization Failed (invalid token)","data":null}"#,
        )]);
        let client = DsClient::new(fake.config());
        let error = client.current_user(TOKEN).expect_err("失效必须报错");
        assert_eq!(error.code(), DsCode::Unauthorized);
        assert!(error.requires_reauth());
        assert_eq!(error.message(), "Authorization Failed (invalid token)");
        let _ = fake.finish();
    }

    #[test]
    fn redirects_are_surfaced_instead_of_followed() {

        let fake = FakePlatform::start(vec![Reply::redirect("http://evil.example/steal")]);
        let client = DsClient::new(fake.config());
        let error = client.summary(TOKEN).expect_err("3xx 必须报错");
        assert_eq!(error.code(), DsCode::Protocol);
        assert!(!error.requires_reauth());
        let requests = fake.finish();
        assert_eq!(requests.len(), 1, "只应看到一个请求（没有跟随）");
    }

    #[test]
    fn auth_init_sends_the_documented_body_without_the_verifier() {
        let fake = FakePlatform::start(vec![Reply::json(
            200,
            r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":{"authorize_url":"https://platform.deepseek.com/dsh/authorize?authorize_id=abc","authorize_id":"abc","expires_in":600}}}"#,
        )]);
        let client = DsClient::new(fake.config());
        let pkce = crate::dsaccount::pkce::Pkce::new();
        let init = client
            .auth_init(&AuthInitBody::new(
                &pkce,
                51337,
                Locale::ZhCn,
                crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP,
            ))
            .expect("auth_init");
        assert_eq!(init.expires_in, 600);
        assert_eq!(init.authorize_id, "abc");

        let requests = fake.finish();
        assert_eq!(requests[0].path(), protocol::AUTH_INIT_PATH);
        let body: Value = serde_json::from_str(&requests[0].body).expect("请求体是 JSON");
        assert_eq!(body["code_challenge_method"], "S256");
        assert_eq!(
            body["redirect_uri"],
            "http://127.0.0.1:51337/oauth/callback"
        );
        assert_eq!(body["login_source"], "desktop");
        assert!(
            !requests[0].body.contains(pkce.verifier()),
            "verifier 不得出现在 auth_init"
        );
        assert_eq!(
            requests[0].header(protocol::AUTH_TOKEN_HEADER),
            None,
            "还没登录，不该带凭据"
        );
    }

    #[test]
    fn models_reads_the_inference_origin_with_the_same_credential_header() {
        let inference = FakePlatform::start(vec![Reply::json(
            200,
            r#"{"object":"list","data":[{"id":"deepseek-flash"},{"id":"deepseek-v4-pro"}]}"#,
        )]);
        let mut config = inference.config();
        config.platform_origin = "http://127.0.0.1:9".to_string();
        let client = DsClient::new(config);
        let models = client.models(TOKEN).expect("模型目录");
        let ids: Vec<&str> = models["data"]
            .as_array()
            .expect("数组")
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["deepseek-flash", "deepseek-v4-pro"]);

        let requests = inference.finish();
        assert_eq!(requests[0].path(), "/models");
        assert_eq!(requests[0].header(protocol::AUTH_TOKEN_HEADER), Some(TOKEN));
        assert_eq!(requests[0].header("authorization"), None);
    }

    #[test]
    fn logout_and_ack_tolerate_a_null_payload() {
        let fake = FakePlatform::start(vec![
            Reply::json(
                200,
                r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":null}}"#,
            ),
            Reply::json(
                200,
                r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":null}}"#,
            ),
        ]);
        let client = DsClient::new(fake.config());
        client.ack_bonus(TOKEN, "order-1").expect("确认赠额");
        client.logout(TOKEN).expect("登出");
        let requests = fake.finish();
        assert_eq!(requests[0].path(), protocol::ACK_BONUS_PATH);
        assert_eq!(requests[1].path(), protocol::USERS_LOGOUT_PATH);
        assert_eq!(
            serde_json::from_str::<Value>(&requests[0].body).expect("JSON")["order_id"],
            "order-1"
        );
    }

    #[test]
    fn only_the_measured_inference_origin_counts_as_known() {
        assert!(is_known_inference_origin("https://api.deepseek.com"));
        assert!(is_known_inference_origin("https://api.deepseek.com/"));
        assert!(!is_known_inference_origin("https://api.deepseek.com/v1"));
        assert!(
            !is_known_inference_origin("http://api.deepseek.com"),
            "scheme 也必须一致"
        );
        assert!(!is_known_inference_origin("https://evil.example"));
        assert!(!is_known_inference_origin(
            "https://api.deepseek.com.evil.example"
        ));
    }

    #[test]
    fn http_200_envelope_errors_are_not_swallowed_on_cancel_ack_or_logout() {
        let fake = FakePlatform::start(vec![
            Reply::json(
                200,
                r#"{"code":0,"msg":"","data":{"biz_code":10001,"biz_msg":"order not found"}}"#,
            ),
            Reply::json(
                200,
                r#"{"code":40003,"msg":"Authorization Failed (invalid token)","data":null}"#,
            ),
            Reply::json(
                200,
                r#"{"code":0,"msg":"","data":{"biz_code":10002,"biz_msg":"cancel failed"}}"#,
            ),
        ]);
        let client = DsClient::new(fake.config());
        let ack_err = client
            .ack_bonus(TOKEN, "order-missing")
            .expect_err("ack_bonus 200 + biz_code!=0 必须报错");
        assert_eq!(ack_err.code(), DsCode::Business(10001));

        let logout_err = client
            .logout(TOKEN)
            .expect_err("logout 200 + 40003 必须识别为 Unauthorized");
        assert_eq!(logout_err.code(), DsCode::Unauthorized);
        assert!(logout_err.requires_reauth());

        let pkce = crate::dsaccount::pkce::Pkce::new();
        let cancel_err = client
            .auth_cancel(&AuthCancelBody::new("auth-1", &pkce))
            .expect_err("auth_cancel 200 + biz_code!=0 必须报错");
        assert_eq!(cancel_err.code(), DsCode::Business(10002));
        let _ = fake.finish();
    }
}
