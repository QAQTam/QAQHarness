//! `rquickjs`（quickjs-ng）异步沙箱与三道硬闸（ADR-0049 §决策六·11）。
//!
//! 架构：[`AsyncRuntime`] + [`AsyncContext`] 跑在专用单线程 Tokio `LocalSet`
//! 上；宿主工具经 channel 在主 Tokio 池执行（见 [`crate::bridge`]），VM 线程
//! 只做 JS 求值与 job 队列驱动。全链路零 `unsafe`（crate 级 `unsafe_code = forbid`）。
//!
//! 三道硬闸（均有红→绿反证单测）：
//! 1. **内存硬顶**：`set_memory_limit`（**禁开 rust-alloc**——默认 feature 仅
//!    `std`，quickjs 内建分配器 + 其分配记账使 `set_memory_limit` 真实生效）；
//!    超限抛 `InternalError("out of memory")`，quickjs-ng 对 InternalError
//!    打 `is_uncatchable_error` 标志（rquickjs-sys 0.15.0 vendored 源
//!    `quickjs.c` L8805/L8749 实证），JS `try/catch` 不可捕获；
//! 2. **中断硬闸**：`set_interrupt_handler` 返回 `true` 时引擎抛
//!    `InternalError("interrupted")` 且显式 `JS_SetUncatchableError`
//!    （同源 `quickjs.c` L8893-L8897 实证）——死循环 `try/catch` 必被不可捕获
//!    硬终止。看门狗在独立 OS 线程上计时置位（CPU 死循环会阻塞 VM 线程的
//!    executor，tokio 定时器永远无法被 poll，因此看门狗必须跨线程）；
//! 3. **零环境权限**：VM 全局只注入 `tools` / `state` / `console` / `__qaq_*`
//!    内部胶水；`process` / `require` / `fetch` / `Bun` 等一律未定义。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rquickjs::{AsyncContext, AsyncRuntime, Ctx, Object, Value};

/// 沙箱限额（ADR 冻结默认值；PoC 实测 32 MiB 硬顶 + 1 MiB 栈）。
#[derive(Debug, Clone)]
pub struct SandboxLimits {
    /// quickjs 内存硬顶（字节）。超限 → 不可捕获 OOM。
    pub memory_limit: usize,
    /// JS 栈上限（字节）。
    pub max_stack_size: usize,
    /// 默认执行预算（看门狗计时）。
    pub default_timeout: Duration,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            memory_limit: 32 * 1024 * 1024,
            max_stack_size: 1024 * 1024,
            default_timeout: Duration::from_secs(10),
        }
    }
}

/// 跨轮 `state` 槽的全局名（VM 内唯一可达的持久对象）。
pub const STATE_GLOBAL: &str = "__qaq_state";

/// 加固沙箱：一个会话一个实例（跨轮 state 槽存活期 = 会话存活期）。
pub struct Sandbox {
    /// 中断旗标：看门狗/取消置位，interrupt handler 读取。1 = 停。
    pub interrupt_flag: Arc<AtomicBool>,
    /// 持有 runtime 所有权（保活 VM；只在 `new` 里配置，不再读取）。
    #[allow(dead_code)]
    runtime: AsyncRuntime,
    ctx: AsyncContext,
    /// console 输出收集（本轮）。
    console_sink: Arc<Mutex<Vec<String>>>,
}

impl Sandbox {
    /// 创建加固沙箱。必须在拥有 Tokio 执行器的线程上调用（AsyncRuntime 需要驱动）。
    pub async fn new(limits: &SandboxLimits) -> rquickjs::Result<Self> {
        let runtime = AsyncRuntime::new()?;
        // 硬闸 ①：内存硬顶。quickjs 内建分配器记账（未开 rust-alloc）。
        runtime.set_memory_limit(limits.memory_limit).await;
        runtime.set_max_stack_size(limits.max_stack_size).await;
        let interrupt_flag = Arc::new(AtomicBool::new(false));
        // 硬闸 ②：中断 handler——quickjs 每 JS_INTERRUPT_COUNTER_INIT 次操作轮询
        // 一次；返回 true → 不可捕获 InternalError("interrupted")。
        {
            let flag = Arc::clone(&interrupt_flag);
            runtime.set_interrupt_handler(Some(Box::new(move || {
                flag.load(Ordering::Relaxed)
            })))
            .await;
        }
        let ctx = AsyncContext::full(&runtime).await?;
        let console_sink = Arc::new(Mutex::new(Vec::new()));
        // 硬闸 ③：默认零环境权限——这里什么都不注入；标准内建（Math/JSON/Promise）
        // 来自 quickjs 自身，不含 process/require/fetch/Bun（反证单测锁死）。
        Ok(Self { interrupt_flag, runtime, ctx, console_sink })
    }

    /// VM 全局访问（内部胶水与测试断言用）。
    ///
    /// `async_with` 的 future 要求 `'static`，因此 `f` 必须只持有 owned 捕获。
    pub(crate) async fn with_context<F, R>(&self, f: F) -> rquickjs::Result<R>
    where
        F: for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<R> + 'static,
        R: 'static,
    {
        self.ctx
            .async_with(async move |ctx| f(&ctx))
            .await
            .map_err(|_job_error| rquickjs::Error::Exception)
            .and_then(|inner| inner)
    }

    /// console 收集内容并清空（每轮取走）。
    pub fn take_console(&self) -> Vec<String> {
        std::mem::take(&mut self.console_sink.lock().expect("console sink poisoned"))
    }

    /// 读取跨轮 state 槽（不存在则返回 `None`）。
    pub async fn state_is_initialized(&self) -> rquickjs::Result<bool> {
        self.with_context(|ctx| {
            let value: Value = ctx.globals().get(STATE_GLOBAL)?;
            Ok(!value.is_undefined() && !value.is_null())
        })
        .await
    }

    /// 初始化（或重置）跨轮 state 槽为空对象。
    pub async fn reset_state(&self) -> rquickjs::Result<()> {
        self.with_context(|ctx| {
            let state = Object::new(ctx.clone())?;
            ctx.globals().set(STATE_GLOBAL, state)?;
            Ok(())
        })
        .await
    }

    /// 清空跨轮 state 槽（置 `null`）。handoff / OOM / 异常终态时由 runner 调用；
    /// 下一轮运行前会重新初始化为空对象。
    pub async fn clear_state(&self) -> rquickjs::Result<()> {
        self.with_context(|ctx| {
            ctx.globals().set::<_, Value>(STATE_GLOBAL, Value::new_null(ctx.clone()))?;
            Ok(())
        })
        .await
    }

    /// 注入 console shim（log/warn/error → 收集器）。
    pub async fn install_console(&self) -> rquickjs::Result<()> {
        let sink = Arc::clone(&self.console_sink);
        self.with_context(move |ctx| {
            let console = Object::new(ctx.clone())?;
            for (key, level) in
                [("log", "log"), ("warn", "warn"), ("error", "error"), ("info", "log")]
            {
                let function = crate::contract::console_function(&ctx, &sink, level)?;
                console.set(key, function)?;
            }
            ctx.globals().set("console", console)?;
            Ok(())
        })
        .await
    }

    /// 内部：AsyncContext 引用（runner 驱动执行用）。
    pub(crate) fn context(&self) -> &AsyncContext {
        &self.ctx
    }
}
