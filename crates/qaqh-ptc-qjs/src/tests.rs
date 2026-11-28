//! 红→绿反证单测（P4-C 验收）。
//!
//! 每条测试注释里标注「红场景」＝守卫缺失时会观察到的失败形态；
//! 当前代码为绿（守卫在场）。全部经由公开 API 断言，不偷窥私有状态。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value as Json};
use tokio::runtime::Runtime;

use crate::bridge::{SubCallRecord, ToolHost};
use crate::runner::{run_function_body, RunFailureKind, RunOptions, RunOutcome};
use crate::sandbox::{Sandbox, SandboxLimits};
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

// ─────────────────────────────────────────────────────────────────────────────
// 测试桩宿主：读工具恒成功；edit 工具按路径投递精确 ToolFailure。
// ─────────────────────────────────────────────────────────────────────────────

struct StubHost;

impl ToolHost for StubHost {
    fn tool_names(&self) -> Vec<String> {
        vec!["read".to_string(), "edit".to_string()]
    }

    fn call(
        &self,
        _call_id: &str,
        tool: &str,
        args: Json,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Json, ToolFailure>> + Send>,
    > {
        let tool = tool.to_string();
        Box::pin(async move {
            match tool.as_str() {
                "read" => Ok(json!({ "path": args.get("path").cloned().unwrap_or(Json::Null) })),
                "edit" => {
                    let path =
                        args.get("path").and_then(Json::as_str).unwrap_or("?").to_string();
                    Err(ToolFailure::new(
                        ErrorStage::Execution,
                        ToolErrorCode::text_mismatch(),
                        ErrorDetail::TextMismatch {
                            path: path.clone(),
                            reason: "old_string anchor not found".to_string(),
                        },
                    )
                    .with_hint("Re-read the file and retry with a fresh anchor."))
                }
                other => Err(ToolFailure::new(
                    ErrorStage::Registry,
                    ToolErrorCode::resource_missing(),
                    ErrorDetail::ResourceMissing { path: format!("tool:{other}") },
                )),
            }
        })
    }
}

fn stub_host() -> Arc<dyn ToolHost> {
    Arc::new(StubHost)
}

/// 单线程 Tokio runtime（VM 线程 + 主池共用；工具桩为即时 future）。
fn test_runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime")
}

fn default_options(parent: &str) -> RunOptions {
    RunOptions {
        timeout: Duration::from_secs(10),
        reset_state: false,
        parent_call_id: parent.to_string(),
    }
}

async fn fresh_sandbox() -> Sandbox {
    Sandbox::new(&SandboxLimits::default()).await.expect("sandbox")
}

// ─────────────────────────────────────────────────────────────────────────────
// 反证 ①：TS 语法错行号还原（strip.rs 内含同步版；这里走 run_function_body
// 全链路，确认模型面拿到的是用户坐标）。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn syntax_error_maps_to_argsdecode_with_user_line() {
    let user_code = "let a: number = 1;\nconst s: string = \"ok\";\nconst broken = {;\n";
    let failure = crate::strip_function_body_ts(user_code)
        .map(|_| ())
        .expect_err("syntax error must fail");
    let tool_failure = failure.into_tool_failure();
    assert_eq!(tool_failure.stage, ErrorStage::ArgsDecode);
    assert_eq!(tool_failure.code.as_str(), "field_violation");
    let model_text = format!("{:?}", tool_failure.detail);
    assert!(model_text.contains("line 3"), "user line must be restored: {model_text}");
    assert!(!model_text.contains("line 4"), "wrapper line must not leak: {model_text}");
}

// ─────────────────────────────────────────────────────────────────────────────
// 反证 ②：64 MiB 分配触发 32 MiB 内存硬顶，且 JS try/catch 不可捕获。
// 红场景：未设 set_memory_limit 或开启 rust-alloc（记账失效）→ 64 MiB 分配
// 成功 → 程序正常 Completed；绿：OOM 硬终态 + state 自动清空。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn memory_hard_cap_terminates_uncatchably() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let report = run_function_body(
            &sandbox,
            stub_host(),
            "state.marker = \"alive\";\ntry {\n  const blob = \"x\".repeat(64 * 1024 * 1024);\n  return { leaked: blob.length, caught: false };\n} catch (error) {\n  return { caught: true, msg: String(error && error.message || error) };\n}",
            &default_options("t2"),
        )
        .await
        .expect("strip ok");
        match &report.outcome {
            RunOutcome::Failed { kind, message, tool_error, state_reset } => {
                assert_eq!(*kind, RunFailureKind::OutOfMemory, "classify as OOM: {message}");
                assert!(message.contains("memory"), "engine text: {message}");
                assert!(tool_error.is_none(), "OOM is not a ToolCallError");
                assert!(state_reset, "OOM must auto-clear the state slot");
            }
            RunOutcome::Completed { value, .. } => {
                panic!(
                    "64 MiB allocation must be killed by the 32 MiB cap, got: {value:?} \
                     (uncatchable gate broken — red!)"
                );
            }
        }
        // state 槽已被清空：下一轮从空白开始。
        assert!(!sandbox.state_is_initialized().await.expect("probe"));
        // 硬闸须在预算内完成（而非依赖看门狗超时）：预算 10s，实测应 < 3s。
        assert!(report.elapsed < Duration::from_secs(3), "elapsed = {:?}", report.elapsed);
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 反证 ③：死循环 try/catch 被 set_interrupt_handler 不可捕获硬终止。
// 红场景：未设 interrupt handler → while(true) 阻塞 VM 线程 executor，
// Tokio 定时器永远无法 poll → 整个 runtime 挂死（此为必挂死反证）；
// 绿：看门狗跨线程置位 → 不可捕获 InternalError("interrupted") → Timeout 终态。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn infinite_loop_is_interrupted_uncatchably() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let started = std::time::Instant::now();
        let report = run_function_body(
            &sandbox,
            stub_host(),
            "try {\n  while (true) { }\n} catch (error) {\n  return { caught: true, msg: String(error) };\n}",
            &RunOptions {
                timeout: Duration::from_millis(400),
                reset_state: false,
                parent_call_id: "t3".to_string(),
            },
        )
        .await
        .expect("strip ok");
        let elapsed = started.elapsed();
        match &report.outcome {
            RunOutcome::Failed { kind, message, state_reset, .. } => {
                assert_eq!(*kind, RunFailureKind::Timeout, "interrupt gate: {message}");
                assert!(message.contains("interrupted"), "engine text: {message}");
                assert!(state_reset, "interrupt must auto-clear the state slot");
            }
            RunOutcome::Completed { value, .. } => {
                panic!(
                    "try/catch must NOT swallow the interrupt, got: {value:?} \
                     (uncatchable gate broken — red!)"
                );
            }
        }
        assert!(elapsed < Duration::from_secs(5), "hard-stop latency = {elapsed:?}");
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 反证 ④：Promise.allSettled + ToolCallError if 线分支
// （批量改独立文件：失败项记账，无关项继续落盘）。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn all_settled_tool_call_error_if_line_branch() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let code = "\
const settled = await Promise.allSettled([\
  tools.read({ path: 'a.txt' }),\
  tools.read({ path: 'b.txt' }),\
  tools.edit({ path: 'c.txt', old_string: 'x', new_string: 'y' }),\
]);
const failed = settled.filter(r => r.status === 'rejected');
const ok_paths = settled.filter(r => r.status === 'fulfilled').map(r => r.value.path);
if (failed.length === 1 && failed[0].reason.name === 'ToolCallError' && failed[0].reason.code === 'text_mismatch') {
  if (failed[0].reason.stage !== 'Execution') throw new Error('stage mismatch: ' + failed[0].reason.stage);
  if (failed[0].reason.retryable !== false) throw new Error('retryable mismatch');
  if (failed[0].reason.detail.path !== 'c.txt') throw new Error('detail mismatch');
  return { ok_paths, failed: failed.map(f => f.reason.detail.path), continued: true, hint: failed[0].reason.hint };
}
return { unexpected: settled.map(r => r.status) };";
        let report = run_function_body(&sandbox, stub_host(), code, &default_options("t4"))
            .await
            .expect("strip ok");
        match &report.outcome {
            RunOutcome::Completed { value, .. } => {
                let value = value.clone().expect("must return aggregate");
                assert_eq!(value["ok_paths"], json!(["a.txt", "b.txt"]));
                assert_eq!(value["failed"], json!(["c.txt"]));
                assert_eq!(value["continued"], json!(true));
                assert!(
                    value["hint"].as_str().expect("hint").contains("fresh anchor"),
                    "hint projected from recovery_hint"
                );
            }
            RunOutcome::Failed { message, .. } => {
                panic!("if-line branch must aggregate and continue, failed: {message}");
            }
        }
        // 子调用账面：3 条，第 3 条失败（code = text_mismatch）。
        assert_eq!(report.subcalls.len(), 3);
        assert_eq!(report.subcalls[0].call_id, "t4:ptc:1");
        assert_eq!(report.subcalls[1].call_id, "t4:ptc:2");
        assert_eq!(report.subcalls[2].call_id, "t4:ptc:3");
        assert!(report.subcalls[0].ok);
        assert_eq!(report.subcalls[2].failure_code.as_deref(), Some("text_mismatch"));
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 编排范式 ①（伴随反证）：依赖前置失败 → 不 catch 立即中止
// —— ToolCallError 未捕获冒出顶层，强类型字段进终态。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn uncaught_tool_call_error_aborts_with_typed_view() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let report = run_function_body(
            &sandbox,
            stub_host(),
            "state.phase = 'prepare';\nawait tools.edit({ path: 'd.txt', old_string: 'a', new_string: 'b' });\nreturn { never: true };",
            &default_options("t5"),
        )
        .await
        .expect("strip ok");
        match &report.outcome {
            RunOutcome::Failed { kind, tool_error, state_reset, .. } => {
                assert_eq!(*kind, RunFailureKind::ToolErrorUnhandled);
                let error = tool_error.clone().expect("typed view present");
                assert_eq!(error.tool.as_deref(), Some("edit"));
                assert_eq!(error.stage.as_deref(), Some("Execution"));
                assert_eq!(error.code.as_deref(), Some("text_mismatch"));
                assert_eq!(error.retryable, Some(false));
                assert!(error.hint.as_deref().expect("hint").contains("fresh anchor"));
                assert!(state_reset, "abort must reset state (ADR: 异常后自动清空)");
            }
            RunOutcome::Completed { .. } => panic!("uncaught ToolCallError must abort"),
        }
        // state 已清空：下一轮看不到 phase。
        assert!(!sandbox.state_is_initialized().await.expect("probe"));
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 跨轮 state 槽生命周期：持久、reset: true、OOM/异常自动清空。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn state_slot_persistence_and_reset() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let bump = "state.n = (state.n || 0) + 1;\nreturn { n: state.n };";
        for expected in 1..=2u64 {
            let report =
                run_function_body(&sandbox, stub_host(), bump, &default_options("t6")).await.expect("run");
            match &report.outcome {
                RunOutcome::Completed { value, .. } => {
                    assert_eq!(value.clone().expect("value")["n"], json!(expected));
                }
                _ => panic!("state bump must complete"),
            }
        }
        // reset: true → 从零开始。
        let report = run_function_body(
            &sandbox,
            stub_host(),
            bump,
            &RunOptions { reset_state: true, ..default_options("t6") },
        )
        .await
        .expect("run");
        match &report.outcome {
            RunOutcome::Completed { value, state_reset } => {
                assert_eq!(value.clone().expect("value")["n"], json!(1));
                assert!(!state_reset, "explicit reset is not a failure reset");
            }
            _ => panic!("reset run must complete"),
        }
        // 模拟 handoff：显式清空。
        sandbox.clear_state().await.expect("clear");
        assert!(!sandbox.state_is_initialized().await.expect("probe"));
        let report =
            run_function_body(&sandbox, stub_host(), bump, &default_options("t6")).await.expect("run");
        match &report.outcome {
            RunOutcome::Completed { value, .. } => {
                assert_eq!(value.clone().expect("value")["n"], json!(1), "fresh slot after handoff");
            }
            _ => panic!("post-handoff run must complete"),
        }
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 沙箱硬闸 ③：零环境权限（process / require / fetch / Bun 未定义）。
// 红场景：误注入任一全局（如为图省事挂 fetch shim）→ 本测试红。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn sandbox_zero_environment_permissions() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let code = "\
return { process: typeof process, require: typeof require, fetch: typeof fetch, \
Bun: typeof Bun, Deno: typeof Deno, process_via_global: typeof globalThis.process, \
require_via_global: typeof globalThis.require, import_via_global: typeof globalThis.importScripts };";
        let report = run_function_body(&sandbox, stub_host(), code, &default_options("t7"))
            .await
            .expect("run");
        match &report.outcome {
            RunOutcome::Completed { value, .. } => {
                let value = value.clone().expect("probe map");
                for key in
                    ["process", "require", "fetch", "Bun", "Deno", "process_via_global", "require_via_global", "import_via_global"]
                {
                    assert_eq!(value[key], json!("undefined"), "hard gate: {key} must be undefined");
                }
            }
            _ => panic!("probe script must complete"),
        }
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// 子调用账面与 console shim（audit 闭环的最小形态）。
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn subcall_ledger_and_console_shim() {
    test_runtime().block_on(async {
        let sandbox = fresh_sandbox().await;
        let code = "console.log('step', 1, { ok: true });\nawait tools.read({ path: 'a.txt' });\nreturn state.has ? 'x' : 'y';";
        let report =
            run_function_body(&sandbox, stub_host(), code, &default_options("t8")).await.expect("run");
        assert!(matches!(report.outcome, RunOutcome::Completed { .. }));
        assert_eq!(report.subcalls.len(), 1);
        assert_eq!(report.subcalls[0], SubCallRecord {
            call_id: "t8:ptc:1".to_string(),
            tool: "read".to_string(),
            ok: true,
            failure_code: None,
        });
        assert!(
            report.console.iter().any(|line| line.contains("[log] step 1 {\"ok\":true}")),
            "console shim: {:?}",
            report.console
        );
    });
}
