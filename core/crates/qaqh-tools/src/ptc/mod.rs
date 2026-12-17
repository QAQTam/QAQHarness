pub mod bridge;
pub mod contract;
pub mod runner;
pub mod sandbox;
pub mod sdk;
pub mod strip;
pub mod tool;

use std::sync::Arc;

use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use tokio::sync::{mpsc, oneshot};

pub use bridge::{SubCallRecord, ToolHost};
pub use runner::{RunFailureKind, RunOptions, RunOutcome, RunReport, run_function_body};
pub use sandbox::{Sandbox, SandboxLimits};
pub use sdk::{PtcToolDecl, render_ptc_sdk_instructions};
pub use tool::{RunCodeArgs, RunCodeTool};

enum PtcCommand {
    Run {
        code: String,
        host: Arc<dyn ToolHost>,
        options: RunOptions,
        reply: oneshot::Sender<Result<RunReport, ToolFailure>>,
    },
    Reset {
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[derive(Clone)]
pub struct PtcEngine {
    tx: mpsc::UnboundedSender<PtcCommand>,
}

impl std::fmt::Debug for PtcEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtcEngine").finish()
    }
}

impl PtcEngine {
    pub fn spawn(limits: SandboxLimits) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<PtcCommand>();
        let _ = std::thread::Builder::new()
            .name("ptc-qjs-vm".to_string())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    let mut sandbox = Sandbox::new(&limits).await.ok();
                    let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    while let Some(cmd) = rx.recv().await {
                        match cmd {
                            PtcCommand::Run {
                                code,
                                host,
                                options,
                                reply,
                            } => {
                                let res = match sandbox.as_ref() {
                                    Some(sb) => {
                                        run_function_body(sb, host, &code, &options, Arc::clone(&epoch)).await
                                    }
                                    None => {
                                        sandbox = Sandbox::new(&limits).await.ok();
                                        match sandbox.as_ref() {
                                            Some(sb) => {
                                                run_function_body(sb, host, &code, &options, Arc::clone(&epoch)).await
                                            }
                                            None => Err(ToolFailure::new(
                                                ErrorStage::Sandbox,
                                                ToolErrorCode::sandbox_blocked(),
                                                ErrorDetail::SandboxBlocked {
                                                    reason: "failed to initialize rquickjs sandbox"
                                                        .to_string(),
                                                },
                                            )),
                                        }
                                    }
                                };
                                // ADR-0071: OOM may leave the runtime itself unreliable; rebuild it.
                                let is_oom = res.as_ref().is_ok_and(|r| {
                                    matches!(
                                        r.outcome,
                                        RunOutcome::Failed { kind: RunFailureKind::OutOfMemory, .. }
                                    )
                                });
                                if is_oom {
                                    sandbox = Sandbox::new(&limits).await.ok();
                                }
                                let _ = reply.send(res);
                            }
                            PtcCommand::Reset { reply } => {
                                let res = match sandbox.as_ref() {
                                    Some(sb) => sb.clear_state().await.map_err(|e| e.to_string()),
                                    None => Ok(()),
                                };
                                let _ = reply.send(res);
                            }
                        }
                    }
                });
            });
        Self { tx }
    }

    #[allow(clippy::result_large_err)]
    pub async fn run(
        &self,
        code: String,
        host: Arc<dyn ToolHost>,
        options: RunOptions,
    ) -> Result<RunReport, ToolFailure> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(PtcCommand::Run {
                code,
                host,
                options,
                reply: reply_tx,
            })
            .map_err(|_| {
                ToolFailure::new(
                    ErrorStage::Transport,
                    ToolErrorCode::io_fault(),
                    ErrorDetail::IoFault {
                        reason: "PTC VM thread is not running".to_string(),
                    },
                )
            })?;
        reply_rx.await.map_err(|_| {
            ToolFailure::new(
                ErrorStage::Transport,
                ToolErrorCode::io_fault(),
                ErrorDetail::IoFault {
                    reason: "PTC VM dropped response channel".to_string(),
                },
            )
        })?
    }

    pub async fn reset_state(&self) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(PtcCommand::Reset { reply: reply_tx })
            .map_err(|_| "PTC VM thread stopped".to_string())?;
        reply_rx
            .await
            .map_err(|_| "PTC VM dropped reset channel".to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    struct StubHost;

    impl ToolHost for StubHost {
        fn tool_names(&self) -> Vec<String> {
            vec!["echo".to_string(), "fail".to_string(), "slow_approval".to_string()]
        }

        fn call(
            &self,
            _call_id: &str,
            tool: &str,
            args: serde_json::Value,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>> {
            let tool = tool.to_string();
            Box::pin(async move {
                match tool.as_str() {
                    "echo" => Ok(serde_json::json!({ "ok": true, "echo": args })),
                    "fail" => Err(ToolFailure::new(
                        ErrorStage::Execution,
                        ToolErrorCode::text_mismatch(),
                        ErrorDetail::TextMismatch {
                            path: "demo.txt".to_string(),
                            reason: "anchor missing".to_string(),
                        },
                    )
                    .with_hint("re-read demo.txt")),
                    _ => Err(ToolFailure::new(
                        ErrorStage::Registry,
                        ToolErrorCode::field_violation(),
                        ErrorDetail::FieldViolation {
                            field: "tool".to_string(),
                            reason: "unknown".to_string(),
                        },
                    )),
                }
            })
        }
    }

    struct PausingHost {
        pause_depth: Arc<AtomicUsize>,
    }

    impl ToolHost for PausingHost {
        fn tool_names(&self) -> Vec<String> {
            vec!["approve".to_string()]
        }

        fn call(
            &self,
            _call_id: &str,
            _tool: &str,
            _args: serde_json::Value,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>> {
            let pause = Arc::clone(&self.pause_depth);
            Box::pin(async move {
                pause.fetch_add(1, Ordering::AcqRel);
                tokio::time::sleep(Duration::from_millis(220)).await;
                pause.fetch_sub(1, Ordering::AcqRel);
                Ok(serde_json::json!({ "approved": true }))
            })
        }
    }

    #[tokio::test]
    async fn ptc_engine_runs_ts_allsettled_state_and_hard_gates() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);

        let rep = engine
            .run(
                r#"
                interface Out { ok: string[]; errCode?: string }
                state.count = (state.count ?? 0) + 1;
                const settled = await Promise.allSettled([
                    tools.echo({ n: 1 }),
                    tools.fail({}),
                ]);
                const ok = settled
                    .filter((r) => r.status === "fulfilled")
                    .map((r: any) => r.value.echo.n);
                const err = settled.find((r) => r.status === "rejected") as any;
                const out: Out = { ok, errCode: err?.reason?.code };
                console.log("state.count=", state.count);
                return { out, count: state.count };
                "#
                .to_string(),
                Arc::clone(&host),
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: false,
                    parent_call_id: "t1".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("ptc run ok");
        assert!(matches!(rep.outcome, RunOutcome::Completed { .. }));
        assert_eq!(rep.subcalls.len(), 2);
        assert_eq!(rep.subcalls[0].call_id, "t1:ptc:1");
        assert!(rep.subcalls[0].ok);
        assert_eq!(rep.subcalls[1].call_id, "t1:ptc:2");
        assert!(!rep.subcalls[1].ok);
        assert_eq!(rep.subcalls[1].failure_code.as_deref(), Some("text_mismatch"));
        if let RunOutcome::Completed { value: Some(v), .. } = rep.outcome {
            assert_eq!(v["count"], serde_json::json!(1));
            assert_eq!(v["out"]["errCode"], serde_json::json!("text_mismatch"));
        } else {
            panic!("unexpected outcome");
        }

        let rep2 = engine
            .run(
                "state.count = (state.count ?? 0) + 1; return state.count;".to_string(),
                Arc::clone(&host),
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: false,
                    parent_call_id: "t2".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("turn 2 ok");
        assert!(matches!(
            rep2.outcome,
            RunOutcome::Completed {
                value: Some(serde_json::Value::Number(ref n)),
                state_reset: false
            } if n.as_u64() == Some(2)
        ));

        let oom = engine
            .run(
                r#"try { return "x".repeat(64 * 1024 * 1024); } catch (e) { return "caught"; }"#
                    .to_string(),
                Arc::clone(&host),
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: false,
                    parent_call_id: "t3".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("oom returns report");
        assert!(matches!(
            oom.outcome,
            RunOutcome::Failed {
                kind: RunFailureKind::OutOfMemory,
                state_reset: true,
                ..
            }
        ));

        let timeout_rep = engine
            .run(
                r#"try { while (true) {} } catch (e) { return "caught"; }"#.to_string(),
                Arc::clone(&host),
                RunOptions {
                    timeout: Duration::from_millis(250),
                    reset_state: false,
                    parent_call_id: "t4".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("timeout returns report");
        assert!(matches!(
            timeout_rep.outcome,
            RunOutcome::Failed {
                kind: RunFailureKind::Timeout,
                state_reset: true,
                ..
            }
        ));

        let env_rep = engine
            .run(
                r#"return [typeof process, typeof require, typeof fetch, typeof Bun, typeof Deno];"#
                    .to_string(),
                Arc::clone(&host),
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: false,
                    parent_call_id: "t5".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("env probe ok");
        assert!(matches!(
            env_rep.outcome,
            RunOutcome::Completed {
                value: Some(ref v),
                ..
            } if *v == serde_json::json!(["undefined", "undefined", "undefined", "undefined", "undefined"])
        ));
    }

    #[tokio::test]
    async fn approval_pause_freezes_watchdog_budget() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let pause_depth = Arc::new(AtomicUsize::new(0));
        let host: Arc<dyn ToolHost> = Arc::new(PausingHost {
            pause_depth: Arc::clone(&pause_depth),
        });
        let rep = engine
            .run(
                "return await tools.approve({});".to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_millis(100),
                    reset_state: true,
                    parent_call_id: "t-pause".to_string(),
                    pause_depth: Some(pause_depth),
                    cancel: Some(Arc::new(AtomicBool::new(false))),
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("approval pause must not trigger timeout");
        assert!(matches!(
            rep.outcome,
            RunOutcome::Completed {
                value: Some(ref v),
                ..
            } if v["approved"] == serde_json::json!(true)
        ));
    }

    #[tokio::test]
    async fn uncaught_tool_call_error_preserves_detail_and_hint() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let rep = engine
            .run(
                "await tools.fail({});".to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: true,
                    parent_call_id: "t-err".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("returns report");
        match rep.outcome {
            RunOutcome::Failed {
                kind: RunFailureKind::ToolErrorUnhandled,
                message,
                tool_error: Some(te),
                state_reset: false,
            } => {
                assert!(message.contains("anchor missing"), "{message}");
                assert!(message.contains("re-read demo.txt"), "{message}");
                assert_eq!(te.tool.as_deref(), Some("fail"));
                assert_eq!(te.code.as_deref(), Some("text_mismatch"));
                assert_eq!(te.hint.as_deref(), Some("re-read demo.txt"));
                let detail = te.detail.expect("detail json must be preserved");
                assert_eq!(detail["path"], serde_json::json!("demo.txt"));
                assert_eq!(detail["reason"], serde_json::json!("anchor missing"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(rep.subcalls.len(), 1);
        assert!(
            rep.subcalls[0]
                .failure_summary
                .as_deref()
                .is_some_and(|s| s.contains("anchor missing"))
        );
    }

    #[tokio::test]
    async fn subcall_limit_aborts_infinite_tool_loop_even_with_try_catch() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let rep = engine
            .run(
                "while (true) { try { await tools.echo({ n: 1 }); } catch (e) {} }".to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: true,
                    parent_call_id: "t-lim".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: Some(3),
                    run_abort: None,
                },
            )
            .await
            .expect("returns report");
        assert!(matches!(
            rep.outcome,
            RunOutcome::Failed {
                kind: RunFailureKind::SubcallLimitExceeded,
                state_reset: true,
                ..
            }
        ));
        assert_eq!(rep.subcalls.len(), 3);
    }

    #[tokio::test]
    async fn console_overflow_truncates_without_aborting_execution() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let rep = engine
            .run(
                "for (let i = 0; i < 400; i++) { console.log('x'.repeat(200)); } return 'done';"
                    .to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: true,
                    parent_call_id: "t-con".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("returns report");
        assert!(rep.console_truncated, "overflow must set console_truncated");
        assert!(matches!(
            rep.outcome,
            RunOutcome::Completed {
                value: Some(ref v),
                state_reset: false
            } if *v == serde_json::json!("done")
        ));
    }

    #[tokio::test]
    async fn tools_object_has_null_prototype_and_rejects_non_object_args() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let rep = engine
            .run(
                r#"
                const protoIsNull = Object.getPrototypeOf(tools) === null;
                try {
                    await tools.echo("not-an-object" as any);
                    return { protoIsNull, rejected: false };
                } catch (e: any) {
                    return {
                        protoIsNull,
                        rejected: true,
                        stage: e.stage,
                        code: e.code,
                        reason: e.detail?.reason,
                    };
                }
                "#
                .to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_secs(5),
                    reset_state: true,
                    parent_call_id: "t-args".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("returns report");
        match rep.outcome {
            RunOutcome::Completed { value: Some(v), .. } => {
                assert_eq!(v["protoIsNull"], serde_json::json!(true));
                assert_eq!(v["rejected"], serde_json::json!(true));
                assert_eq!(v["stage"], serde_json::json!("ArgsDecode"));
                assert_eq!(v["code"], serde_json::json!("field_violation"));
                assert!(
                    v["reason"]
                        .as_str()
                        .is_some_and(|s| s.contains("JSON object")),
                    "{v}"
                );
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    struct HangingHost {
        gate: Arc<tokio::sync::Notify>,
    }

    impl ToolHost for HangingHost {
        fn tool_names(&self) -> Vec<String> {
            vec!["hang".to_string()]
        }

        fn call(
            &self,
            _call_id: &str,
            tool: &str,
            _args: serde_json::Value,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>> {
            let gate = Arc::clone(&self.gate);
            let tool = tool.to_string();
            Box::pin(async move {
                gate.notified().await;
                Ok(serde_json::json!({ "tool": tool }))
            })
        }
    }

    #[tokio::test]
    async fn timeout_sets_run_abort_and_epoch_discards_stale_result() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        let run_abort = Arc::new(AtomicBool::new(false));
        let retained_abort = Arc::clone(&run_abort);
        let host: Arc<dyn ToolHost> = Arc::new(HangingHost {
            gate: Arc::clone(&gate),
        });

        let rep = engine
            .run(
                "state.marker = 1; await tools.hang({}); return 'unreachable';".to_string(),
                host,
                RunOptions {
                    timeout: Duration::from_millis(150),
                    reset_state: false,
                    parent_call_id: "t-abort".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: Some(run_abort),
                },
            )
            .await
            .expect("returns report");
        assert!(
            matches!(
                &rep.outcome,
                RunOutcome::Failed { kind: RunFailureKind::Timeout, .. }
            ),
            "expected Timeout, got {:?}",
            rep.outcome
        );
        assert!(
            retained_abort.load(Ordering::Acquire),
            "run_abort must be set on timeout"
        );
        gate.notify_waiters();
        // A follow-up run with reset=true must see a clean state: the timed-out
        // run never wrote `marker`, and the epoch was advanced past it.
        let rep2 = engine
            .run(
                "return state.marker ?? 0;".to_string(),
                Arc::new(StubHost),
                RunOptions {
                    timeout: Duration::from_secs(2),
                    reset_state: true,
                    parent_call_id: "t-after-abort".to_string(),
                    pause_depth: None,
                    cancel: None,
                    max_subcalls: None,
                    run_abort: None,
                },
            )
            .await
            .expect("follow-up run ok");
        assert!(
            matches!(
                &rep2.outcome,
                RunOutcome::Completed {
                    value: Some(v),
                    ..
                } if *v == serde_json::json!(0)
            ),
            "stale state must not leak: {:?}",
            rep2.outcome
        );
    }

    #[tokio::test]
    async fn js_exception_keeps_state_and_reports_dirty_keys() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let options = || RunOptions {
            timeout: Duration::from_secs(2),
            reset_state: false,
            parent_call_id: "t-keep".to_string(),
            pause_depth: None,
            cancel: None,
            max_subcalls: None,
            run_abort: None,
        };
        engine
            .run(
                "state.a = 1; state.b = 2;".to_string(),
                Arc::clone(&host),
                options(),
            )
            .await
            .expect("seed ok");
        let rep = engine
            .run(
                "state.a = 9; throw new Error('boom');".to_string(),
                Arc::clone(&host),
                options(),
            )
            .await
            .expect("report returned");
        assert!(matches!(
            rep.outcome,
            RunOutcome::Failed {
                kind: RunFailureKind::JsException,
                state_reset: false,
                ..
            }
        ));
        assert_eq!(rep.state_dirty_keys, vec!["a".to_string()]);
        let rep2 = engine
            .run(
                "return { a: state.a, b: state.b };".to_string(),
                host,
                options(),
            )
            .await
            .expect("follow-up ok");
        assert!(
            matches!(
                &rep2.outcome,
                RunOutcome::Completed { value: Some(v), .. }
                    if v["a"] == serde_json::json!(9) && v["b"] == serde_json::json!(2)
            ),
            "state must survive JS exception: {:?}",
            rep2.outcome
        );
    }

    #[tokio::test]
    async fn syntax_error_does_not_reset_state() {
        let engine = PtcEngine::spawn(SandboxLimits::default());
        let host: Arc<dyn ToolHost> = Arc::new(StubHost);
        let options = || RunOptions {
            timeout: Duration::from_secs(2),
            reset_state: false,
            parent_call_id: "t-syntax".to_string(),
            pause_depth: None,
            cancel: None,
            max_subcalls: None,
            run_abort: None,
        };

        let rep1 = engine
            .run(
                "state.count = 7; return state.count;".to_string(),
                Arc::clone(&host),
                options(),
            )
            .await
            .expect("run 1 ok");
        assert!(matches!(
            rep1.outcome,
            RunOutcome::Completed {
                state_reset: false,
                ..
            }
        ));

        let syntax_failure = engine
            .run(
                "state.count = 8; const broken = {;".to_string(),
                Arc::clone(&host),
                options(),
            )
            .await
            .expect_err("syntax error is rejected before execution");
        assert_eq!(syntax_failure.stage, qaqh_tool_core::v2::ErrorStage::ArgsDecode);

        let rep3 = engine
            .run(
                "return state.count;".to_string(),
                host,
                options(),
            )
            .await
            .expect("run 3 ok");
        assert!(
            matches!(
                &rep3.outcome,
                RunOutcome::Completed {
                    value: Some(v),
                    state_reset: false,
                } if *v == serde_json::json!(7)
            ),
            "syntax error must not touch state: {:?}",
            rep3.outcome
        );
    }
}
