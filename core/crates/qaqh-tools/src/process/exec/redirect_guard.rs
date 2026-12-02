
use std::sync::atomic::{AtomicUsize, Ordering};

static REDIRECT_TURNS: AtomicUsize = AtomicUsize::new(0);

pub fn redirect_turns_in_flight() -> usize {
    REDIRECT_TURNS.load(Ordering::Acquire)
}

pub struct RedirectTurnGuard {
    _private: (),
}

impl RedirectTurnGuard {
    pub fn acquire() -> Self {
        REDIRECT_TURNS.fetch_add(1, Ordering::AcqRel);
        RedirectTurnGuard { _private: () }
    }
}

impl Drop for RedirectTurnGuard {
    fn drop(&mut self) {
        let before = REDIRECT_TURNS.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(before > 0, "redirect turn guard underflow");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_counts_are_balanced() {
        let base = redirect_turns_in_flight();
        {
            let _g1 = RedirectTurnGuard::acquire();
            assert_eq!(redirect_turns_in_flight(), base + 1);
            {
                let _g2 = RedirectTurnGuard::acquire();
                assert_eq!(redirect_turns_in_flight(), base + 2);
            }
            assert_eq!(redirect_turns_in_flight(), base + 1);
        }
        assert_eq!(redirect_turns_in_flight(), base);
    }
}
