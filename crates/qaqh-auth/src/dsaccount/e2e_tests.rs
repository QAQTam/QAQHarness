
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::dsaccount::client::DsClientConfig;
use crate::dsaccount::error::DsCode;
use crate::dsaccount::manager::DsAccountManager;
use crate::dsaccount::protocol::{self, Locale};
use crate::dsaccount::store::{AccountStore, StoredAccount};

const FAKE_TOKEN: &str = "e2e-account-token-value";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExchangeMode {

    Ok,

    Rejected,

    Stall,
}

#[derive(Debug, Clone)]
struct Recorded {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    fn path(&self) -> String {
        self.request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

struct FakePlatform {
    base: String,
    log: Arc<Mutex<Vec<Recorded>>>,
}

impl FakePlatform {
    fn start(mode: ExchangeMode) -> Self {
        Self::start_with_logout_failures(mode, 0)
    }

    fn start_with_logout_failures(mode: ExchangeMode, logout_failures: u32) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let log: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        let remaining = Arc::new(std::sync::atomic::AtomicU32::new(logout_failures));
        let counter = Arc::clone(&remaining);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let request = read_request(&mut stream);
                let reply = route(&request, mode, &counter);
                if let Some(reply) = reply {
                    sink.lock().expect("lock").push(request);
                    write_reply(&mut stream, &reply);
                }
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            log,
        }
    }

    fn config(&self) -> DsClientConfig {
        DsClientConfig {
            platform_origin: self.base.clone(),
            inference_origin: self.base.clone(),
            timeout: Duration::from_secs(5),

            logout_retry: crate::dsaccount::client::LogoutRetry {
                max_retries: 5,
                base_delay: Duration::from_millis(1),
            },
            ..DsClientConfig::default()
        }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.log.lock().expect("lock").clone()
    }

    fn wait_for(&self, count: usize) -> Vec<Recorded> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let seen = self.requests();
            if seen.len() >= count {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.requests()
    }

    fn first_request(&self, path: &str) -> Option<Recorded> {
        self.requests()
            .into_iter()
            .find(|entry| entry.path() == path)
    }
}

fn route(
    request: &Recorded,
    mode: ExchangeMode,
    remaining_logout_failures: &std::sync::atomic::AtomicU32,
) -> Option<Reply> {
    match request.path().as_str() {
        protocol::AUTH_INIT_PATH => {
            let state = request.json()["state"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let authorize_url = format!(
                "{}/dsh/authorize?authorize_id=e2e-authorize-id&state={state}",
                protocol::PLATFORM_ORIGIN
            );
            Some(Reply::json(
                200,
                &format!(
                    r#"{{"code":0,"msg":"","data":{{"biz_code":0,"biz_msg":"","biz_data":{{"authorize_url":"{authorize_url}","authorize_id":"e2e-authorize-id","expires_in":600}}}}}}"#
                ),
            ))
        }
        protocol::AUTH_EXCHANGE_PATH => match mode {
            ExchangeMode::Ok => Some(Reply::json(
                200,
                &format!(
                    r#"{{"code":0,"msg":"","data":{{"biz_code":0,"biz_msg":"","biz_data":{{"token":"{FAKE_TOKEN}","authorized_url":"{}/dsh/authorized","user":{{"id":"user-1","email":"","mobile_number":"138******00","currency":"CNY","id_profile":{{"name":"测试用户","provider":"WECHAT","picture":"https://static.deepseek.com/user-avatar/example","locale":"zh_CN"}}}}}}}}}}"#,
                    protocol::PLATFORM_ORIGIN
                ),
            )),
            ExchangeMode::Rejected => Some(Reply::json(
                401,
                r#"{"code":40003,"msg":"Authorization Failed (invalid token)","data":null}"#,
            )),
            ExchangeMode::Stall => None,
        },
        protocol::AUTH_CANCEL_PATH => Some(Reply::json(
            200,
            r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":null}}"#,
        )),

        "/models" => {
            if matches!(mode, ExchangeMode::Rejected) {
                return Some(Reply::json(
                    401,
                    r#"{"error":{"message":"Authentication Fails (invalid dsh token)"}}"#,
                ));
            }
            Some(Reply::json(
                200,
                r#"{"object":"list","data":[{"id":"deepseek-flash"},{"id":"deepseek-v4-pro"}]}"#,
            ))
        }
        protocol::USERS_LOGOUT_PATH => {

            let failing = remaining_logout_failures
                .try_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |left| left.checked_sub(1),
                )
                .is_ok();
            if failing {
                return Some(Reply::json(
                    500,
                    r#"{"code":50000,"msg":"平台开小差","data":null}"#,
                ));
            }
            Some(Reply::json(
                200,
                r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":null}}"#,
            ))
        }
        protocol::USER_SUMMARY_PATH => Some(Reply::json(
            200,
            r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":{"normal_wallets":[{"currency":"CNY","balance":"0E-16","token_estimation":"0"}],"bonus_wallets":[{"currency":"CNY","balance":"10.00"}],"total_costs":[{"currency":"CNY","amount":"12.3400000000000000"}]}}}"#,
        )),
        protocol::UNNOTIFIED_BONUSES_PATH => Some(Reply::json(
            200,
            r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":[]}}"#,
        )),

        protocol::USERS_CURRENT_PATH => Some(Reply::json(
            200,
            &format!(
                r#"{{"code":0,"msg":"","data":{{"biz_code":0,"biz_msg":"","biz_data":{{"id":"user-1","token":"{FAKE_TOKEN}","currency":"CNY","id_profile":{{"name":"测试用户","provider":"WECHAT"}}}}}}}}"#
            ),
        )),

        protocol::WEB_SEARCH_PATH => Some(Reply::json(
            200,
            r#"{"results":[{"rerank_score":2.4,"title":"DeepSeek V4 模型发布","url":"https://example.com/deepseek-v4","snippet":"短摘要","summary":"长摘要","content":"网页正文","site_name":"Example News","site_icon":null,"date":"2026-06-01T00:00:00+00:00","authority":3}]}"#,
        )),
        protocol::WEB_FETCH_PATH => Some(Reply::json(
            200,
            r##"{"title":"Example article","content":"# Example article\n\nArticle content."}"##,
        )),
        _ => Some(Reply::json(404, r#"{"code":40400,"msg":"no such route"}"#)),
    }
}

struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
        }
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
        if buffer.len() > 256 * 1024 {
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
    let text = format!(
        "HTTP/1.1 {} Done\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        reply.body.len(),
        reply.body
    );
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

fn browser_callback(redirect_uri: &str, query: &str) -> String {
    let rest = redirect_uri.strip_prefix("http://").expect("loopback uri");
    let (host, path) = rest.split_once('/').expect("path");
    let (host, port) = host.split_once(':').expect("port");
    let mut client = TcpStream::connect((host, port.parse::<u16>().expect("port")))
        .expect("connect callback listener");
    let request =
        format!("GET /{path}?{query} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    client.write_all(request.as_bytes()).expect("write");
    let mut reader = std::io::BufReader::new(client);
    let mut text = String::new();
    let _ = reader.read_to_string(&mut text);
    text
}

fn wait_until(mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn manager_for(temp: &tempfile::TempDir, platform: &FakePlatform) -> DsAccountManager {
    DsAccountManager::new(
        AccountStore::new(temp.path().join("deepseek-account.json")),
        platform.config(),
    )
}

fn drive_sign_in(
    manager: &DsAccountManager,
    platform: &FakePlatform,
    callback_query: impl FnOnce(&str) -> String,
) -> Value {
    let start = manager
        .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
        .expect("sign_in_start");
    let seen = platform.wait_for(1);
    let init = seen.first().expect("auth_init 请求");

    let state = init.json()["state"].as_str().expect("state").to_string();
    assert!(
        start.authorize_url.contains(&state),
        "假平台应当回显 state: {}",
        start.authorize_url
    );
    let page = browser_callback(&start.redirect_uri, &callback_query(&state));
    assert!(page.contains("200"), "回调页必须落地: {page}");
    assert!(
        wait_until(|| !manager.sign_in_status()["state"]
            .as_str()
            .unwrap_or("")
            .ends_with("ing")),
        "流程必须收敛（当前 {:?}）",
        manager.sign_in_status()
    );
    manager.sign_in_status()
}

#[test]
fn full_sign_in_persists_the_credential_and_keeps_the_uri_verbatim_everywhere() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);

    let status = drive_sign_in(&manager, &platform, |state| {
        format!("code=e2e-code&state={state}")
    });
    assert_eq!(status["state"], "signed-in", "{status}");
    assert!(status["error"].is_null());

    assert_eq!(manager.token().expect("token"), FAKE_TOKEN);
    #[cfg(windows)]
    {
        let raw = std::fs::read_to_string(manager.store().path()).expect("读凭据文件");
        assert!(!raw.contains(FAKE_TOKEN), "凭据文件里出现了明文 token");
    }

    let projection = manager.status().to_string();
    assert!(!projection.contains(FAKE_TOKEN), "{projection}");
    assert_eq!(manager.status()["account"]["label"], "测试用户");

    let requests = platform.requests();
    let init = requests
        .iter()
        .find(|entry| entry.path() == protocol::AUTH_INIT_PATH)
        .expect("auth_init");
    let exchange = platform
        .first_request(protocol::AUTH_EXCHANGE_PATH)
        .expect("auth_exchange");
    let init_uri = init.json()["redirect_uri"]
        .as_str()
        .expect("uri")
        .to_string();
    assert_eq!(
        exchange.json()["redirect_uri"].as_str().expect("uri"),
        init_uri,
        "换码必须与 auth_init 用同一个 redirect_uri"
    );
    assert_eq!(exchange.json()["code"], "e2e-code");
    assert!(
        exchange.json()["code_verifier"]
            .as_str()
            .is_some_and(|verifier| verifier.len() == 43),
        "换码必须带 verifier"
    );

    assert_eq!(exchange.header(protocol::AUTH_TOKEN_HEADER), None);

    let summary = manager.balance().expect("余额");
    assert_eq!(summary.recharge("CNY").expect("充值").balance, "0E-16");
    assert_eq!(summary.bonus("CNY").expect("赠金").balance, "10.00");
    assert_eq!(
        summary.total_cost("CNY").expect("累计").amount,
        "12.3400000000000000"
    );
    assert!(manager.bonuses().expect("赠额").is_empty());

    let profile = manager.profile().expect("资料");
    assert_eq!(profile.name.as_deref(), Some("测试用户"));
    assert!(!format!("{profile:?}").contains(FAKE_TOKEN));
    let current = platform
        .first_request(protocol::USERS_CURRENT_PATH)
        .expect("资料请求");
    assert_eq!(
        current.header(protocol::AUTH_TOKEN_HEADER),
        Some(FAKE_TOKEN)
    );
}

#[test]
fn a_rejected_exchange_leaves_no_credential_behind() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Rejected);
    let manager = manager_for(&temp, &platform);

    let status = drive_sign_in(&manager, &platform, |state| {
        format!("code=e2e-code&state={state}")
    });
    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["error"], "Authorization Failed (invalid token)");

    assert!(manager.store().load().expect("读").is_none());
    let error = manager.token().expect_err("仍然未登录");
    assert_eq!(error.code(), DsCode::NotSignedIn);
}

#[test]
fn a_wrong_state_never_reaches_the_exchange() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);

    let start = manager
        .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
        .expect("sign_in_start");
    platform.wait_for(1);

    let page = browser_callback(&start.redirect_uri, "code=stolen&state=forged");
    assert!(page.contains("400"), "{page}");
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(manager.sign_in_status()["state"], "authorizing");
    assert!(
        platform
            .first_request(protocol::AUTH_EXCHANGE_PATH)
            .is_none()
    );

    manager.sign_in_cancel(&start.attempt_id).expect("取消");
    assert!(
        wait_until(|| manager.sign_in_status()["state"] == "cancelled"),
        "取消必须收敛: {:?}",
        manager.sign_in_status()
    );
    assert!(manager.store().load().expect("读").is_none());
}

#[test]
fn a_denied_authorization_cancels_without_touching_an_existing_login() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);

    let existing = StoredAccount::new(
        "user-0",
        "既有账号",
        None,
        Some("CNY".to_string()),
        &platform.base,
        "existing-token",
    )
    .expect("构造");
    manager.store().save(&existing).expect("落盘");

    let status = drive_sign_in(&manager, &platform, |state| {
        format!("error=access_denied&state={state}")
    });
    assert_eq!(status["state"], "cancelled", "{status}");
    assert!(!status["error"].is_null());

    assert_eq!(manager.token().expect("旧凭据仍在"), "existing-token");
    assert_eq!(manager.status()["account"]["label"], "既有账号");
}

#[test]
fn sign_out_clears_locally_and_revokes_remotely_in_the_background() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);
    let record = StoredAccount::new("user-1", "测试用户", None, None, &platform.base, FAKE_TOKEN)
        .expect("构造");
    manager.store().save(&record).expect("落盘");

    manager.sign_out().expect("登出");

    assert!(manager.store().load().expect("读").is_none());
    assert_eq!(manager.status()["signed_in"], false);

    let logged = platform.wait_for(1);
    let logout = logged
        .iter()
        .find(|entry| entry.path() == protocol::USERS_LOGOUT_PATH)
        .expect("远端撤销请求");
    assert_eq!(logout.header(protocol::AUTH_TOKEN_HEADER), Some(FAKE_TOKEN));

    assert_eq!(
        logout.header("content-type"),
        None,
        "登出不能带 content-type / 正文"
    );

    assert_eq!(wait_for_revoke(&manager, "done")["attempts"], 1);
}

#[test]
fn a_failed_revoke_is_retried_until_it_succeeds() {
    let temp = tempfile::TempDir::new().expect("tempdir");

    let platform = FakePlatform::start_with_logout_failures(ExchangeMode::Ok, 2);
    let manager = manager_for(&temp, &platform);
    let record = StoredAccount::new("user-1", "测试用户", None, None, &platform.base, FAKE_TOKEN)
        .expect("构造");
    manager.store().save(&record).expect("落盘");

    manager.sign_out().expect("登出");
    assert!(
        manager.store().load().expect("读").is_none(),
        "本地立刻断开"
    );

    let settled = wait_for_revoke(&manager, "done");
    assert_eq!(settled["attempts"], 3, "两次失败后第三次成功");
    assert!(
        manager.store().load().expect("读").is_none(),
        "远端重试期间绝不恢复本地登录态"
    );
}

#[test]
fn verify_keeps_a_live_credential_and_clears_a_rejected_one() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);
    let record = StoredAccount::new("user-1", "测试用户", None, None, &platform.base, FAKE_TOKEN)
        .expect("构造");
    manager.store().save(&record).expect("落盘");

    let ok = manager.verify();
    assert_eq!(ok["valid"], true, "{ok}");
    assert!(
        manager.store().load().expect("读").is_some(),
        "有效就不该碰凭据"
    );

    let dead_platform = FakePlatform::start(ExchangeMode::Rejected);
    let dead_manager = manager_for(&temp, &dead_platform);
    let dead_record = StoredAccount::new(
        "user-1",
        "测试用户",
        None,
        None,
        &dead_platform.base,
        FAKE_TOKEN,
    )
    .expect("构造");
    dead_manager.store().save(&dead_record).expect("落盘");

    let dead = dead_manager.verify();
    assert_eq!(dead["valid"], false, "{dead}");
    assert_eq!(dead["cleared"], true, "失效必须清掉本地凭据: {dead}");
    assert!(
        dead["reason"]
            .as_str()
            .is_some_and(|text| text.contains("Authentication")),
        "原因要原样带回来: {dead}"
    );
    assert!(dead_manager.store().load().expect("读").is_none());
}

#[test]
fn verify_does_not_clear_when_the_endpoint_is_unreachable() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let origin = "http://127.0.0.1:9".to_string();
    let manager = crate::dsaccount::manager::DsAccountManager::new(
        crate::dsaccount::store::AccountStore::new(temp.path().join("deepseek-account.json")),
        crate::dsaccount::client::DsClientConfig {
            platform_origin: origin.clone(),
            inference_origin: origin.clone(),
            ..crate::dsaccount::client::DsClientConfig::default()
        },
    );
    let record =
        StoredAccount::new("user-1", "测试用户", None, None, &origin, FAKE_TOKEN).expect("构造");
    manager.store().save(&record).expect("落盘");

    let result = manager.verify();
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["cleared"], false, "端点不可用不该清凭据: {result}");
    assert!(
        manager.store().load().expect("读").is_some(),
        "凭据必须留在原地"
    );
}

#[test]
fn an_exhausted_revoke_budget_is_reported_as_failed() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start_with_logout_failures(ExchangeMode::Ok, u32::MAX);
    let manager = manager_for(&temp, &platform);
    let record = StoredAccount::new("user-1", "测试用户", None, None, &platform.base, FAKE_TOKEN)
        .expect("构造");
    manager.store().save(&record).expect("落盘");

    manager.sign_out().expect("登出");
    let settled = wait_for_revoke(&manager, "failed");
    assert_eq!(
        settled["attempts"], 6,
        "1 次首发 + 5 次重试（与参照实现的预算同量级）"
    );
    assert!(
        settled["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "失败要留下可展示的原因: {settled}"
    );
    assert!(
        manager.store().load().expect("读").is_none(),
        "本地保持断开"
    );
}

fn wait_for_revoke(manager: &DsAccountManager, state: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let revoke = manager.status()["revoke"].clone();
        if revoke["state"] == state {
            return revoke;
        }
        assert!(
            Instant::now() < deadline,
            "撤销没有收敛到 {state}（当前 {revoke}）"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_second_attempt_supersedes_the_first_and_stale_cancels_are_refused() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let manager = manager_for(&temp, &platform);

    let first = manager
        .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
        .expect("第一次");
    platform.wait_for(1);
    let second = manager
        .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
        .expect("第二次");
    assert_ne!(first.attempt_id, second.attempt_id);

    let error = manager
        .sign_in_cancel(&first.attempt_id)
        .expect_err("陈旧取消");
    assert_eq!(error.code(), DsCode::Protocol);
    assert_eq!(
        manager.sign_in_status()["attempt_id"],
        second.attempt_id.as_str()
    );

    manager
        .sign_in_cancel(&second.attempt_id)
        .expect("取消当前");
    assert!(wait_until(
        || manager.sign_in_status()["state"] == "cancelled"
    ));
}

#[test]
fn an_expired_attempt_reports_expired_not_signed_in() {

    let temp = tempfile::TempDir::new().expect("tempdir");
    let platform = FakePlatform::start(ExchangeMode::Stall);
    let manager = manager_for(&temp, &platform);
    let start = manager
        .sign_in_start(Locale::ZhCn, crate::dsaccount::auth::LOGIN_SOURCE_DESKTOP, 0)
        .expect("sign_in_start");
    platform.wait_for(1);

    manager.sign_in_cancel(&start.attempt_id).expect("取消");
    assert!(wait_until(
        || manager.sign_in_status()["state"] == "cancelled"
    ));
    assert!(manager.store().load().expect("读").is_none());
}

#[test]
fn web_tools_use_the_official_paths_and_the_account_header() {
    let platform = FakePlatform::start(ExchangeMode::Ok);
    let client = crate::dsaccount::client::DsClient::new(platform.config());

    let hits = client
        .search_web(
            FAKE_TOKEN,
            &crate::dsaccount::web_tools::WebSearchRequest::new("DeepSeek V4 模型 发布")
                .with_count(5)
                .with_content(true),
        )
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "DeepSeek V4 模型发布");
    assert_eq!(hits[0].authority, 3);
    assert_eq!(hits[0].content, "网页正文");

    let page = client
        .fetch_web(FAKE_TOKEN, "https://example.com/article")
        .expect("fetch");
    assert_eq!(page.title, "Example article");
    assert!(page.content.starts_with("# Example article"));

    let requests = platform.requests();
    let search = requests
        .iter()
        .find(|request| request.path() == protocol::WEB_SEARCH_PATH)
        .expect("官方 Search 路径");
    assert_eq!(search.request_line.split_whitespace().next(), Some("POST"));
    assert_eq!(search.header(protocol::AUTH_TOKEN_HEADER), Some(FAKE_TOKEN));
    assert!(
        search.header("authorization").is_none(),
        "账号凭据不得走 Bearer"
    );
    assert_eq!(search.json()["query"], "DeepSeek V4 模型 发布");
    assert_eq!(search.json()["count"], 5);
    assert_eq!(search.json()["need_content"], true);
    assert!(
        search.json().get("ori_question").is_none(),
        "未设置的可选项不得下发"
    );

    let fetch = requests
        .iter()
        .find(|request| request.path() == protocol::WEB_FETCH_PATH)
        .expect("官方 Fetch 路径");
    assert_eq!(fetch.header(protocol::AUTH_TOKEN_HEADER), Some(FAKE_TOKEN));
    assert_eq!(fetch.json()["url"], "https://example.com/article");

    let error = client
        .search_web(FAKE_TOKEN, &crate::dsaccount::web_tools::WebSearchRequest::new("   "))
        .expect_err("空白 query");
    assert_eq!(error.code(), DsCode::Protocol);
    assert_eq!(
        platform.requests().len(),
        requests.len(),
        "校验失败不得发请求"
    );
}
