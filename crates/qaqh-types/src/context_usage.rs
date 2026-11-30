
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {

    pub used_tokens: u32,

    pub window_tokens: u32,
}

impl ContextUsage {

    pub fn new(used_tokens: u32, window_tokens: u32) -> Option<Self> {
        (window_tokens > 0).then_some(Self {
            used_tokens,
            window_tokens,
        })
    }

    pub fn used_pct(self) -> u8 {
        let used = u64::from(self.used_tokens);
        let window = u64::from(self.window_tokens);
        let pct = used.saturating_mul(100).saturating_add(window / 2) / window;
        u8::try_from(pct.min(100)).unwrap_or(100)
    }
}

thread_local! {

    static LAST_API_CONTEXT: Cell<Option<ContextUsage>> = const { Cell::new(None) };
}

pub fn note_api_context_usage(used_tokens: u32, window_tokens: u32) -> Option<ContextUsage> {
    let usage = ContextUsage::new(used_tokens, window_tokens)?;
    LAST_API_CONTEXT.set(Some(usage));
    Some(usage)
}

pub fn current_api_context_usage() -> Option<ContextUsage> {
    LAST_API_CONTEXT.get()
}

pub fn clear_api_context_usage() {
    LAST_API_CONTEXT.set(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated<F: FnOnce()>(body: F) {
        clear_api_context_usage();
        body();
        clear_api_context_usage();
    }

    #[test]
    fn pct_is_rounded_and_clamped() {
        assert_eq!(
            ContextUsage::new(290_000, 1_000_000).unwrap().used_pct(),
            29
        );
        assert_eq!(
            ContextUsage::new(295_000, 1_000_000).unwrap().used_pct(),
            30
        );
        assert_eq!(ContextUsage::new(0, 1_000_000).unwrap().used_pct(), 0);
        assert_eq!(
            ContextUsage::new(1_000_000, 1_000_000).unwrap().used_pct(),
            100
        );

        assert_eq!(
            ContextUsage::new(1_370_000, 1_000_000).unwrap().used_pct(),
            100
        );
    }

    #[test]
    fn a_missing_window_has_no_reading() {
        assert!(ContextUsage::new(1234, 0).is_none());
    }

    #[test]
    fn noting_then_reading_roundtrips() {
        isolated(|| {
            assert!(current_api_context_usage().is_none());
            let noted = note_api_context_usage(290_000, 1_000_000).expect("读数");
            assert_eq!(current_api_context_usage(), Some(noted));
            assert_eq!(noted.used_pct(), 29);
        });
    }

    #[test]
    fn a_windowless_response_keeps_the_previous_reading() {
        isolated(|| {
            note_api_context_usage(290_000, 1_000_000);
            assert!(note_api_context_usage(290_001, 0).is_none());
            assert_eq!(current_api_context_usage().map(|u| u.used_pct()), Some(29));
        });
    }
}
