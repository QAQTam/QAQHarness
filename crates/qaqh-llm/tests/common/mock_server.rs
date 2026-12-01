
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;
use tiny_http::{Header, Response, Server, StatusCode};

#[derive(Clone)]
pub enum SseChunk {
    Data(serde_json::Value),
    Raw(String),
    #[allow(dead_code)]
    Delay(Duration),
    HttpError(u16, serde_json::Value),

    HttpErrorWithHeaders(u16, serde_json::Value, ScenarioHeaders),

    JsonBody(serde_json::Value),
}

impl SseChunk {
    pub fn text(text: &str) -> Self {
        Self::delta(json!({"content": text}))
    }

    pub fn reasoning(text: &str) -> Self {
        Self::delta(json!({"reasoning_content": text}))
    }

    pub fn tool_call(index: u32, id: &str, name: &str, args: &str) -> Self {
        Self::delta(json!({
            "tool_calls": [{
                "index": index,
                "id": id,
                "type": "function",
                "function": { "name": name, "arguments": args }
            }]
        }))
    }

    pub fn delta(fields: serde_json::Value) -> Self {
        SseChunk::Data(json!({
            "choices": [{ "index": 0, "delta": fields }]
        }))
    }

    pub fn finish(reason: &str, usage: Option<serde_json::Value>) -> Self {
        let mut obj = json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }]
        });
        if let Some(u) = usage {
            obj["usage"] = u;
        }
        SseChunk::Data(obj)
    }

    pub fn done() -> Self {
        SseChunk::Raw("[DONE]".into())
    }

    pub fn delay_ms(ms: u64) -> Self {
        SseChunk::Delay(Duration::from_millis(ms))
    }

    pub fn error(status: u16, message: &str) -> Self {
        SseChunk::HttpError(status, json!({"error": {"message": message}}))
    }

    pub fn error_with_headers(status: u16, message: &str, headers: ScenarioHeaders) -> Self {
        SseChunk::HttpErrorWithHeaders(status, json!({"error": {"message": message}}), headers)
    }

    pub fn json_body(body: serde_json::Value) -> Self {
        SseChunk::JsonBody(body)
    }
}

pub fn usage(prompt: u32, completion: u32) -> serde_json::Value {
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    })
}

pub fn usage_with_cache(
    prompt: u32,
    completion: u32,
    cache_hit: u32,
    cache_miss: u32,
) -> serde_json::Value {
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
        "prompt_cache_hit_tokens": cache_hit,
        "prompt_cache_miss_tokens": cache_miss,
        "completion_tokens_details": { "reasoning_tokens": 7 },
    })
}

pub type ScenarioHeaders = Vec<(&'static str, String)>;

enum ScenarioSource {

    Fixed(Vec<SseChunk>),

    Sequential(Vec<Vec<SseChunk>>),

    FixedWithHeaders(Vec<SseChunk>, ScenarioHeaders),
}

pub struct MockServer {
    pub port: u16,
    handle: Option<thread::JoinHandle<()>>,
    stop: Arc<Mutex<bool>>,

    pub request_count: Arc<AtomicUsize>,

    pub last_request_body: Arc<Mutex<Option<String>>>,

    pub last_request_url: Arc<Mutex<Option<String>>>,
}

fn serve_scenario(req: tiny_http::Request, scenario: &[SseChunk], base_headers: &ScenarioHeaders) {
    let mut extra_headers = base_headers.clone();
    let mut sse = String::new();
    let mut error_response: Option<(u16, String)> = None;
    let mut json_response: Option<String> = None;

    for chunk in scenario {
        match chunk {
            SseChunk::Data(val) => {
                sse.push_str(&format!("data: {val}\n\n"));
            }
            SseChunk::Raw(raw) => {
                if raw == "[DONE]" {
                    sse.push_str("data: [DONE]\n\n");
                } else {
                    sse.push_str(raw);
                    sse.push('\n');
                }
            }
            SseChunk::Delay(delay) => thread::sleep(*delay),
            SseChunk::HttpError(status, body_val) => {
                error_response = Some((*status, body_val.to_string()));
                break;
            }
            SseChunk::HttpErrorWithHeaders(status, body_val, headers) => {
                error_response = Some((*status, body_val.to_string()));
                extra_headers.extend(headers.iter().cloned());
                break;
            }
            SseChunk::JsonBody(val) => {
                json_response = Some(val.to_string());
                break;
            }
        }
    }

    let headers: Vec<Header> = extra_headers
        .iter()
        .map(|(name, value)| {
            Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid extra header")
        })
        .collect();

    if let Some(body) = json_response {
        let mut resp = Response::from_string(body).with_header(
            "Content-Type: application/json"
                .parse::<Header>()
                .expect("valid header"),
        );
        for h in headers {
            resp = resp.with_header(h);
        }
        let _ = req.respond(resp);
    } else if let Some((status, body)) = error_response {
        let status_code = StatusCode(status);
        let mut resp = Response::from_string(body).with_status_code(status_code);
        for h in headers {
            resp = resp.with_header(h);
        }
        let _ = req.respond(resp);
    } else if !sse.is_empty() {
        let mut resp = Response::from_string(sse).with_header(
            "Content-Type: text/event-stream"
                .parse::<Header>()
                .expect("valid header"),
        );
        for h in headers {
            resp = resp.with_header(h);
        }
        let _ = req.respond(resp);
    }
}

fn run_server(
    server: Server,
    source: Arc<Mutex<ScenarioSource>>,
    stop: Arc<Mutex<bool>>,
    request_count: Arc<AtomicUsize>,
    last_body: Arc<Mutex<Option<String>>>,
    last_url: Arc<Mutex<Option<String>>>,
) {
    let mut seq_index: usize = 0;
    loop {
        if *stop.lock().expect("stop lock") {
            break;
        }
        let req = match server.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(e) => {
                eprintln!("[mock] recv error: {e}");
                break;
            }
        };

        let (scenario, headers) = {
            let mut src = source.lock().expect("source lock");
            match &mut *src {
                ScenarioSource::Fixed(s) => (s.clone(), ScenarioHeaders::new()),
                ScenarioSource::Sequential(list) => {
                    let idx = seq_index % list.len();
                    seq_index += 1;
                    (list[idx].clone(), ScenarioHeaders::new())
                }
                ScenarioSource::FixedWithHeaders(s, headers) => (s.clone(), headers.clone()),
            }
        };
        request_count.fetch_add(1, Ordering::SeqCst);

        let lb = last_body.clone();
        let lu = last_url.clone();
        thread::spawn(move || {
            let mut req = req;
            let url = req.url().to_string();
            let mut body = String::new();
            if req.as_reader().read_to_string(&mut body).is_ok() {

            }
            *lb.lock().expect("body lock") = Some(body);
            *lu.lock().expect("url lock") = Some(url);
            serve_scenario(req, &scenario, &headers);
        });
    }
}

impl MockServer {

    pub fn new(scenario: Vec<SseChunk>) -> Self {
        Self::spawn(ScenarioSource::Fixed(scenario))
    }

    pub fn new_sequential(scenarios: Vec<Vec<SseChunk>>) -> Self {
        Self::spawn(ScenarioSource::Sequential(scenarios))
    }

    #[allow(dead_code)]
    pub fn new_with_headers(scenario: Vec<SseChunk>, headers: ScenarioHeaders) -> Self {
        Self::spawn(ScenarioSource::FixedWithHeaders(scenario, headers))
    }

    fn spawn(source: ScenarioSource) -> Self {
        let server = Server::http("127.0.0.1:0").expect("failed to bind mock server");
        let port = server.server_addr().to_ip().expect("server addr").port();
        let stop = Arc::new(Mutex::new(false));
        let request_count = Arc::new(AtomicUsize::new(0));
        let last_body = Arc::new(Mutex::new(None));
        let last_url = Arc::new(Mutex::new(None));
        let source = Arc::new(Mutex::new(source));

        let handle = {
            let stop = stop.clone();
            let rc = request_count.clone();
            let lb = last_body.clone();
            let lu = last_url.clone();
            let src = source.clone();
            thread::spawn(|| run_server(server, src, stop, rc, lb, lu))
        };

        MockServer {
            port,
            handle: Some(handle),
            stop,
            request_count,
            last_request_body: last_body,
            last_request_url: last_url,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn last_request_json(&self) -> Option<serde_json::Value> {
        let guard = self.last_request_body.lock().expect("request body lock");
        guard.as_ref().and_then(|s| serde_json::from_str(s).ok())
    }

    pub fn last_request_url(&self) -> Option<String> {
        self.last_request_url
            .lock()
            .expect("request url lock")
            .clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        *self.stop.lock().expect("stop lock") = true;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
