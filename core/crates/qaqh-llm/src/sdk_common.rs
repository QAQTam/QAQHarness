
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{
    AuditEvent, AuditSink, CancellationToken, Error as SdkError, ErrorKind, RequestOptions,
    ResponseLimits, gateway::{ProviderConfig, StreamEvent, safe_provider_error_body},
    model::{ContentPart, Message}, retry::RetryPolicy as SdkRetryPolicy,
};
use qaqh_config_schema::provider::ProviderUsage;
use reqwest::header::{HeaderName, HeaderValue};

use super::transport::{
    RetryPolicy as GateRetryPolicy, http_error_description, sleep_with_cancel,
};

pub(crate) enum Outcome {
    Completed,

    EmptyStream,
    Fatal(anyhow::Error),
}

pub(crate) fn stale_image_boundary(messages: &[Message]) -> Option<usize> {
    let last_assistant = messages
        .iter()
        .rposition(|message| message.role.is_assistant() && message.name.is_none())?;
    messages[..last_assistant]
        .iter()
        .rposition(|message| message.role == crate::Role::User && message.name.is_none())
}

pub(crate) const STALE_IMAGE_STUB: &str = "[image removed from replay to save context — it was visible when produced; call read_image again if you need the pixels]";

#[cfg(test)]
pub(crate) mod test_support {

    pub(crate) struct DataDirGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        _dir: std::path::PathBuf,
    }

    impl DataDirGuard {
        pub(crate) fn acquire() -> Self {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock before epoch")
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("qaqh-gate-image-{}-{nanos}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp data dir");

            unsafe { std::env::set_var("QAQH_DATA_DIR", &dir) };
            Self {
                _lock: lock,
                _dir: dir,
            }
        }
    }

    impl Drop for DataDirGuard {
        fn drop(&mut self) {

            unsafe { std::env::remove_var("QAQH_DATA_DIR") };
            let _ = std::fs::remove_dir_all(&self._dir);
        }
    }
}

pub(crate) struct StreamState {
    pub text: String,
    pub reasoning: String,

    pub reasoning_kind: Option<qaqh_tool_core::model::ReasoningKind>,
    pub opaque_items: Vec<serde_json::Value>,
    pub tools: HashMap<usize, (String, String, String)>,
    pub usage: Option<ProviderUsage>,
    pub stop: Option<String>,
    pub responded: bool,
}

impl StreamState {
    pub(crate) fn new() -> Self {
        Self {
            text: String::new(),
            reasoning: String::new(),
            reasoning_kind: None,
            opaque_items: Vec::new(),
            tools: HashMap::new(),
            usage: None,
            stop: None,
            responded: false,
        }
    }

    pub(crate) fn push_reasoning(&mut self, kind: qaqh_tool_core::model::ReasoningKind, text: &str) -> bool {
        if !kind.is_displayable() {
            return false;
        }
        if self.reasoning_kind.is_none() {
            self.reasoning_kind = Some(kind);
        }
        self.reasoning.push_str(text);
        true
    }

    pub(crate) fn had_output(&self) -> bool {
        !self.text.is_empty() || !self.reasoning.is_empty() || !self.tools.is_empty()
    }

    pub(crate) fn finalize(
        self,
        synth_missing_tool_ids: bool,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) {
        let mut blocks: Vec<ContentPart> = Vec::new();
        for item in self.opaque_items {
            blocks.push(ContentPart::ServerItem(crate::ServerItem::responses(item)));
        }
        if !self.reasoning.is_empty() {
            blocks.push(ContentPart::reasoning_with_kind(
                self.reasoning,
                self.reasoning_kind,
            ));
        }
        if !self.text.is_empty() {
            blocks.push(ContentPart::text(&self.text));
        }
        let mut sorted: Vec<(usize, String, String, String)> = self
            .tools
            .into_iter()
            .map(|(idx, (id, name, buffer))| (idx, id, name, buffer))
            .collect();
        sorted.sort_by_key(|(idx, _, _, _)| *idx);
        for (_idx, id, name, args_json) in sorted {

            let input: serde_json::Value = if args_json.trim().is_empty() {
                serde_json::json!({})
            } else {
                match serde_json::from_str::<serde_json::Value>(&args_json) {
                    Ok(value) => value,

                    Err(error) => match salvage_first_json_object(&args_json) {
                        Some(value) => {
                            log::warn!(
                                "[gate] tool args salvaged from corrupt buffer \
                                 (name={name:?}, id={id:?}, len={}, head={:?})",
                                args_json.len(),
                                args_json.chars().take(240).collect::<String>(),
                            );
                            value
                        }
                        None => {
                            log::warn!(
                                "[gate] tool args unparseable and unsalvageable \
                                 (name={name:?}, id={id:?}, len={}, head={:?}, error={error})",
                                args_json.len(),
                                args_json.chars().take(240).collect::<String>(),
                            );
                            serde_json::Value::Null
                        }
                    },
                }
            };

            if name.is_empty() || (id.is_empty() && !synth_missing_tool_ids) {
                log::warn!(
                    "[gate] tool call missing identity at finalize \
                     (name={:?}, id={:?}, args_len={}, synth_ids={synth_missing_tool_ids})",
                    name,
                    id,
                    args_json.len(),
                );
            }
            let id = if id.is_empty() && synth_missing_tool_ids {
                format!("toolu_{}", uuid_simple())
            } else {
                id
            };
            blocks.push(ContentPart::ToolCall(crate::ToolCall {
                id: (!id.is_empty()).then_some(id),
                name,
                arguments: input,
                provider_state: None,
            }));
        }
        on_event(StreamEvent::Done {
            raw_message: Message::new(crate::Role::Assistant, blocks),
            usage: self.usage,
            stop_reason: self.stop,
        });
    }
}

pub(crate) fn wire_tool_input(input: &serde_json::Value) -> serde_json::Value {
    if input.is_null() {
        serde_json::json!({})
    } else {
        input.clone()
    }
}

pub(crate) fn salvage_first_json_object(buffer: &str) -> Option<serde_json::Value> {
    let bytes = buffer.as_bytes();
    let mut start = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                if depth == 0 {
                    continue;
                }
                depth -= 1;
                if depth == 0 {
                    let end = i + 1;
                    if let Some(s) = start {

                        if let Ok(value) =
                            serde_json::from_str::<serde_json::Value>(&buffer[s..end])
                            && value.is_object()
                        {
                            return Some(value);
                        }
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn adopt_identity(slot: &mut String, value: Option<&str>) {
    if slot.is_empty() {
        *slot = value.unwrap_or_default().trim().to_string();
    }
}

#[derive(Default)]
pub(crate) struct ToolCallAnnouncer {
    announced: HashSet<usize>,
    watermark: HashMap<usize, usize>,
}

impl ToolCallAnnouncer {

    pub(crate) fn announce(
        &mut self,
        tools: &HashMap<usize, (String, String, String)>,
        index: usize,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) {
        let Some((id, name, args)) = tools.get(&index) else {
            return;
        };
        let starting = !self.announced.contains(&index);
        if starting && (id.is_empty() || name.is_empty()) {
            return;
        }
        let sent = self.watermark.get(&index).copied().unwrap_or(0);

        let sent = sent.min(args.len());
        if !starting && args.len() == sent {
            return;
        }
        let chunk = args[sent..].to_string();
        let (id, name) = (id.clone(), name.clone());
        if starting {
            self.announced.insert(index);
        }
        self.watermark.insert(index, args.len());
        on_event(StreamEvent::ToolCallProgress {
            index,
            id,
            name,
            args_chunk: chunk,
        });
    }
}

pub(crate) fn uuid_simple() -> String {
    use std::hash::{Hash, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .hash(&mut h);
    format!("{:016x}", h.finish())
}

pub(crate) fn tool_names_by_id(messages: &[Message]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for msg in messages {
        if !msg.role.is_assistant() {
            continue;
        }
        for block in &msg.parts {
            if let ContentPart::ToolCall(call) = block
                && let Some(id) = call.id.as_ref().filter(|id| !id.is_empty())
            {
                names.insert(id.clone(), call.name.clone());
            }
        }
    }
    names
}

pub(crate) fn tool_result_name(
    names: &HashMap<String, String>,
    msg_name: Option<&str>,
    tool_use_id: &str,
) -> String {
    msg_name
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| names.get(tool_use_id).cloned())
        .unwrap_or_else(|| tool_use_id.to_string())
}

pub(crate) fn roomy_response_limits() -> ResponseLimits {

    let mut limits = ResponseLimits::default();
    limits.max_body_bytes = 64 * 1024 * 1024;
    limits.max_stream_events = 131_072;
    limits.max_sse_line_bytes = 16 * 1024 * 1024;
    limits.max_sse_event_bytes = 32 * 1024 * 1024;
    limits.max_tool_argument_bytes = 4 * 1024 * 1024;

    limits.retain_raw = true;
    limits
}

pub(crate) const REQUEST_TOTAL_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) fn split_url(full_url: &str) -> (String, String) {
    if let Some(after) = full_url.find("://") {
        let authority_start = after + 3;
        let rest = &full_url[authority_start..];
        match rest.find('/') {
            Some(path_start) if path_start > 0 => (
                full_url[..authority_start + path_start].to_string(),
                rest[path_start..].to_string(),
            ),
            _ => (full_url.to_string(), "/".to_string()),
        }
    } else {
        (full_url.to_string(), "/".to_string())
    }
}

pub(crate) fn sdk_error_detail(label: &str, e: &SdkError, api_key: &str) -> (String, String) {
    match e.status() {
        Some(status) => {
            let msg = format!(
                "{label} API HTTP {status} ({})",
                http_error_description(status)
            );
            let detail = if status == 401 {
                "authentication failed".to_string()
            } else if status == 429
                && let Some(human) = humanize_usage_limit(e.raw_body())
            {
                human
            } else {
                let fallback = e.to_string();
                let body = e.raw_body().unwrap_or(fallback.as_str());
                safe_provider_error_body(body, api_key)
            };
            (msg.clone(), format!("{msg}: {detail}"))
        }
        None => {

            let msg = format!("{label} API error: {e}");
            let detail = match e.raw_body() {
                Some(body) => safe_provider_error_body(body, api_key),
                None => return (msg.clone(), msg),
            };
            (msg.clone(), format!("{msg}: {detail}"))
        }
    }
}

pub(crate) fn log_and_emit_sdk_error(
    label: &str,
    e: &SdkError,
    api_key: &str,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> String {
    let kind = e.kind();
    let (msg, full) = sdk_error_detail(label, e, api_key);
    log::error!("[gate] {label} request failed ({kind:?}): {full}");
    on_event(StreamEvent::Error {
        kind,
        message: full,
    });
    msg
}

fn humanize_usage_limit(body: Option<&str>) -> Option<String> {
    let body = body?;
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = value.get("error").unwrap_or(&value);
    let is_usage_limit = ["usage_limit_reached", "rate_limit_exceeded"]
        .iter()
        .any(|code| {
            error.get("type").and_then(|v| v.as_str()) == Some(*code)
                || error.get("code").and_then(|v| v.as_str()) == Some(*code)
        });
    if !is_usage_limit {
        return None;
    }
    let in_secs = match error.get("resets_in_seconds").and_then(|v| v.as_i64()) {
        Some(secs) => Some(secs),
        None => error
            .get("resets_at")
            .and_then(|v| v.as_i64())
            .map(|at| at - now_unix_secs()),
    }?;
    if in_secs <= 0 {
        return Some("套餐额度已用尽：用量窗口即将重置，请稍后重试".to_string());
    }
    let minutes = (in_secs + 59) / 60;
    if minutes >= 60 {
        Some(format!(
            "套餐额度已用尽：用量窗口约 {} 小时后重置",
            (minutes + 59) / 60
        ))
    } else {
        Some(format!("套餐额度已用尽：用量窗口约 {minutes} 分钟后重置"))
    }
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) struct CancelWatch {
    token: CancellationToken,
    done: Arc<AtomicBool>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl CancelWatch {
    pub(crate) fn start(cancel: Option<&Arc<AtomicBool>>) -> Self {
        let token = CancellationToken::new();
        let done = Arc::new(AtomicBool::new(false));
        let handle = cancel.cloned().map(|flag| {
            let token = token.clone();
            let done = done.clone();
            tokio::spawn(async move {
                loop {
                    if done.load(Ordering::Relaxed) {
                        break;
                    }
                    if flag.load(Ordering::Relaxed) {
                        token.cancel();
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
        });
        Self {
            token,
            done,
            handle,
        }
    }

    pub(crate) fn token(&self) -> &CancellationToken {
        &self.token
    }
}

impl Drop for CancelWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

pub(crate) struct RetryHub {
    max_retries: u32,
    pending: Mutex<VecDeque<StreamEvent>>,
}

impl RetryHub {
    pub(crate) fn new(max_retries: u32) -> Self {
        Self {
            max_retries,
            pending: Mutex::new(VecDeque::new()),
        }
    }

    pub(crate) fn drain(&self, on_event: &mut (dyn FnMut(StreamEvent) + Send)) {

        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(|p| p.into_inner()));
        for ev in pending {
            on_event(ev);
        }
    }
}

impl AuditSink for RetryHub {
    fn record(&self, event: AuditEvent) {
        if let AuditEvent::RetryScheduled {
            attempt,
            delay,
            error_kind,
            ..
        } = event
        {
            let error = match error_kind {
                Some(kind) => format!("{kind:?}"),
                None => "transient error".to_string(),
            };
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_back(StreamEvent::Retrying {
                    attempt,
                    max_retries: self.max_retries,
                    delay_secs: delay.as_secs(),
                    error,
                });
        }
    }
}

pub(crate) fn sdk_retry_policy(gate: &GateRetryPolicy) -> SdkRetryPolicy {
    SdkRetryPolicy {
        max_attempts: gate.max_retries,
        base_delay: gate.base_delay,
        max_delay: gate.max_delay,
        jitter_ratio: 0.1,

        max_retry_after: gate.max_delay.saturating_mul(5),
        require_idempotency_key: false,
    }
}

pub(crate) fn insert_header(options: &mut RequestOptions, name: &str, value: &str) {
    let (Some(name), Ok(value)) = (
        HeaderName::from_bytes(name.as_bytes()).ok(),
        HeaderValue::from_str(value),
    ) else {
        log::warn!("gate sdk: header {name} rejected (non-ASCII value or invalid name)");
        return;
    };
    options.headers.insert(name, value);
}

fn insert_header_if_absent(options: &mut RequestOptions, name: &str, value: &str) {
    let Some(header_name) = HeaderName::from_bytes(name.as_bytes()).ok() else {
        return;
    };
    if options.headers.contains_key(&header_name) {
        return;
    }
    insert_header(options, name, value);
}

pub(crate) fn valid_openrouter_session_id(user_id: Option<&str>) -> Option<&str> {
    let sid = user_id.map(str::trim).filter(|s| !s.is_empty())?;
    (sid.len() <= 256
        && sid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some(sid)
}

pub(crate) fn apply_management_headers(
    provider: &ProviderConfig,
    user_id: Option<&str>,
    options: &mut RequestOptions,
    session_headers: bool,
) {
    for (name, value) in &provider.custom_headers {
        let name = name.trim();
        if !name.is_empty() {
            insert_header(options, name, value);
        }
    }
    if let Some(sid) = valid_openrouter_session_id(user_id) {
        insert_header_if_absent(options, "X-Session-Id", sid);
    }
    if session_headers && let Some(sid) = user_id.filter(|s| !s.is_empty()) {
        insert_header_if_absent(options, "X-Session-Id", sid);
        insert_header_if_absent(options, "X-Task-Id", sid);
    }
    if crate::gateway::is_openrouter_endpoint(&provider.base_url) {
        insert_header_if_absent(
            options,
            "HTTP-Referer",
            crate::gateway::OPENROUTER_HTTP_REFERER,
        );
        insert_header_if_absent(
            options,
            "X-OpenRouter-Title",
            crate::gateway::OPENROUTER_TITLE,
        );
        insert_header_if_absent(
            options,
            "X-OpenRouter-Categories",
            crate::gateway::OPENROUTER_CATEGORIES,
        );
    }
    if let Some(h) = &provider.opencode_headers {
        insert_header(options, "x-opencode-session", &h.session_id);
        insert_header(options, "x-opencode-request", &h.request_id);
        insert_header(
            options,
            "x-opencode-client",
            crate::gateway::OPENCODE_CLIENT_ID,
        );
        options.user_agent = HeaderValue::from_str(&format!(
            "opencode/{}",
            crate::gateway::OPENCODE_CLIENT_VERSION
        ))
        .ok();
    }
}

pub(crate) fn apply_openrouter_provider_body(
    extra_body: &mut serde_json::Map<String, serde_json::Value>,
    provider: &ProviderConfig,
    user_id: Option<&str>,
    has_tools: bool,
) {
    let mut obj = serde_json::Map::new();
    if let Some(routing) = provider.openrouter_routing.as_ref() {
        if !routing.only.is_empty() {
            obj.insert("only".into(), serde_json::json!(routing.only));
        }
        if let Some(allow_fallbacks) = routing.allow_fallbacks {
            obj.insert("allow_fallbacks".into(), serde_json::json!(allow_fallbacks));
        }
        if !routing.order.is_empty() {
            obj.insert("order".into(), serde_json::json!(routing.order));
        }
        if !routing.ignore.is_empty() {
            obj.insert("ignore".into(), serde_json::json!(routing.ignore));
        }
        if let Some(require_parameters) = routing.require_parameters {
            obj.insert(
                "require_parameters".into(),
                serde_json::json!(require_parameters),
            );
        }
    }
    if !obj.contains_key("require_parameters")
        && provider.require_provider_parameters
        && has_tools
    {
        obj.insert("require_parameters".into(), serde_json::json!(true));
    }
    if !obj.is_empty() {
        extra_body.insert("provider".into(), serde_json::Value::Object(obj));
    }
    if crate::gateway::is_openrouter_endpoint(&provider.base_url)
        && let Some(sid) = valid_openrouter_session_id(user_id)
    {
        extra_body.insert("session_id".into(), serde_json::json!(sid));
    }
}

pub(crate) async fn empty_stream_backoff(
    attempt: u32,
    policy: &GateRetryPolicy,
    final_error: &str,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {
    if attempt >= policy.max_retries {
        log::error!(
            "[gate] stream closed early after {} attempts: {}",
            policy.max_retries,
            final_error
        );
        on_event(StreamEvent::Error {

            kind: ErrorKind::StreamProtocol,
            message: final_error.to_string(),
        });
        return Err(anyhow::anyhow!("{final_error}"));
    }
    let delay = policy.delay_for(attempt);
    on_event(StreamEvent::Retrying {
        attempt,
        max_retries: policy.max_retries,
        delay_secs: delay.as_secs(),
        error: "stream closed early (no content)".into(),
    });
    if sleep_with_cancel(delay, cancel).await {
        return Err(anyhow::anyhow!("cancelled by user"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_hub_drain_permits_reentrant_record() {
        use std::sync::Arc;
        use std::time::Duration;

        let hub = Arc::new(RetryHub::new(3));
        let schedule = |attempt: u32| {
            AuditEvent::RetryScheduled {
                attempt,
                next_attempt: attempt + 1,
                delay: Duration::from_millis(50),
                error_kind: None,
            }
        };
        hub.record(schedule(1));

        let (tx, rx) = std::sync::mpsc::channel();
        let bg = Arc::clone(&hub);
        std::thread::spawn(move || {
            let mut first = 0u32;
            bg.drain(&mut |_ev| {

                bg.record(schedule(2));
                first += 1;
            });
            let _ = tx.send(first);
        });
        let first = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("drain 回调重入 record 不得死锁（旧实现持锁跨整个循环体）");
        assert_eq!(first, 1, "首轮 drain 恰好回调锁外预备的那一条");

        let mut got = 0;
        hub.drain(&mut |_| got += 1);
        assert_eq!(got, 1, "重入投递的事件不得被首轮 drain 吞没");
    }

    #[test]
    fn split_url_keeps_gateway_path_prefixes() {
        assert_eq!(
            split_url("https://api.deepseek.com/v1/chat/completions"),
            (
                "https://api.deepseek.com".to_string(),
                "/v1/chat/completions".to_string()
            )
        );
        assert_eq!(
            split_url("http://localhost:8317/anthropic/v1/messages"),
            (
                "http://localhost:8317".to_string(),
                "/anthropic/v1/messages".to_string()
            )
        );
        assert_eq!(
            split_url("https://host.com"),
            ("https://host.com".to_string(), "/".to_string())
        );
    }

    #[test]
    fn finalize_keeps_null_truth_for_unrecoverable_args_and_sorts_by_index() {
        let mut state = StreamState::new();
        state.text = "hi".into();
        state
            .tools
            .insert(1, ("b".into(), "exec".into(), "{\"p\":1".into()));
        state
            .tools
            .insert(0, ("a".into(), "read".into(), "{\"p\":1}".into()));
        let mut events = Vec::new();
        state.finalize(false, &mut |e| events.push(e));
        let StreamEvent::Done { raw_message, .. } = &events[0] else {
            panic!("expected Done");
        };

        match &raw_message.parts[1] {
            ContentPart::ToolCall(crate::ToolCall { id, arguments: input, .. }) => {
                assert_eq!(id.as_deref(), Some("a"));
                assert_eq!(
                    *input,
                    serde_json::json!({"p": 1}));
            }
            other => panic!("unexpected {other:?}"),
        }
        match &raw_message.parts[2] {
            ContentPart::ToolCall(crate::ToolCall { id, arguments: input, .. }) => {
                assert_eq!(id.as_deref(), Some("b"));
                assert!(input.is_null(), "损坏参数必须保持 Null 真值: {input:?}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn zero_argument_calls_finalize_as_empty_object() {

        let mut state = StreamState::new();
        state
            .tools
            .insert(0, ("t1".into(), "list_all".into(), String::new()));
        let mut events = Vec::new();
        state.finalize(false, &mut |e| events.push(e));
        let StreamEvent::Done { raw_message, .. } = &events[0] else {
            panic!("expected Done");
        };
        match &raw_message.parts[0] {
            ContentPart::ToolCall(crate::ToolCall { id, name, arguments: input, .. }) => {
                assert_eq!(id.as_deref(), Some("t1"));
                assert_eq!(name, "list_all");
                assert_eq!(
                    *input,
                    serde_json::json!({}));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn salvage_extracts_first_balanced_object_from_doubled_args() {

        let args = r#"{"max_results":30,"pattern":"a{2}b"}"#;
        let doubled = format!("{args}{args}");
        let salvaged = salvage_first_json_object(&doubled).expect("首份 object 可抢救");
        assert_eq!(
            salvaged,
            serde_json::json!({"max_results":30,"pattern":"a{2}b"})
        );
    }

    #[test]
    fn salvage_skips_unparseable_leading_object_and_keeps_scanning() {

        let buffer = r#"{"p": not-json}{"q":1}"#;
        assert_eq!(
            salvage_first_json_object(buffer),
            Some(serde_json::json!({"q": 1}))
        );
    }

    #[test]
    fn salvage_leaves_genuinely_truncated_args_unrescued() {

        assert_eq!(salvage_first_json_object(r#"{"p":1"#), None);
        assert_eq!(salvage_first_json_object("plain text"), None);
        assert_eq!(salvage_first_json_object(""), None);
    }

    #[test]
    fn finalize_salvages_doubled_argument_buffer() {

        let args = r#"{"max_results":30,"pattern":"truncated or invalid tool call arguments"}"#;
        let mut state = StreamState::new();
        state
            .tools
            .insert(0, ("call_1".into(), "grep".into(), format!("{args}{args}")));
        let mut events = Vec::new();
        state.finalize(false, &mut |e| events.push(e));
        let StreamEvent::Done { raw_message, .. } = &events[0] else {
            panic!("expected Done");
        };
        match &raw_message.parts[0] {
            ContentPart::ToolCall(crate::ToolCall { arguments: input, .. }) => {
                assert_eq!(
                    *input,
                    serde_json::json!({
                        "max_results": 30,
                        "pattern": "truncated or invalid tool call arguments"
                    })
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn wire_tool_input_folds_null_for_replay_only() {

        assert_eq!(
            super::wire_tool_input(&serde_json::Value::Null),
            serde_json::json!({})
        );
        assert_eq!(
            super::wire_tool_input(&serde_json::json!({"p": 1})),
            serde_json::json!({"p": 1})
        );
    }

    #[test]
    fn announcer_holds_the_start_frame_until_identity_is_known() {

        let mut tools = HashMap::new();
        tools.insert(
            1usize,
            (String::new(), String::new(), "{\"a\":1}".to_string()),
        );
        let mut announcer = ToolCallAnnouncer::default();
        let mut frames = Vec::new();
        announcer.announce(&tools, 1, &mut |ev| frames.push(ev));
        assert!(frames.is_empty(), "身份未齐不得开块: {frames:?}");

        let entry = tools.get_mut(&1).expect("entry");
        adopt_identity(&mut entry.0, Some("call_9"));
        adopt_identity(&mut entry.1, Some("exec"));
        announcer.announce(&tools, 1, &mut |ev| frames.push(ev));
        let StreamEvent::ToolCallProgress {
            id,
            name,
            args_chunk,
            ..
        } = &frames[0]
        else {
            panic!("expected progress frame, got {frames:?}");
        };
        assert_eq!(
            (id.as_str(), name.as_str(), args_chunk.as_str()),
            ("call_9", "exec", "{\"a\":1}")
        );

        let entry = tools.get_mut(&1).expect("entry");
        entry.2.push_str(",\"b\":2}");
        announcer.announce(&tools, 1, &mut |ev| frames.push(ev));
        assert_eq!(frames.len(), 2);
        let StreamEvent::ToolCallProgress { args_chunk, .. } = &frames[1] else {
            panic!();
        };
        assert_eq!(args_chunk, ",\"b\":2}", "第二帧只带增量");
    }

    #[test]
    fn adopt_identity_never_clobbers_a_known_field() {
        let mut id = "call_1".to_string();
        adopt_identity(&mut id, Some("fc_item_2"));
        assert_eq!(
            id, "call_1",
            "first-writer-wins：item id 不得覆盖已知的 call id"
        );
        let mut blank = String::new();
        adopt_identity(&mut blank, Some("  "));
        assert_eq!(blank, "", "空白身份等同缺席");
    }

    #[test]
    fn finalize_synthesizes_ids_only_when_asked() {
        let mut state = StreamState::new();
        state
            .tools
            .insert(0, (String::new(), "exec".into(), "{}".into()));
        let mut events = Vec::new();
        state.finalize(true, &mut |e| events.push(e));
        let StreamEvent::Done { raw_message, .. } = &events[0] else {
            panic!("expected Done");
        };
        let ContentPart::ToolCall(crate::ToolCall { id, .. }) = &raw_message.parts[0] else {
            panic!();
        };
        assert!(
            id.as_deref().unwrap_or("").starts_with("toolu_"),
            "anthropic parity: {id:?}"
        );

        let mut state = StreamState::new();
        state
            .tools
            .insert(0, (String::new(), "exec".into(), "{}".into()));
        let mut events = Vec::new();
        state.finalize(false, &mut |e| events.push(e));
        let StreamEvent::Done { raw_message, .. } = &events[0] else {
            panic!("expected Done");
        };
        let ContentPart::ToolCall(crate::ToolCall { id, .. }) = &raw_message.parts[0] else {
            panic!();
        };
        assert_eq!(id, &None, "chat parity: id stays as streamed");
    }

    #[test]
    fn error_detail_redacts_key_and_caps_body() {
        let long_body = format!("boom {}", "x".repeat(400));
        let e = SdkError::Api {
            provider: "openai",
            status: 503,
            body: format!("{} sk-secret-leak", long_body),
            retry_after: None,
            retry_source: None,
            request_id: None,
        };
        let (msg, full) = sdk_error_detail("OpenAI", &e, "sk-secret-leak");
        assert!(msg.contains("HTTP 503"), "{msg}");
        assert!(!full.contains("sk-secret-leak"), "api key must be redacted");
        assert!(
            full.chars().count() < 300,
            "detail must stay bounded: {}",
            full.chars().count()
        );
    }

    #[test]
    fn usage_limit_429_is_humanized() {
        let e = SdkError::Api {
            provider: "openai",
            status: 429,
            body: r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":7250}}"#.into(),
            retry_after: None,
            retry_source: None,
            request_id: None,
        };
        let (_, full) = sdk_error_detail("OpenAI", &e, "sk-x");
        assert!(full.contains("套餐额度已用尽"), "{full}");
        assert!(full.contains("小时后重置"), "{full}");

        let e = SdkError::Api {
            provider: "openai",
            status: 429,
            body: r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#.into(),
            retry_after: None,
            retry_source: None,
            request_id: None,
        };
        let (_, full) = sdk_error_detail("OpenAI", &e, "sk-x");
        assert!(!full.contains("套餐额度已用尽"), "{full}");
    }

    #[test]
    fn usage_limit_resets_at_in_the_past_reads_as_imminent() {
        let e = SdkError::Api {
            provider: "openai",
            status: 429,
            body: r#"{"error":{"type":"usage_limit_reached","resets_at":1}}"#.into(),
            retry_after: None,
            retry_source: None,
            request_id: None,
        };
        let (_, full) = sdk_error_detail("OpenAI", &e, "sk-x");
        assert!(full.contains("即将重置"), "{full}");
    }
}
