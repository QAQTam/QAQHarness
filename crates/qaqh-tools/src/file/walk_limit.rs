
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::file::tool_api::ToolCallContext;

#[derive(Clone)]
pub(crate) struct WalkLimit {
    deadline: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkStop {
    Deadline,
    Cancelled,
}

impl WalkLimit {
    pub(crate) fn from_ctx(ctx: &ToolCallContext) -> Self {

        let deadline = if ctx.timeout == Duration::ZERO {
            None
        } else {
            Some(Instant::now() + ctx.timeout)
        };
        Self {
            deadline,
            cancel: ctx.cancellation.shared_flag(),
        }
    }

    pub(crate) fn stopped(&self) -> Option<WalkStop> {
        if self.cancel.load(Ordering::SeqCst) {
            return Some(WalkStop::Cancelled);
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Some(WalkStop::Deadline);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_deadline_reports_stop() {
        let ctx_cancel = crate::file::tool_api::CancellationToken::new();
        let limit = WalkLimit {
            deadline: Some(Instant::now() - Duration::from_secs(1)),
            cancel: ctx_cancel.shared_flag(),
        };
        assert_eq!(limit.stopped(), Some(WalkStop::Deadline));

        ctx_cancel.cancel();
        assert_eq!(limit.stopped(), Some(WalkStop::Cancelled));
    }

    #[test]
    fn zero_timeout_has_no_deadline() {
        let ctx_cancel = crate::file::tool_api::CancellationToken::new();
        let limit = WalkLimit {
            deadline: None,
            cancel: ctx_cancel.shared_flag(),
        };
        assert_eq!(limit.stopped(), None);
    }
}
