//! Provider requests, streaming progress and terminal classification.
//!
//! The blocking gate call
//! remains owned until it actually returns, including after cancellation.
//!
//! The runner never reports "cancelled" as a terminal business result. Anything
//! that happens after the gate call has begun is `StartedUnknown` until a
//! terminal response from the provider stream is observed and classified.

use qaqh_types::{Message, ToolDef, UsageInfo};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::progress::ProgressStream;

/// Provider 侧回合收尾分类(P5-1:provider_job 本地词表,自旧 ringing-contract
/// fact 下放——分类只在本 crate 与 session_loop 消费,不进 wire)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFinish {
    /// The model finished its message; content is complete.
    Stop,
    /// The model stopped to call tools; the message carries the declarations.
    ToolUse,
    /// The provider truncated the message by token limit.
    Length,
    /// The provider reported an incomplete or filtered message.
    Incomplete,
    /// No usable terminal signal was observed.
    Unknown,
}

impl ProviderFinish {
    /// Only a complete response may start tools or the next round.
    pub fn is_complete(self) -> bool {
        matches!(self, Self::Stop | Self::ToolUse)
    }
}

/// Upper bound on the streamed text retained for a failed attempt.
pub(crate) const MAX_PARTIAL_TEXT_BYTES: usize = 64 * 1024;

/// Minimum spacing between display publications.
///
/// Fragments arrive per token; republishing the cumulative snapshot on every
/// one of them would rebuild the session view thousands of times per answer.
/// Final values are always published regardless of this interval.
pub(crate) const PROGRESS_INTERVAL: Duration = Duration::from_millis(40);

/// Complete parameters of one provider invocation.
#[derive(Clone, Debug)]
pub struct ProviderRequestSpec {
    pub provider: qaqh_gate::ProviderConfig,
    /// Credential source is part of request identity; secret values are resolved
    /// only immediately before dispatch and never enter the committed identity.
    pub credential: qaqh_types::CredentialSource,
    pub tools: Option<Vec<ToolDef>>,
    pub max_tokens: u32,
    pub effort: Option<String>,
    /// 端点声明的上下文窗口（`Config::context_length`）——占用页脚与 handoff
    /// 阈值判断的分母。`0` = 未声明：不编百分比，也不发提醒。
    pub context_window: u32,
    /// 软阈值（`Config::auto_compact_threshold`，0 = 关闭提醒）。契约里已有的
    /// 开关，此前无任何消费者；现在它驱动 handoff 提醒。
    pub auto_compact_threshold: f64,
}

/// 一次模型请求实际走到哪(证明链外的最小等价物)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    /// 未出发(取消/凭据失败):无任何可见输出。
    NotStarted,
    /// 已出发但无终态(网络断/取消中):部分文本仍在。
    StartedUnknown,
    /// 拿到完整终态响应。
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailureKind {
    Request,
}

/// 一次请求中截断/损坏的工具调用：call_id/name 齐全，`args_text` 是已到达
/// 的累计片段（可能不闭合）。turn 级重发据此注入失败 ToolResult；参数不
/// 完整不构成授权面，永不用于执行。两个入口都填：流中断（有片段）与
/// 终态响应里携带损坏 ToolUse（无可用参数，`args_text` 为空）。
#[derive(Clone)]
pub struct PartialToolCall {
    pub call_id: String,
    pub name: String,
    pub args_text: String,
    pub complete: bool,
}

/// 一次模型请求的结果:证据级别 + 中性消息 + 流式展示残段。
pub struct ProviderOutcome {
    /// How far the effect actually got.
    pub evidence: Evidence,
    pub message: Option<Message>,
    pub opaque_items: Vec<serde_json::Value>,
    pub usage: Option<UsageInfo>,
    /// 内核实测产出区间(毫秒):本次流式响应第一个产出碎片(reasoning/正文/
    /// 工具参数)到最后一个碎片的跨度。随助手块(`BlockView`)下发,
    /// 是前端吐字速率结算的权威分母;无产出为 `None`。
    pub generated_ms: Option<u64>,
    pub stop_reason: Option<String>,
    /// Terminal classification; only a complete finish may start tools or
    /// the next round.
    pub finish: Option<ProviderFinish>,
    pub incomplete_reason: Option<String>,
    pub partial_text: Option<String>,
    pub partial_reasoning: Option<String>,
    /// 截断时在飞的工具调用（B 路失败注入素材）。仅失败 attempt 非空。
    pub partial_tools: Vec<PartialToolCall>,
    pub error: Option<String>,
    /// True only when run_round observed and acted on this turn's cancel signal.
    pub cancelled: bool,
    pub failure_kind: Option<ProviderFailureKind>,
    /// gate 的稳定错误类别([`qaqh_gate::ErrorKind`])。请求类失败时填充,
    /// 是 turn 级重发判定([`retryable_failure`])的分类依据;不按错误字符串
    /// 重分类——类别表在 SDK 一处维护,镜像第二份只会漂移。
    pub error_kind: Option<qaqh_gate::ErrorKind>,
}

impl ProviderRequestSpec {
    pub fn new(provider: qaqh_gate::ProviderConfig, max_tokens: u32) -> Self {
        Self {
            provider,
            credential: qaqh_types::CredentialSource::ApiKey,
            tools: None,
            max_tokens,
            effort: None,
            context_window: 0,
            auto_compact_threshold: 0.0,
        }
    }

    /// 上下文口径：分母 + 软阈值。
    pub fn with_context(mut self, context_window: u32, auto_compact_threshold: f64) -> Self {
        self.context_window = context_window;
        self.auto_compact_threshold = auto_compact_threshold;
        self
    }

    pub fn with_credential(mut self, credential: qaqh_types::CredentialSource) -> Self {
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
    // 文本续写（A 路）的 seed：prefill 前缀，计入 attempt-2 的 partial_text，
    // display 首帧与 seal 全文自然完整。前缀消息只挂在发出请求的瞬态尾，
    // 不进 durable messages。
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
    // Responses 线统一携带会话级 `prompt_cache_key`（对齐 Codex `client.rs:1049`）：
    // 此前生产路径恒为 `None`，导致 `store: false` / 多副本集群跨回合失去路由亲和、
    // 偶发缓存命中归 0。已显式配置则尊重原值。
    if spec.provider.kind == qaqh_gate::ProviderKind::Responses
        && spec.provider.prompt_cache_key.is_none()
        && !user_id.is_empty()
    {
        spec.provider.prompt_cache_key = Some(user_id.clone());
    }
    let cancel_flag = Arc::new(AtomicBool::new(*cancel.borrow()));
    let flag = cancel_flag.clone();
    let display = progress.clone();
    // P0-1：gate 已原生 async,直接在本会话任务的宿主 runtime 上驱动流,
    // 不再 spawn_blocking 拍扁再 block_on(每在飞 turn 烧一个 OS 线程的三明治
    // 已随 FALLBACK_RT 一并物理删除)。取消语义不变:置位后由 gate 的取消
    // 路径收尾,future 照常 await 到终态,证据链(partial_*)一个不丢。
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
        // 取消打断 select 后仍要收完整结果:门面证据(partial 文本/工具参数)
        // 在回调里累积,只有 future 跑完才齐。
        None => job.await,
    };
    outcome.cancelled = cancelled_by_turn;
    // 流末全文兜底已移进 stream_once，且排在工具尾巴之前。这里不再重发：
    // 重发的全文会落到最后一个工具帧之后，把 answer 的 MessageDelta 序列
    // 劈成两半（upstream_chunk_to_outbound_latency_and_stream_completeness）。
    outcome
}

fn resolve_provider_credential(
    mut spec: ProviderRequestSpec,
) -> Result<ProviderRequestSpec, String> {
    if spec.credential != qaqh_types::CredentialSource::DeepseekAccount {
        return Ok(spec);
    }
    if spec.provider.kind != qaqh_gate::ProviderKind::Responses {
        return Err("DeepSeek account credential requires the Responses wire".into());
    }
    if spec.provider.base_url.trim_end_matches('/') != qaqh_dsaccount::protocol::INFERENCE_ORIGIN {
        return Err("DeepSeek account credential requires the official inference endpoint".into());
    }

    if qaqh_dsaccount::manager().is_none() {
        qaqh_dsaccount::install_default();
    }
    let manager = qaqh_dsaccount::manager()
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
        .with_auth_header(qaqh_dsaccount::protocol::AUTH_TOKEN_HEADER, None)?;
    spec.provider.api_key = token;
    spec.provider.deepseek_account_headers = identity_headers;
    Ok(spec)
}

/// Whether the coalescing window elapsed; the first call always fires.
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

/// The request may have reached the upstream service; a result is missing.
pub(crate) fn failed_after_start(message: &str, kind: Option<qaqh_gate::ErrorKind>) -> ProviderOutcome {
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

/// turn 级重发判定:已出发、未终态、请求类失败,且错误类别是 SDK 认定的
/// 瞬态类(RateLimited/Overloaded/Timeout/Connection/ProviderInternal)。
/// 鉴权/请求构造/内容审查类失败重发注定同样失败;上下文超限有 handoff
/// 收口,这里显式排除。判定只依据类别,不匹配错误字符串。
pub fn retryable_failure(outcome: &ProviderOutcome) -> bool {
    outcome.evidence == Evidence::StartedUnknown
        && outcome.failure_kind == Some(ProviderFailureKind::Request)
        && !outcome.cancelled
        && outcome
            .error_kind
            .is_some_and(qaqh_gate::ErrorKind::is_retryable)
        && !outcome
            .error
            .as_deref()
            .is_some_and(crate::handoff::is_context_overflow)
}

#[cfg(test)]
mod tests {
    use qaqh_types::ContentBlock;
    use super::{Message, ProviderFinish};
    use crate::provider_display::ToolInputStream;
    use crate::provider_stream::classify;

    /// 损坏参数 + 长度型 stop：报错文本要指向真因（输出预算耗尽），而不是
    /// 泛化的「参数流损坏」——两者的排查方向完全不同（调预算 vs 查代理）。
    #[test]
    fn length_cut_with_partial_arguments_names_the_real_cause() {
        let message = Message {
            msg_id: None,
            role: "assistant".into(),
            name: None,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "apply_patch".into(),
                input: serde_json::Value::Null,
            }],
        };
        let (finish, reason) = classify(Some("max_tokens"), &message);
        assert_eq!(finish, ProviderFinish::Incomplete);
        assert_eq!(
            reason.as_deref(),
            Some("tool arguments truncated at the provider output token limit")
        );
    }

    /// 损坏参数 + 非长度型 stop（如 tool_use）：保持泛化的损坏文本，True 值
    /// 不掺假——上游没说死因时不替它编。
    #[test]
    fn corrupt_arguments_without_length_stop_stay_generic() {
        let message = Message {
            msg_id: None,
            role: "assistant".into(),
            name: None,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "apply_patch".into(),
                input: serde_json::Value::Null,
            }],
        };
        let (_finish, reason) = classify(Some("tool_use"), &message);
        assert_eq!(
            reason.as_deref(),
            Some("truncated or invalid tool call arguments")
        );
    }

    /// 两条参数面的到达形状不同（JSON 面给增量、codex 原生面给累计快照），
    /// 但都必须收敛到同一个估算终值；快照不再是前缀延伸（provider 换体重发）
    /// 时整段重来，绝不把两种正文混数成一个读数。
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

    /// 只读工具没有行数概念：不建估算器，于是事件里出行数字段缺席而不是 `+0 −0`。
    #[test]
    fn read_only_arguments_stay_unestimated() {
        let mut json = ToolInputStream::new("call_3".to_string(), false);
        json.rebind("read".to_string());
        json.push_fragment(r#"{"path":"src/a.rs"}"#);
        assert!(json.estimate_lines().is_none());
    }

    /// 「参数吐完」的两条判定各自成立，且同一份正文只抢发一次；provider 换体重发
    /// 后必须重新认定，否则新正文的补齐会被旧标记吞掉。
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

    /// 红→绿反证（2026-11-29 录屏 O(n²) 流式复读根因）：
    /// V3 `AnswerDelta` / `ReasoningDelta` / `ToolArgumentsDelta` 均为纯增量契约
    /// （`v3_server/bus.rs` 合帧与 `qaqh-gpui` 均做 `push_str` 追加）。
    /// 多次发布同一 block/call 时，收到的所有增量帧拼接后必须逐字等于最终全文，
    /// 绝不允许发送累计全文导致 `我是` → `我是我是运行在...` 反复叠加。
    #[tokio::test]
    async fn streaming_deltas_are_true_increments_across_answer_reasoning_and_tool_args() {
        use std::sync::Arc;
        use qaqh_ringing_v3::SessionEvent;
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

        // 1) 正文与思考：多帧累计成长（含多字节中文字符）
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
        // 未成长时不重复发帧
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

        // 2) 工具参数：JSON 增量 + 途中 rebind + 流末补尾
        let mut tool_args = std::collections::HashMap::new();
        let mut json_stream = ToolInputStream::new("call_inc_1".to_string(), false);
        json_stream.rebind("edit".to_string());
        json_stream.push_fragment(r#"{"file_path":"a.rs","#);
        publish_tool_input(&display, &mut json_stream);
        // 若 provider 途中触发 rebind，已发布前缀不得重发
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
            match frame.event {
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
