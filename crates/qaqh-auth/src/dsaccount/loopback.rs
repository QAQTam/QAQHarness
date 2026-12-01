
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::oauth::loopback::{
    CallbackEvent, CallbackListener as CoreListener, LoopbackError, LoopbackOptions,
};

use crate::dsaccount::error::{DsCode, DsError};
use crate::dsaccount::protocol::CALLBACK_PATH;

static OPTIONS: LoopbackOptions<'static> = LoopbackOptions {
    callback_path: CALLBACK_PATH,
    log_target: "[dsaccount]",
    success_html: "<!doctype html><html lang=\"zh\"><meta charset=\"utf-8\"><title>返回应用</title><body style=\"font:15px system-ui;max-width:32rem;margin:15vh auto\"><h1 style=\"font-size:20px\">可以返回应用了</h1><p>应用正在核对你的 DeepSeek 账号，这个标签页可以关闭。</p></body></html>",
};

#[derive(Debug)]
pub struct CallbackListener {
    inner: CoreListener,
}

impl CallbackListener {

    pub fn bind(preferred_port: u16) -> Result<Self, DsError> {
        let inner = CoreListener::bind(preferred_port, &OPTIONS).map_err(map_error)?;
        Ok(Self { inner })
    }

    pub fn redirect_uri(&self) -> &str {
        self.inner.redirect_uri()
    }

    pub fn port(&self) -> u16 {
        self.inner.port()
    }

    pub fn wait(
        &mut self,
        state: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<String, DsError> {
        let event = self.inner.wait(state, timeout, cancel).map_err(map_error)?;
        code_from(&event)
    }
}

fn map_error(error: LoopbackError) -> DsError {
    match error {
        LoopbackError::Bind(reason) => callback_failure(&reason),
        LoopbackError::NonBlocking(reason) => {
            DsError::new(DsCode::Callback, format!("设置非阻塞失败: {reason}"))
        }
        LoopbackError::Addr(reason) => {
            DsError::new(DsCode::Callback, format!("读取本地端口失败: {reason}"))
        }
        LoopbackError::Accept(reason) => {
            DsError::new(DsCode::Callback, format!("回环监听中断: {reason}"))
        }
        LoopbackError::Cancelled => DsError::new(DsCode::Cancelled, "登录已取消"),
        LoopbackError::Timeout => DsError::new(
            DsCode::Expired,
            "登录超时（未在期限内完成浏览器授权）",
        ),
    }
}

fn callback_failure(reason: &str) -> DsError {
    DsError::new(DsCode::Callback, format!("回环监听失败: {reason}"))
}

fn code_from(event: &CallbackEvent) -> Result<String, DsError> {
    if let Some(error) = event
        .params
        .iter()
        .find(|(key, _)| key == "error")
        .map(|(_, value)| value.as_str())
    {
        return Err(callback_error(error));
    }
    let codes: Vec<&str> = event
        .params
        .iter()
        .filter(|(key, _)| key == "code")
        .map(|(_, value)| value.as_str())
        .collect();
    if codes.len() != 1 || codes[0].is_empty() {
        return Err(DsError::new(DsCode::Callback, "回调缺少唯一的授权码"));
    }
    Ok(codes[0].to_string())
}

fn callback_error(error: &str) -> DsError {

    if error == "access_denied" {
        return DsError::new(DsCode::Cancelled, "用户在浏览器中拒绝了授权");
    }
    DsError::new(DsCode::Callback, format!("授权回调返回错误: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsaccount::protocol::callback_uri;
    use std::io::{BufRead, Write};
    use std::net::TcpStream;

    fn get(port: u16, target: &str, host: Option<&str>) -> String {
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let host_line = match host {
            Some(host) => format!("Host: {host}\r\n"),
            None => String::new(),
        };
        let request = format!("GET {target} HTTP/1.1\r\n{host_line}Connection: close\r\n\r\n");
        client.write_all(request.as_bytes()).expect("write");
        let mut reader = std::io::BufReader::new(client);
        let mut text = String::new();
        let _ = reader.read_line(&mut text);
        text
    }

    #[test]
    fn redirect_uri_is_loopback_with_the_fixed_path() {
        let listener = CallbackListener::bind(0).expect("bind");
        let uri = listener.redirect_uri();
        assert!(uri.starts_with("http://127.0.0.1:"), "{uri}");
        assert!(uri.ends_with("/oauth/callback"), "{uri}");
        assert!(!uri.contains("localhost"), "回调必须与换码逐字一致: {uri}");
        assert_eq!(uri, &callback_uri(listener.port()));
    }

    #[test]
    fn busy_preferred_port_falls_back_to_an_ephemeral_one() {
        let first = CallbackListener::bind(0).expect("first");
        let busy = first.port();
        let second = CallbackListener::bind(busy).expect("fallback");
        assert_ne!(second.port(), busy);
    }

    #[test]
    fn foreign_host_wrong_path_and_wrong_state_do_not_consume_the_transaction() {
        let mut listener = CallbackListener::bind(0).expect("bind");
        let port = listener.port();
        let cancel = AtomicBool::new(false);
        let worker =
            std::thread::spawn(move || listener.wait("s1", Duration::from_secs(5), &cancel));

        assert!(
            get(
                port,
                "/oauth/callback?code=x&state=s1",
                Some("evil.example")
            )
            .contains("400")
        );

        assert!(
            get(
                port,
                "/callback?code=x&state=s1",
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("404")
        );

        assert!(
            get(
                port,
                "/oauth/callback?code=x&state=wrong",
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("400")
        );

        assert!(
            get(
                port,
                "/oauth/callback?code=x&state=s1&state=s1",
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("400")
        );

        let response = get(
            port,
            "/oauth/callback?code=the-code&state=s1",
            Some(&format!("127.0.0.1:{port}")),
        );
        assert!(response.contains("200"), "{response}");

        assert_eq!(worker.join().expect("join").expect("code"), "the-code");
    }

    #[test]
    fn a_denied_authorization_is_a_cancellation_not_a_failure() {
        let mut listener = CallbackListener::bind(0).expect("bind");
        let port = listener.port();
        let cancel = AtomicBool::new(false);
        let worker =
            std::thread::spawn(move || listener.wait("s1", Duration::from_secs(5), &cancel));
        let _ = get(
            port,
            "/oauth/callback?error=access_denied&state=s1",
            Some(&format!("127.0.0.1:{port}")),
        );
        let error = worker.join().expect("join").expect_err("拒绝授权");
        assert_eq!(error.code(), DsCode::Cancelled);
        assert!(!error.requires_reauth());
    }

    #[test]
    fn a_timeout_is_expired_and_a_cancel_flag_wins_immediately() {
        let mut listener = CallbackListener::bind(0).expect("bind");
        let cancel = AtomicBool::new(false);
        let error = listener
            .wait("s1", Duration::from_millis(60), &cancel)
            .expect_err("超时");
        assert_eq!(error.code(), DsCode::Expired);

        let cancel = AtomicBool::new(true);
        let error = listener
            .wait("s1", Duration::from_secs(5), &cancel)
            .expect_err("取消");
        assert_eq!(error.code(), DsCode::Cancelled);
    }

    #[test]
    fn a_callback_without_a_code_is_rejected_after_the_page_is_served() {
        let mut listener = CallbackListener::bind(0).expect("bind");
        let port = listener.port();
        let cancel = AtomicBool::new(false);
        let worker =
            std::thread::spawn(move || listener.wait("s1", Duration::from_secs(5), &cancel));
        let response = get(
            port,
            "/oauth/callback?state=s1",
            Some(&format!("127.0.0.1:{port}")),
        );
        assert!(response.contains("200"), "先给浏览器落点: {response}");
        let error = worker.join().expect("join").expect_err("缺 code");
        assert_eq!(error.code(), DsCode::Callback);
    }
}
