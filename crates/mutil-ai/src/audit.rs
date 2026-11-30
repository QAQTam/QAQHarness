use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use crate::error::{Error, ErrorKind};
use crate::headers::RequestOptions;
use crate::normalize::NormalizeStats;
use crate::profile::Capabilities;
use crate::types::Usage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditConfig {

    pub enabled: bool,

    pub record_attempts: bool,

    pub record_retries: bool,

    pub record_success: bool,

    pub record_failure: bool,

    pub record_cancellation: bool,

    pub record_timing: bool,

    pub record_normalization: bool,

    pub include_profile: bool,

    pub include_sdk_request_id: bool,

    pub include_provider_request_id: bool,

    pub include_session_id: bool,

    pub include_usage: bool,

    pub sample_every: u64,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            record_attempts: true,
            record_retries: true,
            record_success: true,
            record_failure: true,
            record_cancellation: true,
            record_timing: true,
            record_normalization: true,
            include_profile: false,
            include_sdk_request_id: false,
            include_provider_request_id: true,
            include_session_id: false,
            include_usage: true,
            sample_every: 1,
        }
    }
}

impl AuditConfig {

    pub fn enabled() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    pub fn record_attempts(mut self, enabled: bool) -> Self {
        self.record_attempts = enabled;
        self
    }

    pub fn record_retries(mut self, enabled: bool) -> Self {
        self.record_retries = enabled;
        self
    }

    pub fn record_success(mut self, enabled: bool) -> Self {
        self.record_success = enabled;
        self
    }

    pub fn record_failure(mut self, enabled: bool) -> Self {
        self.record_failure = enabled;
        self
    }

    pub fn record_cancellation(mut self, enabled: bool) -> Self {
        self.record_cancellation = enabled;
        self
    }

    pub fn record_timing(mut self, enabled: bool) -> Self {
        self.record_timing = enabled;
        self
    }

    pub fn record_normalization(mut self, enabled: bool) -> Self {
        self.record_normalization = enabled;
        self
    }

    pub fn include_profile(mut self, enabled: bool) -> Self {
        self.include_profile = enabled;
        self
    }

    pub fn include_sdk_request_id(mut self, enabled: bool) -> Self {
        self.include_sdk_request_id = enabled;
        self
    }

    pub fn include_provider_request_id(mut self, enabled: bool) -> Self {
        self.include_provider_request_id = enabled;
        self
    }

    pub fn include_session_id(mut self, enabled: bool) -> Self {
        self.include_session_id = enabled;
        self
    }

    pub fn include_usage(mut self, enabled: bool) -> Self {
        self.include_usage = enabled;
        self
    }

    pub fn sample_every(mut self, sample_every: u64) -> Self {
        self.sample_every = sample_every.max(1);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {

    Success,

    Failure,

    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstTokenKind {

    Text,

    Reasoning,

    ToolCall,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ByteCounts {

    pub request_body: u64,

    pub response_body: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestTiming {

    pub time_to_headers: Option<Duration>,

    pub time_to_first_token: Option<Duration>,

    pub first_token_kind: Option<FirstTokenKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileAuditSnapshot {

    pub provider_profile_id: Option<String>,

    pub model_profile_selected: bool,

    pub capabilities: Option<Capabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditEvent {

    RequestStarted {

        provider: &'static str,

        protocol: &'static str,

        model: String,

        sdk_request_id: Option<String>,

        session_id: Option<String>,

        profile: Option<ProfileAuditSnapshot>,
    },

    AttemptStarted {

        attempt: u32,
    },

    ResponseHeaders {

        attempt: u32,

        elapsed: Duration,

        status: u16,

        provider_request_id: Option<String>,
    },

    AttemptFinished {

        attempt: u32,

        duration: Duration,

        outcome: AuditOutcome,

        status: Option<u16>,

        error_kind: Option<ErrorKind>,

        retryable: bool,

        provider_request_id: Option<String>,
    },

    FirstToken {

        elapsed: Duration,

        kind: FirstTokenKind,
    },

    Normalization {

        stats: NormalizeStats,
    },

    TransformApplied,

    RetryScheduled {

        attempt: u32,

        next_attempt: u32,

        delay: Duration,

        error_kind: Option<ErrorKind>,
    },

    StreamReconnectScheduled {

        attempt: u32,

        delay: Duration,

        has_last_event_id: bool,
    },

    RequestFinished {
        outcome: AuditOutcome,
        duration: Duration,
        timing: RequestTiming,
        bytes: ByteCounts,
        status: Option<u16>,
        error_kind: Option<ErrorKind>,
        provider_request_id: Option<String>,
        usage: Option<Usage>,
    },
}

pub trait AuditSink: Send + Sync {

    fn record(&self, event: AuditEvent);
}

#[derive(Debug, Default)]
pub struct AuditStats {
    accepted: AtomicU64,
    dropped_full: AtomicU64,
    dropped_disconnected: AtomicU64,
}

impl AuditStats {

    pub fn snapshot(&self) -> AuditStatsSnapshot {
        AuditStatsSnapshot {
            accepted: self.accepted.load(Ordering::Relaxed),
            dropped_full: self.dropped_full.load(Ordering::Relaxed),
            dropped_disconnected: self.dropped_disconnected.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditStatsSnapshot {

    pub accepted: u64,

    pub dropped_full: u64,

    pub dropped_disconnected: u64,
}

impl AuditStatsSnapshot {

    pub const fn dropped(&self) -> u64 {
        self.dropped_full + self.dropped_disconnected
    }
}

struct AuditChannelSink {
    sender: SyncSender<AuditEvent>,
    stats: Arc<AuditStats>,
}

impl AuditSink for AuditChannelSink {
    fn record(&self, event: AuditEvent) {
        match self.sender.try_send(event) {
            Ok(()) => {
                self.stats.accepted.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) => {
                self.stats.dropped_full.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {
                self.stats
                    .dropped_disconnected
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

pub fn bounded_audit_channel(
    capacity: usize,
) -> (Arc<dyn AuditSink>, Receiver<AuditEvent>, Arc<AuditStats>) {
    let (sender, receiver) = sync_channel(capacity.max(1));
    let stats = Arc::new(AuditStats::default());
    let sink = Arc::new(AuditChannelSink {
        sender,
        stats: stats.clone(),
    });
    (sink, receiver, stats)
}

#[derive(Default)]
struct AuditState {
    time_to_headers_nanos: AtomicU64,
    time_to_first_token_nanos: AtomicU64,
    first_token_kind: AtomicU64,
    response_body_bytes: AtomicU64,
}

impl AuditState {
    const UNSET: u64 = u64::MAX;
}

#[derive(Clone)]
pub(crate) struct AuditContext {
    sink: Arc<dyn AuditSink>,
    config: AuditConfig,
    provider: &'static str,
    protocol: &'static str,
    model: String,
    profile: Option<ProfileAuditSnapshot>,
    sdk_request_id: Option<String>,
    session_id: Option<String>,
    request_body_bytes: u64,
    started_at: Instant,
    state: Arc<AuditState>,
}

pub(crate) struct AuditRequestMeta<'a> {
    pub provider: &'static str,
    pub protocol: &'static str,
    pub model: &'a str,
    pub profile: Option<ProfileAuditSnapshot>,
    pub request_body_bytes: u64,
}

impl AuditContext {
    pub(crate) fn new(
        sink: Arc<dyn AuditSink>,
        config: AuditConfig,
        options: &RequestOptions,
        meta: AuditRequestMeta<'_>,
    ) -> Self {
        let AuditRequestMeta {
            provider,
            protocol,
            model,
            profile,
            request_body_bytes,
        } = meta;
        Self {
            sink,
            config,
            provider,
            protocol,
            model: model.to_string(),
            profile: config.include_profile.then_some(profile).flatten(),
            sdk_request_id: config
                .include_sdk_request_id
                .then(|| options.context.request_id.clone())
                .flatten(),
            session_id: config
                .include_session_id
                .then(|| options.context.session_id.clone())
                .flatten(),
            request_body_bytes,
            started_at: Instant::now(),
            state: Arc::new(AuditState {
                time_to_headers_nanos: AtomicU64::new(AuditState::UNSET),
                time_to_first_token_nanos: AtomicU64::new(AuditState::UNSET),
                first_token_kind: AtomicU64::new(AuditState::UNSET),
                response_body_bytes: AtomicU64::new(0),
            }),
        }
    }

    pub(crate) fn request_started(&self) {
        if !self.config.enabled {
            return;
        }
        self.sink.record(AuditEvent::RequestStarted {
            provider: self.provider,
            protocol: self.protocol,
            model: self.model.clone(),
            sdk_request_id: self.sdk_request_id.clone(),
            session_id: self.session_id.clone(),
            profile: self.profile.clone(),
        });
    }

    pub(crate) fn attempt_started(&self, attempt: u32) {
        if !self.config.enabled || !self.config.record_attempts {
            return;
        }
        self.sink.record(AuditEvent::AttemptStarted { attempt });
    }

    pub(crate) fn response_headers(
        &self,
        attempt: u32,
        elapsed: Duration,
        status: u16,
        provider_request_id: Option<String>,
        successful: bool,
    ) {
        if !self.config.enabled || !self.config.record_timing {
            return;
        }
        if successful {
            let _ = self.state.time_to_headers_nanos.compare_exchange(
                AuditState::UNSET,
                duration_nanos(elapsed),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        self.sink.record(AuditEvent::ResponseHeaders {
            attempt,
            elapsed,
            status,
            provider_request_id: self
                .config
                .include_provider_request_id
                .then_some(provider_request_id)
                .flatten(),
        });
    }

    pub(crate) fn first_token(&self, kind: FirstTokenKind) {
        if !self.config.enabled || !self.config.record_timing {
            return;
        }
        let kind_code = first_token_kind_code(kind);
        if self
            .state
            .first_token_kind
            .compare_exchange(
                AuditState::UNSET,
                kind_code,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_err()
        {
            return;
        }

        let elapsed = self.started_at.elapsed();
        self.state
            .time_to_first_token_nanos
            .store(duration_nanos(elapsed), Ordering::Relaxed);
        self.sink.record(AuditEvent::FirstToken { elapsed, kind });
    }

    pub(crate) fn normalization(&self, stats: NormalizeStats) {
        if !self.config.enabled || !self.config.record_normalization || stats.is_clean() {
            return;
        }
        self.sink.record(AuditEvent::Normalization { stats });
    }

    pub(crate) fn transform_applied(&self) {
        if self.config.enabled {
            self.sink.record(AuditEvent::TransformApplied);
        }
    }

    pub(crate) fn add_response_bytes(&self, bytes: usize) {
        if !self.config.enabled || bytes == 0 {
            return;
        }
        self.state
            .response_body_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(crate) fn attempt_finished_with_request_id(
        &self,
        attempt: u32,
        duration: Duration,
        status: Option<u16>,
        provider_request_id: Option<String>,
        error: Option<&Error>,
    ) {
        if !self.config.enabled || !self.config.record_attempts {
            return;
        }
        let outcome = if error.is_some() {
            AuditOutcome::Failure
        } else {
            AuditOutcome::Success
        };
        if outcome == AuditOutcome::Success && !self.config.record_success {
            return;
        }
        if outcome == AuditOutcome::Failure && !self.config.record_failure {
            return;
        }
        self.sink.record(AuditEvent::AttemptFinished {
            attempt,
            duration,
            outcome,
            status,
            error_kind: error.map(Error::kind),
            retryable: error.is_some_and(Error::is_retryable),
            provider_request_id: self
                .config
                .include_provider_request_id
                .then_some(provider_request_id)
                .flatten(),
        });
    }

    pub(crate) fn retry_scheduled(
        &self,
        attempt: u32,
        next_attempt: u32,
        delay: Duration,
        error: &Error,
    ) {
        if !self.config.enabled || !self.config.record_retries {
            return;
        }
        self.sink.record(AuditEvent::RetryScheduled {
            attempt,
            next_attempt,
            delay,
            error_kind: Some(error.kind()),
        });
    }

    pub(crate) fn stream_reconnect_scheduled(
        &self,
        attempt: u32,
        delay: Duration,
        has_last_event_id: bool,
    ) {
        if !self.config.enabled || !self.config.record_retries {
            return;
        }
        self.sink.record(AuditEvent::StreamReconnectScheduled {
            attempt,
            delay,
            has_last_event_id,
        });
    }

    pub(crate) fn request_finished_with_request_id(
        &self,
        outcome: AuditOutcome,
        status: Option<u16>,
        provider_request_id: Option<String>,
        error: Option<&Error>,
        usage: Option<Usage>,
    ) {
        if !self.config.enabled {
            return;
        }
        if outcome == AuditOutcome::Success && !self.config.record_success {
            return;
        }
        if outcome == AuditOutcome::Failure && !self.config.record_failure {
            return;
        }
        if outcome == AuditOutcome::Cancelled && !self.config.record_cancellation {
            return;
        }
        self.sink.record(AuditEvent::RequestFinished {
            outcome,
            duration: self.started_at.elapsed(),
            timing: self.timing_snapshot(),
            bytes: ByteCounts {
                request_body: self.request_body_bytes,
                response_body: self.state.response_body_bytes.load(Ordering::Relaxed),
            },
            status,
            error_kind: error.map(Error::kind),
            provider_request_id: self
                .config
                .include_provider_request_id
                .then_some(provider_request_id)
                .flatten(),
            usage: self
                .config
                .include_usage
                .then_some(usage)
                .flatten()
                .map(Usage::without_raw),
        });
    }

    fn timing_snapshot(&self) -> RequestTiming {
        if !self.config.record_timing {
            return RequestTiming::default();
        }
        let time_to_headers = load_duration(&self.state.time_to_headers_nanos);
        let time_to_first_token = load_duration(&self.state.time_to_first_token_nanos);
        let first_token_kind = match self.state.first_token_kind.load(Ordering::Relaxed) {
            1 => Some(FirstTokenKind::Text),
            2 => Some(FirstTokenKind::Reasoning),
            3 => Some(FirstTokenKind::ToolCall),
            _ => None,
        };
        RequestTiming {
            time_to_headers,
            time_to_first_token,
            first_token_kind,
        }
    }
}

fn duration_nanos(duration: Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128 - 1) as u64
}

fn load_duration(value: &AtomicU64) -> Option<Duration> {
    match value.load(Ordering::Relaxed) {
        AuditState::UNSET => None,
        nanos => Some(Duration::from_nanos(nanos)),
    }
}

const fn first_token_kind_code(kind: FirstTokenKind) -> u64 {
    match kind {
        FirstTokenKind::Text => 1,
        FirstTokenKind::Reasoning => 2,
        FirstTokenKind::ToolCall => 3,
    }
}
