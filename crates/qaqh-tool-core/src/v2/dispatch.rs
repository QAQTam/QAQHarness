//! 确定性波次并发调度器 [`ToolDispatcher`]（ADR-0049 §决策六·10）。
//!
//! 取代 v1 `prepare_req` / `finalize_req` 的批次编排：
//! - 按模型声明序切分波次：相邻 `Parallel` 只读合并并发（单条失败不中断
//!   同波只读）；写工具与 `Opaque`/`Exclusive` 按声明序收敛（`Opaque` 独占）；
//! - **写/独占失败短路**：一旦某次写或独占调用失败/拒批/取消，排在其后的
//!   写与 `Opaque` 工具立即短路返回 `Scheduler / skipped_after_prior_failure`
//!   （携带肇因 `call_id`），只读调用继续独立完成；
//! - 取消令牌统一 [`CancellationToken`]：已取消后未开始的调用立即
//!   `Cancelled`，在飞调用由工具实现自行响应共享令牌。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::artifact::ToolArtifact;
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use super::spec::ErasedAsyncTool;
use crate::tool_api::{Concurrency, CancellationToken, ToolCallContext};
use crate::ToolRisk;

/// 一个待调度调用（声明序；工具引用由冻结面解析后带入）。
pub struct DispatchCall {
    pub call_id: String,
    pub tool: Arc<ErasedAsyncTool>,
    pub args: Value,
}

/// 单调用终态（输出顺序与声明序严格一致）。
pub struct DispatchOutcome {
    pub call_id: String,
    pub result: Result<ToolArtifact, ToolFailure>,
}

fn cancelled_failure() -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Cancelled,
        ToolErrorCode::cancelled(),
        ErrorDetail::PolicyDenied {
            reason: "cancelled before start".to_string(),
        },
    )
}

fn skipped_failure(cause_call_id: String) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Scheduler,
        ToolErrorCode::skipped_after_prior_failure(),
        ErrorDetail::SkippedAfterFailure { cause_call_id },
    )
    .with_hint(
        "an earlier write/exclusive call in this batch failed; fix or drop it \
         before retrying these",
    )
}

/// 确定性波次调度器（无状态；批次内自我封闭）。
pub struct ToolDispatcher;

impl ToolDispatcher {
    /// 解码（同步边界）后等待执行；解码失败即 `ArgsDecode` 失败终态。
    async fn run_call(
        tool: &ErasedAsyncTool,
        ctx: ToolCallContext,
        args: Value,
    ) -> Result<ToolArtifact, ToolFailure> {
        let future = tool.run(Arc::new(ctx), &args)?;
        future.await
    }

    /// 按声明序执行一批调用。
    ///
    /// `ctx_base` 提供会话/工作区/权限上下文：逐调用克隆并覆写 `call_id`，
    /// `cancellation` 统一替换为共享令牌。
    pub async fn dispatch(
        calls: Vec<DispatchCall>,
        ctx_base: ToolCallContext,
        cancel: CancellationToken,
    ) -> Vec<DispatchOutcome> {
        let mut outcomes: Vec<DispatchOutcome> = Vec::with_capacity(calls.len());
        let mut skip_cause: Option<String> = None;
        let mut iter = calls.into_iter().peekable();

        while let Some(call) = iter.next() {
            // 已取消：本调用与其后全部调用立即 Cancelled（未开始 = 无副作用）。
            if cancel.is_cancelled() {
                outcomes.push(DispatchOutcome {
                    call_id: call.call_id,
                    result: Err(cancelled_failure()),
                });
                for rest in iter {
                    outcomes.push(DispatchOutcome {
                        call_id: rest.call_id,
                        result: Err(cancelled_failure()),
                    });
                }
                break;
            }

            let scope = call.tool.resources(&call.args);
            let caps = call.tool.spec().capabilities.concurrency;
            let risk = call.tool.spec().risk.clone();
            let writeish = scope.requires_exclusive()
                || caps == Concurrency::Exclusive
                || risk != ToolRisk::ReadOnly;
            let parallelizable =
                !scope.requires_exclusive() && caps == Concurrency::Parallel;

            if parallelizable {
                // ── 波次：相邻 Parallel 只读合并并发 ──
                let mut wave = vec![call];
                while let Some(next) = iter.peek() {
                    let next_scope = next.tool.resources(&next.args);
                    let parallel = !next_scope.requires_exclusive()
                        && next.tool.spec().capabilities.concurrency
                            == Concurrency::Parallel;
                    if !parallel {
                        break;
                    }
                    wave.push(iter.next().expect("peeked element must exist"));
                }
                let wave_len = wave.len();
                // 声明序先记录（成员随后 move 进 spawn，产物按此序回填）。
                let wave_ids: Vec<String> =
                    wave.iter().map(|member| member.call_id.clone()).collect();
                let mut set = tokio::task::JoinSet::new();
                for member in wave {
                    let ctx = Self::context_for(&ctx_base, &member.call_id, &cancel);
                    set.spawn(async move {
                        let result = Self::run_call(&member.tool, ctx, member.args).await;
                        (member.call_id, result)
                    });
                }
                let mut results: HashMap<String, Result<ToolArtifact, ToolFailure>> =
                    HashMap::with_capacity(wave_len);
                while let Some(joined) = set.join_next().await {
                    match joined {
                        Ok((call_id, result)) => {
                            results.insert(call_id, result);
                        }
                        Err(join_error) => {
                            // spawn panic/abort：按 Execution 失败收口，不静默。
                            results.insert(
                                String::new(),
                                Err(ToolFailure::new(
                                    ErrorStage::Execution,
                                    ToolErrorCode::io_fault(),
                                    ErrorDetail::IoFault {
                                        reason: format!(
                                            "parallel member join failed: {join_error}"
                                        ),
                                    },
                                )),
                            );
                        }
                    }
                }
                for id in &wave_ids {
                    if let Some(result) = results.remove(id) {
                        outcomes.push(DispatchOutcome {
                            call_id: id.clone(),
                            result,
                        });
                    }
                }
                // join panic 的孤儿结果（无 id 可归位）按字典序补尾——仅命中
                // 调度器自身 bug，正常路径不可达。
                let mut orphans: Vec<(String, Result<ToolArtifact, ToolFailure>)> =
                    results.into_iter().collect();
                orphans.sort_by(|a, b| a.0.cmp(&b.0));
                for (id, result) in orphans {
                    outcomes.push(DispatchOutcome { call_id: id, result });
                }
            } else {
                // ── 串行收敛：写 / Exclusive / Opaque ──
                if let Some(cause) = &skip_cause
                    && writeish
                {
                    outcomes.push(DispatchOutcome {
                        call_id: call.call_id,
                        result: Err(skipped_failure(cause.clone())),
                    });
                    continue;
                }
                let ctx = Self::context_for(&ctx_base, &call.call_id, &cancel);
                let result = Self::run_call(&call.tool, ctx, call.args).await;
                if let Err(failure) = &result
                    && writeish
                {
                    skip_cause = Some(call.call_id.clone());
                    let _ = failure;
                }
                outcomes.push(DispatchOutcome {
                    call_id: call.call_id,
                    result,
                });
            }
        }
        outcomes
    }

    fn context_for(
        ctx_base: &ToolCallContext,
        call_id: &str,
        cancel: &CancellationToken,
    ) -> ToolCallContext {
        let mut ctx = ctx_base.clone();
        ctx.call_id = call_id.to_string();
        ctx.cancellation = cancel.clone();
        ctx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use super::super::scope::{OpaqueBoundary, ResourceAccess, ResourceScope};
    use super::super::spec::{AsyncTool, BoxToolFuture, ToolDomain, ToolSpec};

    /// 波次调度测试桩：可声明 scope/并发/风险/行为。
    struct WaveStub {
        name: &'static str,
        scope: ResourceScope,
        concurrency: Concurrency,
        risk: ToolRisk,
        behavior: Behavior,
    }

    enum Behavior {
        Ok(&'static str),
        Fail(ErrorDetail, ErrorStage),
        SleepThen(Duration, &'static str),
    }

    impl WaveStub {
        fn erased(self) -> Arc<ErasedAsyncTool> {
            Arc::new(ErasedAsyncTool::erase(self))
        }
    }

    impl AsyncTool for WaveStub {
        type Args = serde_json::Value;

        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: crate::tool_api::ToolName::new(self.name).expect("valid stub name"),
                domain: ToolDomain::ControlPlane,
                description: format!("wave stub {}", self.name),
                routing_hint: None,
                category: crate::permission::ToolCategory::Read,
                risk: self.risk.clone(),
                capabilities: {
                    let mut caps = crate::tool_api::ToolCapabilities::default();
                    caps.concurrency = self.concurrency;
                    caps
                },
                output_budget: crate::tool_api::OutputBudget::default(),
                default_timeout: Duration::from_secs(10),
            }
        }

        fn resources(&self, _args: &Self::Args) -> ResourceScope {
            self.scope.clone()
        }

        fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
            match &self.behavior {
                Behavior::Ok(message) => {
                    let message = message.to_string();
                    Box::pin(async move { Ok(ack(message)) })
                }
                Behavior::Fail(detail, stage) => {
                    let failure = stub_failure(detail.clone(), *stage);
                    Box::pin(async move { Err(failure) })
                }
                Behavior::SleepThen(duration, message) => {
                    let duration = *duration;
                    let message = message.to_string();
                    Box::pin(async move {
                        tokio::time::sleep(duration).await;
                        Ok(ack(message))
                    })
                }
            }
        }
    }

    fn ack(message: String) -> ToolArtifact {
        ToolArtifact::ControlAck {
            tool: "wave_stub".to_string(),
            message,
        }
    }

    fn stub_failure(detail: ErrorDetail, stage: ErrorStage) -> ToolFailure {
        let code = match &detail {
            ErrorDetail::ResourceMissing { .. } => ToolErrorCode::resource_missing(),
            ErrorDetail::TextMismatch { .. } => ToolErrorCode::text_mismatch(),
            _ => ToolErrorCode::io_fault(),
        };
        ToolFailure::new(stage, code, detail)
    }

    fn call(id: &str, tool: Arc<ErasedAsyncTool>) -> DispatchCall {
        DispatchCall {
            call_id: id.to_string(),
            tool,
            args: serde_json::json!({}),
        }
    }

    fn read_parallel(name: &'static str, behavior: Behavior) -> DispatchCall {
        call(
            name,
            WaveStub {
                name,
                scope: ResourceScope::None,
                concurrency: Concurrency::Parallel,
                risk: ToolRisk::ReadOnly,
                behavior,
            }
            .erased(),
        )
    }

    fn write_serial(name: &'static str, behavior: Behavior) -> DispatchCall {
        call(
            name,
            WaveStub {
                name,
                scope: ResourceScope::Declared(vec![ResourceAccess::WritePath {
                    path: format!("{name}.txt"),
                }]),
                concurrency: Concurrency::Serial,
                risk: ToolRisk::Write,
                behavior,
            }
            .erased(),
        )
    }

    fn stub_context() -> ToolCallContext {
        crate::v2::tests::stub_context()
    }

    /// 红→绿反证 ①：同批 4 个 Parallel 只读（各 sleep 100ms）总耗时显著 < 250ms。
    #[tokio::test]
    async fn four_parallel_reads_run_truly_concurrently() {
        let tools: Vec<DispatchCall> = (0..4)
            .map(|index| {
                read_parallel(
                    match index {
                        0 => "r0",
                        1 => "r1",
                        2 => "r2",
                        _ => "r3",
                    },
                    Behavior::SleepThen(Duration::from_millis(100), "done"),
                )
            })
            .collect();
        let started = Instant::now();
        let outcomes = ToolDispatcher::dispatch(tools, stub_context(), CancellationToken::new()).await;
        let elapsed = started.elapsed();
        assert_eq!(outcomes.len(), 4);
        for outcome in &outcomes {
            assert!(outcome.result.is_ok(), "{:?} failed", outcome.call_id);
        }
        assert!(
            elapsed < Duration::from_millis(250),
            "4x100ms parallel reads must finish well under 250ms, took {elapsed:?}"
        );
    }

    /// 红→绿反证 ②：计划链 [read(ok), read(missing), edit(bad_match), edit(b),
    /// exec] —— 两条 read 独立完成；edit(bad_match) 报精确 TextMismatch；
    /// 后续 edit(b) 与 exec 全部短路并携带肇因 call_id。
    #[tokio::test]
    async fn write_failure_short_circuits_later_writes_and_opaque() {
        let calls = vec![
            read_parallel("read_ok", Behavior::Ok("ok")),
            read_parallel(
                "read_missing",
                Behavior::Fail(
                    ErrorDetail::ResourceMissing {
                        path: "missing.txt".to_string(),
                    },
                    ErrorStage::Execution,
                ),
            ),
            write_serial(
                "edit_bad",
                Behavior::Fail(
                    ErrorDetail::TextMismatch {
                        path: "a.txt".to_string(),
                        reason: "no match".to_string(),
                    },
                    ErrorStage::Execution,
                ),
            ),
            write_serial("edit_b", Behavior::Ok("ok")),
            call(
                "exec",
                WaveStub {
                    name: "exec",
                    scope: ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                        workdir: "/tmp".to_string(),
                    }),
                    concurrency: Concurrency::Exclusive,
                    risk: ToolRisk::Destructive,
                    behavior: Behavior::Ok("ok"),
                }
                .erased(),
            ),
        ];
        let outcomes = ToolDispatcher::dispatch(calls, stub_context(), CancellationToken::new()).await;
        assert_eq!(outcomes.len(), 5);

        // 输出保持声明序。
        let ids: Vec<&str> = outcomes.iter().map(|o| o.call_id.as_str()).collect();
        assert_eq!(ids, ["read_ok", "read_missing", "edit_bad", "edit_b", "exec"]);

        // 两条 read 均独立完成（read_missing 失败不短路 read_ok）。
        assert!(outcomes[0].result.is_ok(), "read_ok must succeed");
        match &outcomes[1].result {
            Err(failure) => assert!(matches!(
                failure.detail,
                ErrorDetail::ResourceMissing { .. }
            )),
            Ok(_) => panic!("read_missing must fail"),
        }
        // edit_bad 报精确 TextMismatch（它是肇因，正常执行）。
        match &outcomes[2].result {
            Err(failure) => assert!(matches!(
                failure.detail,
                ErrorDetail::TextMismatch { .. }
            )),
            Ok(_) => panic!("edit_bad must fail with TextMismatch"),
        }
        // 后续写与 Opaque 全部短路，携带 edit_bad 的 call_id。
        for outcome in &outcomes[3..] {
            match &outcome.result {
                Err(failure) => {
                    assert_eq!(failure.stage, ErrorStage::Scheduler);
                    assert_eq!(failure.code.as_str(), "skipped_after_prior_failure");
                    let ErrorDetail::SkippedAfterFailure { cause_call_id } = &failure.detail
                    else {
                        panic!("SkippedAfterFailure expected");
                    };
                    assert_eq!(cause_call_id, "edit_bad");
                }
                Ok(_) => panic!("{} must be skipped", outcome.call_id),
            }
        }
    }

    /// 取消令牌预取消：全部未开始调用立即 Cancelled。
    #[tokio::test]
    async fn cancelled_token_cancels_every_pending_call() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let calls = vec![
            read_parallel("r0", Behavior::Ok("ok")),
            write_serial("w0", Behavior::Ok("ok")),
        ];
        let outcomes = ToolDispatcher::dispatch(calls, stub_context(), cancel).await;
        assert_eq!(outcomes.len(), 2);
        for outcome in &outcomes {
            match &outcome.result {
                Err(failure) => assert_eq!(failure.stage, ErrorStage::Cancelled),
                Ok(_) => panic!("{} must be cancelled", outcome.call_id),
            }
        }
    }

    /// 只读失败绝不触发短路（即使同批有后续写）。
    #[tokio::test]
    async fn read_only_failure_does_not_short_circuit_writes() {
        let calls = vec![
            read_parallel(
                "r_fail",
                Behavior::Fail(
                    ErrorDetail::ResourceMissing {
                        path: "x".to_string(),
                    },
                    ErrorStage::Execution,
                ),
            ),
            write_serial("w_ok", Behavior::Ok("ok")),
        ];
        let outcomes = ToolDispatcher::dispatch(calls, stub_context(), CancellationToken::new()).await;
        assert!(outcomes[0].result.is_err());
        assert!(outcomes[1].result.is_ok(), "write after read failure must run");
    }
}
