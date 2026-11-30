
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::message::Message;

use crate::gateway::StreamEvent;

pub(crate) const MAX_RETRIES: u32 = 5;

pub(crate) const BASE_DELAY_SECS: u64 = 1;

pub(crate) const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false)
}

pub(crate) async fn sleep_with_cancel(delay: Duration, cancel: Option<&Arc<AtomicBool>>) -> bool {
    let start = std::time::Instant::now();
    loop {
        if is_cancelled(cancel) {
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= delay {
            return false;
        }

        let remaining = delay.checked_sub(elapsed).unwrap_or(Duration::ZERO);
        tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {

    pub max_retries: u32,

    pub base_delay: Duration,

    pub max_delay: Duration,

    pub idle_timeout: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: MAX_RETRIES,
            base_delay: Duration::from_secs(BASE_DELAY_SECS),
            max_delay: Duration::from_secs(30),
            idle_timeout: STREAM_IDLE_TIMEOUT,
        }
    }
}

impl RetryPolicy {

    pub fn from_spec(spec: Option<&qaqh_config::provider::RetrySpec>) -> Self {
        let mut policy = Self::default();
        if let Some(spec) = spec {
            if spec.max_retries > 0 {

                policy.max_retries = spec.max_retries.min(32);
            }
            if spec.base_delay_secs > 0 {
                policy.base_delay = Duration::from_secs(spec.base_delay_secs);
            }
            if spec.max_delay_secs > 0 {
                policy.max_delay = Duration::from_secs(spec.max_delay_secs);
            }
            if spec.idle_timeout_secs > 0 {
                policy.idle_timeout = Duration::from_secs(spec.idle_timeout_secs);
            }
        }
        policy
    }

    pub fn delay_for(&self, attempt: u32) -> Duration {
        let base_ms = self.base_delay.as_millis() as u64;

        let mult = 2u64
            .checked_pow(attempt.saturating_sub(1))
            .unwrap_or(u64::MAX);
        let jittered = jitter_ms(base_ms.saturating_mul(mult));
        Duration::from_millis(jittered.min(self.max_delay.as_millis() as u64))
    }
}

#[cfg(test)]
fn backoff_delay(attempt: u32) -> Duration {
    RetryPolicy::default().delay_for(attempt)
}

fn jitter_ms(base_ms: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);

    let factor = ((nanos % 201) as f64) / 1000.0 + 0.9;
    ((base_ms as f64) * factor) as u64
}

pub(crate) fn http_error_description(status: u16) -> &'static str {
    match status {
        400 => "Bad Request — 格式错误",
        401 => "Unauthorized — API key 无效",
        402 => "Payment Required — 余额不足",
        422 => "Unprocessable — 参数错误",
        429 => "Rate Limit — 请求速率超限",
        500 => "Internal Error — 服务器故障",
        503 => "Service Unavailable — 服务器繁忙",
        _ => "Unknown",
    }
}

pub(crate) fn empty_request_noop_done_event() -> StreamEvent {
    StreamEvent::Done {
        raw_message: Message {
            msg_id: None,
            role: "assistant".into(),
            name: None,
            content: Vec::new(),
        },
        usage: None,

        stop_reason: Some("stop".into()),
    }
}

pub(crate) struct SseTrace {
    pub(crate) file: Option<std::fs::File>,
    pub(crate) seq: u64,

    start: std::time::Instant,
}

impl SseTrace {
    pub(crate) fn from_env() -> Self {
        let file = std::env::var_os("QAQH_SSE_TRACE").and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        Self {
            file,
            seq: 0,
            start: std::time::Instant::now(),
        }
    }
    pub(crate) fn record(&mut self, event: &StreamEvent) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        use std::io::Write;
        let tag = match event {
            StreamEvent::ReasoningDelta { kind, text } => {
                format!("reasoning:{kind:?}\t{}", text.chars().count())
            }
            StreamEvent::ContentDelta(d) => format!("content\t{}", d.chars().count()),
            StreamEvent::ToolCallProgress { .. } => "tool_call_progress".to_string(),
            StreamEvent::Done { .. } => "done".to_string(),
            StreamEvent::UsageUpdate(_) => "usage".to_string(),
            StreamEvent::WebSearchStatus(_) => "web_search_status".to_string(),
            _ => "other".to_string(),
        };
        let _ = writeln!(
            file,
            "{}\t{}\t{}",
            self.seq,
            self.start.elapsed().as_millis(),
            tag
        );
        self.seq += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_exponentially_with_cap() {
        let d1 = backoff_delay(1);
        let d2 = backoff_delay(2);
        let d3 = backoff_delay(3);

        assert!(d1 >= Duration::from_millis(900) && d1 <= Duration::from_millis(1100));
        assert!(d2 >= Duration::from_millis(1800) && d2 <= Duration::from_millis(2200));
        assert!(d3 >= Duration::from_millis(3600) && d3 <= Duration::from_millis(4400));

        let dmax = backoff_delay(20);
        assert!(dmax <= Duration::from_secs(30));
    }

    #[test]
    fn retry_policy_delay_doubles_and_caps() {
        let policy = RetryPolicy {
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(5),
            ..Default::default()
        };
        let d1 = policy.delay_for(1);
        let d2 = policy.delay_for(2);
        assert!(d1 >= Duration::from_millis(900) && d1 <= Duration::from_millis(1100));
        assert!(d2 >= Duration::from_millis(1800) && d2 <= Duration::from_millis(2200));

        let d3 = policy.delay_for(4);
        assert!(d3 <= Duration::from_millis(5500));
    }

    #[test]
    fn delay_for_overflow_attempt_saturates_instead_of_panic_or_collapse() {
        let policy = RetryPolicy {
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
            ..Default::default()
        };

        let d65 = policy.delay_for(65);
        assert!(d65 <= Duration::from_secs(30));
        assert!(d65 >= Duration::from_secs(27));
        let d = policy.delay_for(66);
        assert!(d <= Duration::from_secs(30));
        assert!(d >= Duration::from_secs(27));
    }

    #[test]
    fn from_spec_caps_max_retries() {
        let spec = qaqh_config::provider::RetrySpec {
            max_retries: 9999,
            ..Default::default()
        };
        let policy = RetryPolicy::from_spec(Some(&spec));
        assert_eq!(policy.max_retries, 32);
    }

    #[tokio::test]
    async fn sleep_with_cancel_tolerates_elapsed_past_delay() {
        fn guard_passes(guard_sample: Duration, delay: Duration) -> bool {
            guard_sample < delay
        }
        fn remaining_checked(sub_sample: Duration, delay: Duration) -> Duration {
            delay.checked_sub(sub_sample).unwrap_or(Duration::ZERO)
        }

        let delay = Duration::from_millis(1);
        let guard_sample = Duration::from_micros(999);

        assert!(guard_passes(guard_sample, delay));

        let sub_sample = Duration::from_millis(2);

        assert_eq!(remaining_checked(sub_sample, delay), Duration::ZERO);

        let cancel = Arc::new(AtomicBool::new(false));
        assert!(!sleep_with_cancel(Duration::from_nanos(1), Some(&cancel)).await);
    }

    #[tokio::test]
    async fn sleep_with_cancel_tolerates_expired_delay() {
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(!sleep_with_cancel(Duration::ZERO, Some(&cancel)).await);
        assert!(!sleep_with_cancel(Duration::ZERO, None).await);
    }

    #[tokio::test]
    async fn sleep_with_cancel_repeatedly_does_not_panic() {
        let cancel = Arc::new(AtomicBool::new(false));
        for _ in 0..64 {
            assert!(!sleep_with_cancel(Duration::from_nanos(1), Some(&cancel)).await);
        }
    }

    #[tokio::test]
    async fn sleep_with_cancel_returns_early_when_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        cancel.store(true, Ordering::SeqCst);
        assert!(sleep_with_cancel(Duration::from_secs(10), Some(&cancel)).await);
    }
}
