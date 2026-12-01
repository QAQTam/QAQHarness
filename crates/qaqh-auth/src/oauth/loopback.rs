
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mio::net::TcpListener as EventTcpListener;
use mio::event::Source;
use mio::{Events, Interest, Poll, Token};

use crate::oauth::util::constant_time_eq;

const ACCEPT_POLL: Duration = Duration::from_millis(20);
const MAX_REQUEST_BYTES: usize = 8 * 1024;
const LOOPBACK_TOKEN: Token = Token(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopbackError {

    Bind(String),

    NonBlocking(String),

    Addr(String),

    Accept(String),

    Cancelled,

    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackEvent {

    pub params: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct LoopbackOptions<'a> {

    pub callback_path: &'a str,

    pub log_target: &'a str,

    pub success_html: &'a str,
}

#[derive(Debug)]
pub struct CallbackListener {
    listener: EventTcpListener,
    poll: Poll,
    port: u16,
    redirect_uri: String,
    options: &'static LoopbackOptions<'static>,
}

impl CallbackListener {

    pub fn bind(
        preferred_port: u16,
        options: &'static LoopbackOptions<'static>,
    ) -> Result<Self, LoopbackError> {
        let listener = match TcpListener::bind(("127.0.0.1", preferred_port)) {
            Ok(listener) => listener,
            Err(first_error) if preferred_port != 0 => {
                log::info!(
                    "{} 回环端口 {preferred_port} 不可用（{first_error}），改用临时端口",
                    options.log_target
                );
                TcpListener::bind(("127.0.0.1", 0))
                    .map_err(|e| LoopbackError::Bind(e.to_string()))?
            }
            Err(e) => return Err(LoopbackError::Bind(e.to_string())),
        };
        listener
            .set_nonblocking(true)
            .map_err(|e| LoopbackError::NonBlocking(e.to_string()))?;
        let mut listener = EventTcpListener::from_std(listener);
        let poll = Poll::new().map_err(|e| LoopbackError::NonBlocking(e.to_string()))?;
        listener
            .register(poll.registry(), LOOPBACK_TOKEN, Interest::READABLE)
            .map_err(|e| LoopbackError::NonBlocking(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| LoopbackError::Addr(e.to_string()))?
            .port();
        Ok(Self {
            listener,
            poll,
            port,
            redirect_uri: format!("http://127.0.0.1:{port}{}", options.callback_path),
            options,
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn wait(
        &mut self,
        state: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<CallbackEvent, LoopbackError> {
        let deadline = Instant::now() + timeout;
        let mut events = Events::with_capacity(8);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(LoopbackError::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(LoopbackError::Timeout);
            }
            let slice = ACCEPT_POLL.min(deadline - now);
            self.poll
                .poll(&mut events, Some(slice))
                .map_err(|e| LoopbackError::Accept(e.to_string()))?;
            if events.is_empty() {
                continue;
            }
            match self.listener.accept() {
                Ok((stream, _peer)) => {
                    let stream: TcpStream = stream.into();
                    stream
                        .set_nonblocking(false)
                        .map_err(|e| LoopbackError::Accept(e.to_string()))?;
                    if let Some(event) = self.handle(stream, state) {
                        return Ok(event);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(LoopbackError::Accept(e.to_string())),
            }
        }
    }

    fn handle(&self, mut stream: TcpStream, state: &str) -> Option<CallbackEvent> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let request = read_request(&mut stream)?;

        let expected_host = format!("127.0.0.1:{}", self.port);
        if request.host.as_deref() != Some(expected_host.as_str()) {
            respond(&mut stream, 400, "无效的 Host");
            return None;
        }
        if request.method != "GET" {
            respond(&mut stream, 405, "只接受 GET");
            return None;
        }
        let Some((path, query)) = request.target.split_once('?') else {
            respond(&mut stream, 404, "未找到");
            return None;
        };
        if path != self.options.callback_path {

            respond(&mut stream, 404, "未找到");
            return None;
        }

        let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();

        let states: Vec<&str> = params
            .iter()
            .filter(|(key, _)| key == "state")
            .map(|(_, value)| value.as_str())
            .collect();
        let state_ok =
            states.len() == 1 && constant_time_eq(states[0].as_bytes(), state.as_bytes());
        if !state_ok {

            respond(
                &mut stream,
                400,
                "登录状态校验失败：请回到发起登录的那个标签页重试",
            );
            return None;
        }

        let _ = write_response(&mut stream, 200, self.options.success_html);
        Some(CallbackEvent { params })
    }
}

struct RawRequest {
    method: String,
    target: String,
    host: Option<String>,
}

fn read_request(stream: &mut TcpStream) -> Option<RawRequest> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n")
            || buffer.len() >= MAX_REQUEST_BYTES
        {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let host = lines.take_while(|line| !line.is_empty()).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("host")
            .then(|| value.trim().to_string())
    });
    Some(RawRequest {
        method,
        target,
        host,
    })
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body = format!(
        "<!doctype html><html lang=\"zh\"><meta charset=\"utf-8\"><title>QAQ-Harness</title><body style=\"font:15px system-ui;max-width:32rem;margin:15vh auto\"><p>{message}</p></body></html>"
    );
    let _ = write_response(stream, status, &body);
}

fn write_response(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status} {}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\n\
         Connection: close\r\n\r\n{body}",
        if status == 200 { "OK" } else { "Bad Request" },
        body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    static OPTIONS: LoopbackOptions<'static> = LoopbackOptions {
        callback_path: "/auth/callback",
        log_target: "[oauth-core-test]",
        success_html: "<!doctype html><title>ok</title>",
    };

    fn get(port: u16, target: &str, host: Option<&str>) -> String {
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let host_line = match host {
            Some(host) => format!("Host: {host}\r\n"),
            None => String::new(),
        };
        let request = format!("GET {target} HTTP/1.1\r\n{host_line}Connection: close\r\n\r\n");
        client.write_all(request.as_bytes()).expect("write");
        let mut text = String::new();
        let mut reader = std::io::BufReader::new(client);
        use std::io::BufRead;
        let _ = reader.read_line(&mut text);
        text
    }

    #[test]
    fn redirect_uri_is_loopback_with_fixed_path() {
        let listener = CallbackListener::bind(0, &OPTIONS).expect("bind");
        let uri = listener.redirect_uri();
        assert!(uri.starts_with("http://127.0.0.1:"), "{uri}");
        assert!(uri.ends_with("/auth/callback"), "{uri}");
        assert!(!uri.contains("localhost"), "文档禁 localhost: {uri}");
    }

    #[test]
    fn busy_preferred_port_falls_back_to_ephemeral() {
        let first = CallbackListener::bind(0, &OPTIONS).expect("first");
        let busy_port = first.port();
        let second = CallbackListener::bind(busy_port, &OPTIONS).expect("fallback");
        assert_ne!(second.port(), busy_port);
    }

    #[test]
    fn guards_never_consume_the_transaction() {
        let mut listener = CallbackListener::bind(0, &OPTIONS).expect("bind");
        let port = listener.port();
        let state = "state-abc";
        let cancel = AtomicBool::new(false);
        let worker =
            std::thread::spawn(move || listener.wait(state, Duration::from_secs(5), &cancel));

        assert!(
            get(port, &format!("/auth/callback?code=x&state={state}"), Some("evil.example"))
                .contains("400")
        );
        assert!(
            get(
                port,
                &format!("/callback?code=x&state={state}"),
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("404")
        );
        assert!(
            get(
                port,
                "/auth/callback?code=x&state=wrong",
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("400")
        );
        assert!(
            get(
                port,
                &format!("/auth/callback?state={state}&state={state}"),
                Some(&format!("127.0.0.1:{port}"))
            )
            .contains("400")
        );

        let response = get(
            port,
            &format!("/auth/callback?code=the-code&state={state}&client_id=x"),
            Some(&format!("127.0.0.1:{port}")),
        );
        assert!(response.contains("200"), "{response}");
        let event = worker.join().expect("join").expect("callback");
        assert_eq!(
            event.params,
            vec![
                ("code".to_string(), "the-code".to_string()),
                ("state".to_string(), state.to_string()),
                ("client_id".to_string(), "x".to_string()),
            ]
        );
    }

    #[test]
    fn cancellation_and_timeout_are_typed() {
        let mut listener = CallbackListener::bind(0, &OPTIONS).expect("bind");
        let cancel = AtomicBool::new(true);
        let error = listener
            .wait("s", Duration::from_secs(5), &cancel)
            .expect_err("cancelled");
        assert_eq!(error, LoopbackError::Cancelled);

        let cancel = AtomicBool::new(false);
        let error = listener
            .wait("s", Duration::from_millis(60), &cancel)
            .expect_err("timeout");
        assert_eq!(error, LoopbackError::Timeout);
    }
}

