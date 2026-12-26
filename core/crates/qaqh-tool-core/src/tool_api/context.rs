
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use super::official_web::OfficialWebBackend;
use crate::permission::PermissionLevel;
pub use qaqh_config_schema::policy::SandboxSpec;
use crate::{ExecSessionId, ToolCallOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SandboxMode {

    #[default]
    Main,

    AutonomousSandbox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallSource {

    Model,

    User,

    Agent {

        parent_call_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ExecCommandRequest {
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
    pub tty: bool,
    pub yield_time_ms: u32,
    pub timeout_ms: Option<u64>,
    pub max_output_chars: u32,
    pub sandbox_spec: Option<SandboxSpec>,
}

#[derive(Debug, Clone)]
pub struct WriteStdinRequest {
    pub exec_session_id: ExecSessionId,
    pub chars: String,
    pub yield_time_ms: u32,
    pub max_output_chars: u32,
}

#[derive(Debug, Clone)]
pub struct ExecCommandResult {
    pub outcome: ToolCallOutcome,
    pub exec_session_id: Option<ExecSessionId>,
    pub output: String,
    pub output_truncated: bool,
    pub omitted_bytes: u64,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub input_bytes_written: Option<usize>,

    pub resource_oom: Option<ResourceOomFact>,

    pub log_path: Option<String>,
}

/// 资源护栏 OOM 纯值事实（跨 crate 透传的单源形状；源自
/// `qaqh-tools::process` 层 3 归因，物理无内部原因链）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct ResourceOomFact {
    /// scope unit 名 / job 标识 / `"process"`。
    pub scope: String,
    /// 峰值 RSS（kernel ≥ 5.19 memory.peak 或会话自跟踪）。
    pub peak_rss_bytes: Option<u64>,
    /// 降级建议（模型面可见的 recovery_hint）。
    pub recovery_hint: String,
}

pub trait ExecSessionHost: std::fmt::Debug + Send + Sync {
    fn exec_command(
        &self,
        context: &ToolCallContext,
        request: ExecCommandRequest,
    ) -> Result<ExecCommandResult, super::error::ToolError>;

    fn write_stdin(
        &self,
        context: &ToolCallContext,
        request: WriteStdinRequest,
    ) -> Result<ExecCommandResult, super::error::ToolError>;
}

#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    inner: Arc<TokenState>,
}

#[derive(Debug, Default)]
struct TokenState {

    flag: Arc<AtomicBool>,

    waiters: Mutex<Vec<Waker>>,
}

impl CancellationToken {

    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.flag.store(true, Ordering::SeqCst);
        let pending = std::mem::take(&mut *self.lock_waiters());
        for waker in pending {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::SeqCst)
    }

    pub fn shared_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.inner.flag)
    }

    pub fn cancelled(&self) -> Cancelled<'_> {
        Cancelled { token: self }
    }

    fn lock_waiters(&self) -> std::sync::MutexGuard<'_, Vec<Waker>> {
        self.inner
            .waiters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Debug)]
pub struct Cancelled<'a> {
    token: &'a CancellationToken,
}

impl std::future::Future for Cancelled<'_> {
    type Output = ();

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        if self.token.is_cancelled() {
            return Poll::Ready(());
        }
        let mut waiters = self.token.lock_waiters();

        if self.token.is_cancelled() {
            return Poll::Ready(());
        }
        if !waiters.iter().any(|waker| waker.will_wake(cx.waker())) {
            waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

#[derive(Debug, Clone)]
pub struct ToolCallContext {

    pub call_id: String,

    pub session_id: String,

    pub workspace_root: PathBuf,

    pub permission_level: PermissionLevel,

    pub sandbox: SandboxMode,

    pub sandbox_spec: SandboxSpec,

    pub exec_default_shell: Option<String>,

    pub exec_max_output_chars: Option<u32>,

    pub timeout: Duration,

    pub cancellation: CancellationToken,

    pub exec_progress: Option<crate::ExecProgressSender>,

    pub exec_host: Option<Arc<dyn ExecSessionHost>>,

    pub official_web: Option<OfficialWebBackend>,

    pub source: ToolCallSource,
}

impl ToolCallContext {

    pub fn sandbox_spec(&self) -> &SandboxSpec {
        &self.sandbox_spec
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_token_roundtrip() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        let cloned = token.clone();
        token.cancel();
        assert!(cloned.is_cancelled(), "克隆句柄共享同一信号");
    }

    #[test]
    fn context_is_constructible_with_explicit_fields() {
        let ctx = ToolCallContext {
            call_id: "call_1".to_owned(),
            session_id: "d9a1a320".to_owned(),
            workspace_root: PathBuf::from("/tmp/ws"),
            permission_level: PermissionLevel::ReadOnly,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::workspace_write(PathBuf::from("/tmp/ws")),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        };
        assert_eq!(ctx.source, ToolCallSource::Model);
        assert_eq!(
            ctx.sandbox_spec().writable_roots,
            vec![PathBuf::from("/tmp/ws")]
        );
    }

    #[test]
    fn explicit_sandbox_spec_is_not_derived_from_workspace_root() {
        let ctx = ToolCallContext {
            call_id: "call_1".to_owned(),
            session_id: "d9a1a320".to_owned(),
            workspace_root: PathBuf::from("/tmp/ws"),
            permission_level: PermissionLevel::ReadOnly,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        };

        assert!(!ctx.sandbox_spec().enabled);
        assert!(ctx.sandbox_spec().writable_roots.is_empty());
    }

    struct ParkWaker(std::thread::Thread);

    impl std::task::Wake for ParkWaker {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }

        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }

    #[test]
    fn cancel_wakes_registered_waiter_without_polling() {
        let token = CancellationToken::new();
        let waiting = {
            let token = token.clone();
            std::thread::spawn(move || {
                let mut future = std::pin::pin!(token.cancelled());
                let waker = std::task::Waker::from(std::sync::Arc::new(ParkWaker(
                    std::thread::current(),
                )));
                let mut cx = std::task::Context::from_waker(&waker);
                loop {
                    if std::future::Future::poll(future.as_mut(), &mut cx).is_ready() {
                        break std::time::Instant::now();
                    }

                    std::thread::park();
                }
            })
        };

        std::thread::sleep(std::time::Duration::from_millis(200));
        let cancelled_at = std::time::Instant::now();
        token.cancel();
        let ready_at = waiting.join().expect("waiter thread joined");
        let latency = ready_at.saturating_duration_since(cancelled_at);
        assert!(
            latency < std::time::Duration::from_millis(50),
            "取消唤醒延迟 {latency:?} 达到旧实现的轮询步长量级（250ms）"
        );

        let already = std::pin::pin!(token.cancelled())
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(already.is_ready(), "已取消后不得再挂起等待者");
    }
}
