#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_llm::model::Message;
use qaqh_config_schema::provider::ProviderUsage;
use qaqh_tool_core::ToolDef;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::progress::ProgressStream;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFinish {

    Stop,

    ToolUse,

    Length,

    Incomplete,

    Unknown,
}

impl ProviderFinish {

    pub fn is_complete(self) -> bool {
        matches!(self, Self::Stop | Self::ToolUse)
    }
}

pub(crate) const MAX_PARTIAL_TEXT_BYTES: usize = 64 * 1024;

pub(crate) const PROGRESS_INTERVAL: Duration = Duration::from_millis(40);

#[derive(Clone, Debug)]
pub struct ProviderRequestSpec {
    pub provider: qaqh_llm::ProviderConfig,

    pub credential: qaqh_config_schema::provider::CredentialSource,
    pub tools: Option<Vec<ToolDef>>,
    pub max_tokens: u32,
    pub effort: Option<String>,

    pub context_window: u32,

    pub auto_compact_threshold: f64,
    pub soft_handoff_tokens: u32,
    pub ptc_instructions: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {

    NotStarted,

    StartedUnknown,

    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailureKind {
    Request,
}

#[derive(Clone)]
pub struct PartialToolCall {
    pub call_id: String,
    pub name: String,
    pub args_text: String,
    pub complete: bool,
}

pub struct ProviderOutcome {

    pub evidence: Evidence,
    pub message: Option<Message>,
    pub opaque_items: Vec<serde_json::Value>,
    pub usage: Option<ProviderUsage>,

    pub generated_ms: Option<u64>,
    pub stop_reason: Option<String>,

    pub finish: Option<ProviderFinish>,
    pub incomplete_reason: Option<String>,
    pub partial_text: Option<String>,
    pub partial_reasoning: Option<String>,

    pub partial_tools: Vec<PartialToolCall>,
    pub error: Option<String>,

    pub cancelled: bool,
    pub failure_kind: Option<ProviderFailureKind>,

    pub error_kind: Option<qaqh_llm::ErrorKind>,
}

impl ProviderRequestSpec {
    pub fn new(provider: qaqh_llm::ProviderConfig, max_tokens: u32) -> Self {
        Self {
            provider,
            credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
            tools: None,
            max_tokens,
            effort: None,
            context_window: 0,
            auto_compact_threshold: 0.0,
            soft_handoff_tokens: 0,
            ptc_instructions: None,
        }
    }

    pub fn with_ptc_instructions(mut self, instructions: Option<String>) -> Self {
        self.ptc_instructions = instructions;
        self
    }

    pub fn with_context(mut self, context_window: u32, auto_compact_threshold: f64) -> Self {
        self.context_window = context_window;
        self.auto_compact_threshold = auto_compact_threshold;
        self
    }

    pub fn with_soft_handoff_tokens(mut self, soft_handoff_tokens: u32) -> Self {
        self.soft_handoff_tokens = soft_handoff_tokens;
        self
    }

    pub fn with_credential(mut self, credential: qaqh_config_schema::provider::CredentialSource) -> Self {
        self.credential = credential;
        self
    }

    pub fn with_tools(mut self, tools: Vec<ToolDef>) -> Self {
        self.tools = Some(tools);
        self
    }

    pub fn with_effort(mut self, effort: impl Into<String>) -> Self {
        self.effort = Some(effort.into());
        self
    }
}

pub async fn run_round(
    spec: ProviderRequestSpec,
    messages: Vec<Message>,
    user_id: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    progress: Option<ProgressStream>,

    text_seed: Option<String>,
) -> ProviderOutcome {
    if *cancel.borrow() {
        let mut outcome = not_started("cancelled before provider request started");
        outcome.cancelled = true;
        return outcome;
    }
    let mut spec = match resolve_provider_credential(spec) {
        Ok(spec) => spec,
        Err(error) => {
            log::error!("[provider] credential resolution failed: {error}");
            return not_started(&error);
        }
    };

    if spec.provider.kind == qaqh_llm::ProviderKind::Responses
        && spec.provider.prompt_cache_key.is_none()
        && !user_id.is_empty()
    {
        spec.provider.prompt_cache_key = Some(user_id.clone());
    }
    let cancel_flag = Arc::new(AtomicBool::new(*cancel.borrow()));
    let flag = cancel_flag.clone();
    let display = progress.clone();

    let mut job = Box::pin(crate::provider_stream::stream_once(
        spec,
        messages,
        user_id,
        &flag,
        display,
        text_seed,
    ));
    let mut finished: Option<ProviderOutcome> = None;
    let mut cancelled_by_turn = false;
    loop {
        tokio::select! {
            biased;
            result = &mut job => {
                finished = Some(result);
                break;
            }
            changed = cancel.changed() => {
                if changed.is_err() {
                    break;
                }
                if *cancel.borrow() {
                    cancel_flag.store(true, Ordering::Release);
                    cancelled_by_turn = true;
                    break;
                }
            }
        }
    }
    let mut outcome = match finished {
        Some(value) => value,

        None => job.await,
    };
    outcome.cancelled = cancelled_by_turn;

    outcome
}

fn resolve_provider_credential(
    mut spec: ProviderRequestSpec,
) -> Result<ProviderRequestSpec, String> {
    if spec.credential != qaqh_config_schema::provider::CredentialSource::DeepseekAccount {
        return Ok(spec);
    }
    if spec.provider.kind != qaqh_llm::ProviderKind::Responses {
        return Err("DeepSeek account credential requires the Responses wire".into());
    }
    if spec.provider.base_url.trim_end_matches('/') != qaqh_auth::dsaccount::protocol::INFERENCE_ORIGIN {
        return Err("DeepSeek account credential requires the official inference endpoint".into());
    }

    if qaqh_auth::dsaccount::manager().is_none() {
        qaqh_auth::dsaccount::install_default();
    }
    let manager = qaqh_auth::dsaccount::manager()
        .ok_or_else(|| "DeepSeek account manager is unavailable".to_string())?;
    let token = manager.token().map_err(|error| error.to_string())?;
    let identity_headers = manager
        .config()
        .identity
        .headers()
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();

    spec.provider = spec
        .provider
        .with_auth_header(qaqh_auth::dsaccount::protocol::AUTH_TOKEN_HEADER, None)?;
    spec.provider.api_key = token;
    spec.provider.deepseek_account_headers = identity_headers;
    Ok(spec)
}

pub(crate) fn not_started(message: &str) -> ProviderOutcome {
    ProviderOutcome {
        evidence: Evidence::NotStarted,
        message: None,
        opaque_items: Vec::new(),
        usage: None,
        generated_ms: None,
        stop_reason: None,
        finish: None,
        incomplete_reason: None,
        partial_text: None,
        partial_reasoning: None,
        partial_tools: Vec::new(),
        error: Some(message.chars().take(512).collect()),
        cancelled: false,
        failure_kind: Some(ProviderFailureKind::Request),
        error_kind: None,
    }
}

pub(crate) fn failed_after_start(message: &str, kind: Option<qaqh_llm::ErrorKind>) -> ProviderOutcome {
    ProviderOutcome {
        evidence: Evidence::StartedUnknown,
        message: None,
        opaque_items: Vec::new(),
        usage: None,
        generated_ms: None,
        stop_reason: None,
        finish: None,
        incomplete_reason: None,
        partial_text: None,
        partial_reasoning: None,
        partial_tools: Vec::new(),
        error: Some(message.chars().take(512).collect()),
        cancelled: false,
        failure_kind: Some(ProviderFailureKind::Request),
        error_kind: kind,
    }
}

pub fn retryable_failure(outcome: &ProviderOutcome) -> bool {
    outcome.evidence == Evidence::StartedUnknown
        && outcome.failure_kind == Some(ProviderFailureKind::Request)
        && !outcome.cancelled
        && outcome
            .error_kind
            .is_some_and(qaqh_llm::ErrorKind::is_retryable)
        && !outcome
            .error
            .as_deref()
            .is_some_and(crate::handoff::is_context_overflow)
}

#[cfg(test)]
mod tests {
    use qaqh_llm::Role;
    use qaqh_llm::model::ContentPart;
    use super::{Message, ProviderFinish};
    use crate::provider_display::ToolInputStream;
    use crate::provider_stream::classify;

    #[test]
    fn length_cut_with_partial_arguments_names_the_real_cause() {
        let message = Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![ContentPart::tool_use("call_1", "apply_patch", serde_json::Value::Null)],
};
        let (finish, reason) = classify(Some("max_tokens"), &message);
        assert_eq!(finish, ProviderFinish::Incomplete);
        assert_eq!(
            reason.as_deref(),
            Some("tool arguments truncated at the provider output token limit")
        );
    }

    #[test]
    fn corrupt_arguments_without_length_stop_stay_generic() {
        let message = Message {
    msg_id: None,
    role: Role::Assistant,
    name: None,
    parts: vec![ContentPart::tool_use("call_1", "apply_patch", serde_json::Value::Null)],
};
        let (_finish, reason) = classify(Some("tool_use"), &message);
        assert_eq!(
            reason.as_deref(),
            Some("truncated or invalid tool call arguments")
        );
    }

    #[test]
    fn both_argument_shapes_settle_on_one_estimate() {
        let mut json = ToolInputStream::new("call_1".to_string(), false);
        json.rebind("edit".to_string());
        for fragment in [r#"{"old_string":"a\nb","new_string":"A"#, r#"\nB\nC"}"#] {
            json.push_fragment(fragment);
        }
        let edit = json.estimate_lines().expect("edit 值得估算");
        assert_eq!((edit.lines_added, edit.lines_removed), (3, 2));

        let mut native = ToolInputStream::new("call_2".to_string(), true);
        native.rebind("apply_patch".to_string());
        native.absorb_snapshot("*** Begin Patch\n*** Add File: a.txt\n+one");
        native.absorb_snapshot("*** Begin Patch\n*** Add File: a.txt\n+one\n+two\n");
        let added = native.estimate_lines().expect("apply_patch 值得估算");
        assert_eq!((added.lines_added, added.lines_removed), (2, 0));

        native.absorb_snapshot(
            "*** Begin Patch\n*** Update File: b.txt\n@@\n-x\n+Y\n*** End Patch\n",
        );
        let replaced = native.estimate_lines().expect("估算器随快照换代重建");
        assert_eq!(
            (replaced.lines_added, replaced.lines_removed),
            (1, 1),
            "换体重发后读数只属于新正文"
        );
    }

    #[test]
    fn read_only_arguments_stay_unestimated() {
        let mut json = ToolInputStream::new("call_3".to_string(), false);
        json.rebind("read".to_string());
        json.push_fragment(r#"{"path":"src/a.rs"}"#);
        assert!(json.estimate_lines().is_none());
    }

    #[test]
    fn completed_arguments_fire_once_per_body_generation() {
        let mut json = ToolInputStream::new("call_4".to_string(), false);
        json.rebind("edit".to_string());
        json.push_fragment(r#"{"file_path":"a.rs","old_string":"x""#);
        assert!(!json.mark_complete(), "半截 JSON 不算吐完");
        json.push_fragment(r#", "new_string":"y"}"#);
        assert!(json.mark_complete(), "闭合并 parse 得动的那一帧必须抢发");
        assert!(!json.mark_complete(), "同一正文只抢发一次，之后回到节流窗");

        let mut native = ToolInputStream::new("call_5".to_string(), true);
        native.rebind("apply_patch".to_string());
        native.absorb_snapshot("*** Begin Patch\n*** Add File: a.txt\n+one");
        assert!(!native.mark_complete(), "补丁没写到 End Patch 不算吐完");
        native.absorb_snapshot("*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch\n");
        assert!(
            native.mark_complete(),
            "原生 freeform 面的终态是 End Patch 行"
        );
        native.absorb_snapshot("*** Begin Patch\n*** Update File: b.txt\n@@\n-x\n+Y\n");
        assert!(
            !native.mark_complete(),
            "换体重发后旧标记作废，未闭合的正文不得抢发"
        );
    }

    #[tokio::test]
    async fn streaming_deltas_are_true_increments_across_answer_reasoning_and_tool_args() {
        use std::sync::Arc;
        use qaqh_protocol::SessionEvent;
        use crate::progress::{AttemptBlocks, ProgressBlockKind, ProgressStream};
        use crate::provider_display::{
            flush_tool_input_tails, publish_text_if_grown, publish_tool_input,
        };
        use crate::provider_port::OwnerSink;

        let dir = tempfile::tempdir().expect("tempdir");
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let session_id = "SES-DELTA-INC";
        owners
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::sessions::create_session(
                    conn,
                    &qaqh_session::db::sessions::NewSession {
                        session_id: session_id.to_string(),
                        parent_session_id: None,
                        title: "delta increment".to_string(),
                        title_source: Some("user".to_string()),
                        cwd: None,
                        model: None,
                        tool_mode: None,
                        model_selection: None,
                        custom_tools: None,
                        frozen_annotation: None,
                        ephemeral: false,
                        backend_kind: "native".into(),
                        acp_agent_id: None,
                    },
                )
            })
            .expect("create session row");
        let owner = owners.get_or_create(session_id);
        let mut attach = owner.attach_after(None);

        let display = ProgressStream {
            sink: Arc::new(OwnerSink::new(Arc::clone(&owner))),
            blocks: AttemptBlocks::new("turn-inc", "test-model"),
        };

        let mut answer = String::new();
        let mut pub_answer = 0usize;
        for chunk in ["我是", "运行在你工作区里的", "编程代理。"] {
            answer.push_str(chunk);
            assert!(publish_text_if_grown(
                &display,
                ProgressBlockKind::Answer,
                &answer,
                &mut pub_answer,
            ));
        }

        assert!(!publish_text_if_grown(
            &display,
            ProgressBlockKind::Answer,
            &answer,
            &mut pub_answer,
        ));

        let mut reasoning = String::new();
        let mut pub_reasoning = 0usize;
        for chunk in ["先分析", "问题根因"] {
            reasoning.push_str(chunk);
            assert!(publish_text_if_grown(
                &display,
                ProgressBlockKind::Reasoning,
                &reasoning,
                &mut pub_reasoning,
            ));
        }

        let mut tool_args = std::collections::HashMap::new();
        let mut json_stream = ToolInputStream::new("call_inc_1".to_string(), false);
        json_stream.rebind("edit".to_string());
        json_stream.push_fragment(r#"{"file_path":"a.rs","#);
        publish_tool_input(&display, &mut json_stream);

        json_stream.rebind("edit".to_string());
        json_stream.push_fragment(r#""old_string":"x","new_string":"y"}"#);
        let _ = json_stream.mark_complete();
        tool_args.insert(0usize, json_stream);
        flush_tool_input_tails(&Some(display.clone()), &mut tool_args);

        owner.flush().await.expect("flush owner");

        let mut reassembled_answer = String::new();
        let mut reassembled_reasoning = String::new();
        let mut reassembled_args = String::new();
        while let Ok(frame) = attach.receiver.try_recv() {
            match (*frame).event.clone() {
                SessionEvent::AnswerDelta { text, .. } => reassembled_answer.push_str(&text),
                SessionEvent::ReasoningDelta { text, .. } => reassembled_reasoning.push_str(&text),
                SessionEvent::ToolArgumentsDelta { delta, .. } => reassembled_args.push_str(&delta),
                _ => {}
            }
        }

        assert_eq!(reassembled_answer, "我是运行在你工作区里的编程代理。");
        assert_eq!(reassembled_reasoning, "先分析问题根因");
        assert_eq!(
            reassembled_args,
            r#"{"file_path":"a.rs","old_string":"x","new_string":"y"}"#
        );
    }
        }
