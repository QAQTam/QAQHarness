//! FunctionBody 运行编排（ADR-0049 §决策六·11 + 执行计划 §四.4）：
//! strip → state 生命周期 → install(tools/console) → 调用 `__qaq_main__` →
//! 看门狗硬闸 → 终态分类与 `state` 槽收尾（异常/OOM/中断/handoff 自动清空 +
//! `state_reset: true` 显式提示）。
//!
//! 终态口径（ADR 冻结）：
//! - [`RunOutcome::Completed`]：程序正常 return（含模型自行 `try/catch` 的
//!   部分失败汇总）。副作用口径：程序内已提交的子调用**绝不自动重放**；
//! - [`RunFailureKind::ToolErrorUnhandled`]：`ToolCallError` 未被捕获冒出顶层
//!   （模型「立即中止」范式的落点），结果里保留 `tool/stage/code/retryable/hint`；
//! - [`RunFailureKind::Timeout`]：看门狗预算耗尽 → 置中断旗标 → 不可捕获终止；
//! - [`RunFailureKind::OutOfMemory`]：内存硬顶触发。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::Value;
use serde_json::Value as Json;

use crate::bridge::{ToolBridge, ToolHost, SubCallRecord};
use crate::contract::view_tool_call_error;
use crate::sandbox::{Sandbox, STATE_GLOBAL};
use crate::strip::strip_function_body_ts;

/// 运行参数。
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// 看门狗预算（超时 → 置中断旗标 → 不可捕获终止）。
    pub timeout: Duration,
    /// 本轮是否重置跨轮 state 槽（`reset: true` 语义）。
    pub reset_state: bool,
    /// 父调用 id（子调用 id 前缀）。
    pub parent_call_id: String,
}

/// 未捕获 `ToolCallError` 的视图（模型「立即中止」范式的机读终态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhandledToolError {
    /// 失败工具名。
    pub tool: Option<String>,
    /// 失败阶段（wire 名，如 `"Execution"`）。
    pub stage: Option<String>,
    /// 稳定机器码（如 `"text_mismatch"`）。
    pub code: Option<String>,
    /// 是否值得重试。
    pub retryable: Option<bool>,
    /// 面向恢复的提示。
    pub hint: Option<String>,
}

/// 程序级失败种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFailureKind {
    /// 模型 `ToolCallError` 未捕获冒出顶层（编排「立即中止」）。
    ToolErrorUnhandled,
    /// 其他 JS 异常。
    JsException,
    /// 看门狗预算耗尽（中断硬闸触发；取消以调用方置位旗标实现，同一终止路径）。
    Timeout,
    /// 内存硬顶触发。
    OutOfMemory,
}

/// 一轮运行的终态。
#[derive(Debug)]
pub enum RunOutcome {
    /// 正常完成：返回值 + 子调用账面 + console。
    Completed {
        /// `__qaq_main__` 的返回值（JSON 形态；`undefined` → `None`）。
        value: Option<Json>,
        /// 终态收尾时 state 槽是否被重置。
        state_reset: bool,
    },
    /// 失败终态（kind 见 [`RunFailureKind`]）。
    Failed {
        /// 失败种类。
        kind: RunFailureKind,
        /// 模型面消息（`ToolCallError` 场景 = 异常文本；硬闸场景 = 引擎错误文本）。
        message: String,
        /// `ToolCallError` 未捕获时的强类型视图。
        tool_error: Option<UnhandledToolError>,
        /// 硬闸/异常/OOM 自动清空 state 后为 `true`（对模型显式提示）。
        state_reset: bool,
    },
}

impl RunOutcome {
    /// 终态是否清空了 state 槽。
    pub fn state_reset(&self) -> bool {
        match self {
            Self::Completed { state_reset, .. } | Self::Failed { state_reset, .. } => *state_reset,
        }
    }
}

/// 一轮运行的全量结果（终态 + 账面 + console）。
#[derive(Debug)]
pub struct RunReport {
    /// 终态。
    pub outcome: RunOutcome,
    /// 子调用账面（`<parent>:ptc:<seq>`，按提交序）。
    pub subcalls: Vec<SubCallRecord>,
    /// console 输出。
    pub console: Vec<String>,
    /// 运行耗时。
    pub elapsed: Duration,
}

/// 运行一个 TS FunctionBody。
///
/// 顺序：strip（语法错 → `ArgsDecode` 失败）→ `reset_state` 语义 →
/// 注入 `tools`/`console` → 调用 `__qaq_main__(tools, state, console)` →
/// 看门狗（独立 OS 线程；CPU 死循环会阻塞 VM 线程的 executor，Tokio 定时器
/// 无法被 poll，中断旗标必须跨线程置位）→ 终态分类 → state 收尾。
pub async fn run_function_body(
    sandbox: &Sandbox,
    host: Arc<dyn ToolHost>,
    user_code: &str,
    options: &RunOptions,
) -> Result<RunReport, qaqh_tool_core::v2::ToolFailure> {
    let started = Instant::now();
    let js = strip_function_body_ts(user_code).map_err(|failure| failure.into_tool_failure())?;

    if options.reset_state || !sandbox.state_is_initialized().await.expect("state probe") {
        sandbox.reset_state().await.expect("state init");
    }
    sandbox.install_console().await.expect("console install");

    let bridge = ToolBridge::new(host, &options.parent_call_id);
    bridge.install(sandbox.context()).await.expect("tools install");

    let interrupt_flag = Arc::clone(&sandbox.interrupt_flag);
    interrupt_flag.store(false, Ordering::Relaxed);

    // 看门狗：独立 OS 线程 + 可提前取消（run 正常结束时无须等满预算）。
    let watchdog_timeout = options.timeout;
    let watchdog_flag = Arc::clone(&interrupt_flag);
    let (cancel_tx, cancel_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let watchdog = std::thread::spawn(move || {
        if cancel_rx.recv_timeout(watchdog_timeout).is_err() {
            // 预算耗尽（或提前断连）→ 置位 → 引擎在下一个操作间隙不可捕获终止。
            watchdog_flag.store(true, Ordering::Relaxed);
        }
    });

    let raw = execute_in_vm(sandbox, &js).await;
    let _ = cancel_tx.send(());
    watchdog.join().expect("watchdog thread");

    // 终态分类 + state 生命周期收尾。
    let outcome = classify_and_finalize(sandbox, raw).await;
    let subcalls = bridge.take_records();
    let console = sandbox.take_console();
    Ok(RunReport { outcome, subcalls, console, elapsed: started.elapsed() })
}

/// VM 内执行：eval 剥除产物 → 取 `__qaq_main__` → 调用 → await promise。
async fn execute_in_vm(sandbox: &Sandbox, js: &str) -> Result<Option<Json>, rquickjs::Error> {
    // async_with 的 future 要求 'static：源码文本进闭包前先持有所有权。
    let js = js.to_string();
    sandbox
        .context()
        .async_with(async move |js_ctx| {
            // 剥除产物是顶层函数声明脚本（strip 已守卫单函数体）。
            js_ctx.eval::<(), String>(js)?;
            let entry: rquickjs::Function = js_ctx.globals().get("__qaq_main__")?;
            let state: Value = js_ctx.globals().get(STATE_GLOBAL)?;
            let tools: Value = js_ctx.globals().get("tools")?;
            let console: Value = js_ctx.globals().get("console")?;
            let returned: Value = entry.call((tools, state, console))?;
            // async 函数恒返回 promise；try_into_promise 失败时原值返回。
            let resolved: Value = match returned.try_into_promise() {
                Ok(promise) => promise.into_future::<Value>().await?,
                Err(value) => value,
            };
            value_to_json(&js_ctx, resolved)
        })
        .await
        .map_err(|_job_error| rquickjs::Error::Exception)
        .and_then(|inner| inner)
}

/// `Error::Exception` → `ctx.catch()` 取回异常值（name/message + ToolCallError 视图）。
async fn catch_exception(sandbox: &Sandbox) -> (String, Option<UnhandledToolError>) {
    sandbox
        .context()
        .async_with(async |js_ctx| {
            let value = js_ctx.catch();
            let object = value.as_object();
            let name: Option<String> = object.and_then(|o| o.get("name").ok());
            let message: Option<String> = object.and_then(|o| o.get("message").ok());
            let text = match (name, message) {
                (Some(name), Some(message)) => format!("{name}: {message}"),
                (None, Some(message)) => message,
                (Some(name), None) => name,
                (None, None) => format!("exception: {value:?}"),
            };
            (text, view_tool_call_error(&value).map(to_unhandled))
        })
        .await
        .unwrap_or_else(|_job_error| ("job exception".to_string(), None))
}

fn to_unhandled(view: crate::contract::ToolCallErrorView) -> UnhandledToolError {
    UnhandledToolError {
        tool: view.tool,
        stage: view.stage,
        code: view.code,
        retryable: view.retryable,
        hint: view.hint,
    }
}

/// 终态分类 + state 生命周期收尾（ADR：异常/OOM/中断/handoff 自动清空并提示）。
async fn classify_and_finalize(
    sandbox: &Sandbox,
    result: Result<Option<Json>, rquickjs::Error>,
) -> RunOutcome {
    match result {
        Ok(value) => RunOutcome::Completed { value, state_reset: false },
        Err(rquickjs::Error::Exception) => {
            let (text, tool_error) = catch_exception(sandbox).await;
            sandbox.clear_state().await.expect("state clear");
            let kind = if tool_error.is_some() {
                RunFailureKind::ToolErrorUnhandled
            } else if text.contains("interrupted") {
                RunFailureKind::Timeout
            } else if text.contains("out of memory") || text.contains("memory") {
                RunFailureKind::OutOfMemory
            } else {
                RunFailureKind::JsException
            };
            RunOutcome::Failed { kind, message: text, tool_error, state_reset: true }
        }
        Err(error) => {
            sandbox.clear_state().await.expect("state clear");
            RunOutcome::Failed {
                kind: RunFailureKind::JsException,
                message: error.to_string(),
                tool_error: None,
                state_reset: true,
            }
        }
    }
}

/// JS 返回值 → JSON（`undefined` → `None`）。
fn value_to_json<'js>(
    js_ctx: &rquickjs::Ctx<'js>,
    value: Value<'js>,
) -> rquickjs::Result<Option<Json>> {
    if value.is_undefined() {
        return Ok(None);
    }
    match js_ctx.json_stringify(value)? {
        Some(text) => {
            let raw = text.to_string()?;
            Ok(Some(serde_json::from_str(&raw).unwrap_or(Json::Null)))
        }
        None => Ok(Some(Json::Null)),
    }
}
