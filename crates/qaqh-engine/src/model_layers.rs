#![cfg_attr(not(test), forbid(unsafe_code))]

use crate::provider_job::{ProviderFinish, ProviderOutcome, retryable_failure};

pub(crate) const DEFAULT_MAX_TURN_RETRIES: u32 = 1;

pub(crate) struct RetryLayer {
    max_retries: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetryDecision {
    pub retry: bool,
    pub backoff_secs: u64,
    pub error_text: String,
}

impl Default for RetryLayer {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_TURN_RETRIES,
        }
    }
}

impl RetryLayer {
    pub(crate) fn budget(&self) -> u32 {
        self.max_retries
    }

    pub(crate) fn attempts(&self) -> u32 {
        1 + self.max_retries
    }

    pub(crate) fn backoff_secs(attempt_no: u32) -> u64 {
        2u64.saturating_pow(attempt_no.saturating_sub(1)).min(8)
    }

    pub(crate) fn classify(
        &self,
        outcome: &ProviderOutcome,
        attempt_no: u32,
        retry_budget: u32,
        folded_this_turn: bool,
    ) -> RetryDecision {
        let exhausted = retry_budget == 0 || folded_this_turn;
        let error_text = outcome
            .error
            .clone()
            .unwrap_or_else(|| "provider request failed".to_string());
        if exhausted {
            return RetryDecision {
                retry: false,
                backoff_secs: 0,
                error_text,
            };
        }
        if retryable_failure(outcome) {
            return RetryDecision {
                retry: true,
                backoff_secs: Self::backoff_secs(attempt_no),
                error_text,
            };
        }
        let incomplete_tools = outcome.finish == Some(ProviderFinish::Incomplete)
            && !outcome.partial_tools.is_empty();
        if incomplete_tools {
            return RetryDecision {
                retry: true,
                backoff_secs: 0,
                error_text: outcome
                    .incomplete_reason
                    .clone()
                    .unwrap_or_else(|| "incomplete tool call".to_string()),
            };
        }
        RetryDecision {
            retry: false,
            backoff_secs: 0,
            error_text,
        }
    }
}

pub(crate) struct ContinuationLayer;

impl ContinuationLayer {
    pub(crate) fn is_truncated(outcome: &ProviderOutcome) -> bool {
        outcome.finish == Some(ProviderFinish::Length)
    }

    pub(crate) fn seed(outcome: &ProviderOutcome) -> Option<String> {
        outcome
            .partial_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_job::{Evidence, ProviderFailureKind};

    fn outcome(evidence: Evidence, finish: Option<ProviderFinish>) -> ProviderOutcome {
        ProviderOutcome {
            evidence,
            message: None,
            opaque_items: Vec::new(),
            usage: None,
            generated_ms: None,
            stop_reason: None,
            finish,
            incomplete_reason: None,
            partial_text: None,
            partial_reasoning: None,
            partial_tools: Vec::new(),
            error: Some("429 Too Many Requests".to_string()),
            cancelled: false,
            failure_kind: Some(ProviderFailureKind::Request),
            error_kind: Some(qaqh_gate::ErrorKind::RateLimited),
        }
    }

    #[test]
    fn retry_layer_retries_rate_limited_request_with_exponential_backoff() {
        let layer = RetryLayer::default();
        let first = outcome(Evidence::StartedUnknown, None);
        let decision = layer.classify(&first, 1, layer.budget(), false);
        assert!(decision.retry, "429 必须判定为可重试");
        assert_eq!(decision.backoff_secs, 1);
        assert_eq!(decision.error_text, "429 Too Many Requests");

        let second = layer.classify(&first, 2, layer.budget(), false);
        assert!(second.retry);
        assert_eq!(second.backoff_secs, 2, "第二次退避必须翻倍");
        assert_eq!(layer.attempts(), 2, "默认预算 1 → 共 2 次尝试");
    }

    #[test]
    fn retry_layer_stops_when_budget_is_exhausted_or_turn_already_folded() {
        let layer = RetryLayer::default();
        let transient = outcome(Evidence::StartedUnknown, None);
        assert!(!layer.classify(&transient, 1, 0, false).retry);
        assert!(!layer.classify(&transient, 1, layer.budget(), true).retry);
    }

    #[test]
    fn retry_layer_retries_incomplete_tool_call_without_backoff() {
        let layer = RetryLayer::default();
        let mut incomplete = outcome(Evidence::Terminal, Some(ProviderFinish::Incomplete));
        incomplete.error = None;
        incomplete.partial_tools.push(crate::provider_job::PartialToolCall {
            call_id: "call_1".to_string(),
            name: "read".to_string(),
            args_text: String::new(),
            complete: false,
        });
        let decision = layer.classify(&incomplete, 1, layer.budget(), false);
        assert!(decision.retry);
        assert_eq!(decision.backoff_secs, 0);
        assert_eq!(decision.error_text, "incomplete tool call");
    }

    #[test]
    fn retry_layer_never_retries_a_non_retryable_terminal_failure() {
        let layer = RetryLayer::default();
        let mut fatal = outcome(Evidence::StartedUnknown, None);
        fatal.error_kind = Some(qaqh_gate::ErrorKind::Authentication);
        assert!(!layer.classify(&fatal, 1, layer.budget(), false).retry);
    }

    #[test]
    fn continuation_layer_seeds_from_truncated_partial_text_only() {
        let mut truncated = outcome(Evidence::Terminal, Some(ProviderFinish::Length));
        truncated.partial_text = Some("half a sen".to_string());
        assert!(ContinuationLayer::is_truncated(&truncated));
        assert_eq!(ContinuationLayer::seed(&truncated).as_deref(), Some("half a sen"));

        truncated.partial_text = Some("   ".to_string());
        assert!(ContinuationLayer::seed(&truncated).is_none(), "空白续写种子必须视为无");

        let complete = outcome(Evidence::Terminal, Some(ProviderFinish::Stop));
        assert!(!ContinuationLayer::is_truncated(&complete));
        assert!(ContinuationLayer::seed(&complete).is_none());
    }
}
