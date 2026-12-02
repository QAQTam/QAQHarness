
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Concurrency {

    Parallel,

    #[default]
    Serial,

    Exclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCapabilities {

    pub concurrency: Concurrency,

    pub streaming: bool,

    pub cancel_grace: Duration,

    pub idempotent: bool,

    pub workspace_bound: bool,

    pub interactive: bool,

    pub image_output: bool,
}

impl Default for ToolCapabilities {
    fn default() -> Self {
        Self {
            concurrency: Concurrency::Serial,
            streaming: false,
            cancel_grace: Duration::from_secs(5),
            idempotent: false,
            workspace_bound: true,
            interactive: false,
            image_output: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_conservative() {
        let caps = ToolCapabilities::default();
        assert_eq!(
            caps.concurrency,
            Concurrency::Serial,
            "默认串行（迁移保守档）"
        );
        assert!(!caps.streaming);
        assert_eq!(
            caps.cancel_grace,
            Duration::from_secs(5),
            "5s 兜底（补充稿 Q7）"
        );
        assert!(!caps.idempotent);
        assert!(caps.workspace_bound);
        assert!(!caps.interactive);
    }

    #[test]
    fn concurrency_default_is_serial() {
        assert_eq!(Concurrency::default(), Concurrency::Serial);
    }
}
