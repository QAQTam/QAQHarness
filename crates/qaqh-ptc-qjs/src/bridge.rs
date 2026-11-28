//! 脚本 → 宿主工具桥（ADR-0049 §决策六·11）：`await tools.xxx(args)` 经
//! [`ToolHost`]（生产形态 = P4-3 `ToolDispatcher` 的实现）在主 Tokio 池执行；
//! VM 线程的 job 队列只驱动 promise，工具本身零 VM 线程执行。
//!
//! 子调用 id 契约：`<parent_call_id>:ptc:<seq>`，seq 从 1 起按提交顺序编号；
//! 每次子调用记入 [`SubCallRecord`]（PoC 形态；生产补 audit v2 落账）。
//!
//! 失败路径：宿主返回 `ToolFailure` → 投影为 JS `ToolCallError` →
//! `Ctx::throw` 上抛 → promise rejection（模型可 `try/catch` 读
//! `code/stage/retryable/detail/hint` 写 `if` 线）。

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rquickjs::{AsyncContext, Object, Value};
use qaqh_tool_core::v2::ToolFailure;

use crate::contract::throw_tool_call_error;

/// 工具 async 桥函数的类型别名：`Value<'js>` 入参、`'js` 生命周期内的 future。
type ToolFnFuture<'js> = Pin<Box<dyn Future<Output = rquickjs::Result<Value<'js>>> + 'js>>;

/// 生成单个工具的 async 桥函数（泛型 fn：per-`'js` 实例化，规避 higher-ranked
/// 闭包返回借用参数的 future 的生命周期墙——与 rquickjs 官方 `Async(async fn)`
/// 示例同构）。
fn tool_fn<'js>(
    state: Arc<BridgeState>,
    tool: String,
) -> impl Fn(Value<'js>) -> ToolFnFuture<'js> + 'js {
    move |args: Value<'js>| {
        let state = Arc::clone(&state);
        let tool = tool.clone();
        Box::pin(execute_subcall(state, tool, args))
    }
}

/// 宿主工具桥接面。生产实现 = P4-3 `ToolDispatcher`（经 channel 在主 Tokio 池
/// 执行；本 PoC 的测试桩直接返回就绪 future，同样满足 `Send` future 形态）。
pub trait ToolHost: Send + Sync + 'static {
    /// 暴露在 `tools` 对象上的工具名（冻结面投影）。
    fn tool_names(&self) -> Vec<String>;

    /// 执行一次子调用。`args` 为 VM 侧 JSON 序列化后的参数；
    /// 返回值同样以 JSON 形态回传 VM（零自定义 FromJs 面）。
    fn call(
        &self,
        call_id: &str,
        tool: &str,
        args: serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>>;
}

/// 一次子调用的账面记录（`<parent>:ptc:<seq>`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubCallRecord {
    /// 子调用 id。
    pub call_id: String,
    /// 工具名。
    pub tool: String,
    /// 成败。
    pub ok: bool,
    /// 失败时的稳定机器码（成功为 `None`）。
    pub failure_code: Option<String>,
}

/// 桥接共享态（跨 VM job 共享：子调用计数 + 账面 + 宿主）。
struct BridgeState {
    host: Arc<dyn ToolHost>,
    parent_call_id: String,
    seq: AtomicU64,
    records: Mutex<Vec<SubCallRecord>>,
}

impl BridgeState {
    fn next_call_id(&self) -> String {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{}:ptc:{}", self.parent_call_id, seq)
    }

    fn record(&self, call_id: String, tool: &str, ok: bool, failure_code: Option<String>) {
        self.records.lock().expect("subcall records poisoned").push(SubCallRecord {
            call_id,
            tool: tool.to_string(),
            ok,
            failure_code,
        });
    }
}

/// 桥接器：每轮运行一个实例（seq 每轮从 1 重起，账面每轮取走）。
pub struct ToolBridge {
    state: Arc<BridgeState>,
}

impl ToolBridge {
    /// 以宿主与父调用 id 构造。
    pub fn new(host: Arc<dyn ToolHost>, parent_call_id: impl Into<String>) -> Self {
        Self {
            state: Arc::new(BridgeState {
                host,
                parent_call_id: parent_call_id.into(),
                seq: AtomicU64::new(0),
                records: Mutex::new(Vec::new()),
            }),
        }
    }

    /// 取走本轮子调用账面。
    pub fn take_records(&self) -> Vec<SubCallRecord> {
        std::mem::take(&mut self.state.records.lock().expect("subcall records poisoned"))
    }

    /// 注入 `tools` 对象到 VM 全局。
    ///
    /// 每个工具名注册一个 async Rust 函数：JS 侧 `await tools.read({...})`
    /// → 参数 JSON 序列化 → [`ToolHost::call`] → 成功 resolve JSON /
    /// 失败 reject `ToolCallError`。
    pub async fn install(&self, ctx: &AsyncContext) -> rquickjs::Result<()> {
        let names = self.state.host.tool_names();
        let state = Arc::clone(&self.state);
        ctx.async_with(async move |js_ctx| {
            let tools = Object::new(js_ctx.clone())?;
            for name in names {
                let state = Arc::clone(&state);
                let tool_name = name.clone();
                let function = rquickjs::Function::new(
                    js_ctx.clone(),
                    rquickjs::function::Async(tool_fn(state, tool_name)),
                )?;
                tools.set(name.as_str(), function)?;
            }
            js_ctx.globals().set("tools", tools)?;
            Ok(())
        })
        .await
        .map_err(|_job_error| rquickjs::Error::Exception)
        .and_then(|inner| inner)
    }
}

/// 单次子调用：分配 id → 序列化参数 → 宿主执行 → 投影结果/失败。
async fn execute_subcall<'js>(
    state: Arc<BridgeState>,
    tool: String,
    args: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let call_id = state.next_call_id();
    let ctx = args.ctx().clone();
    let args_json = match ctx.json_stringify(args.clone())? {
        Some(text) => text.to_string()?,
        None => "null".to_string(),
    };
    let args_value: serde_json::Value =
        serde_json::from_str(&args_json).unwrap_or(serde_json::Value::Null);

    match state.host.call(&call_id, &tool, args_value).await {
        Ok(value_json) => {
            state.record(call_id, &tool, true, None);
            let text = serde_json::to_string(&value_json)
                .map_err(|error| rquickjs::Error::FromJs {
                    from: "json",
                    to: "string",
                    message: Some(error.to_string()),
                })?;
            ctx.json_parse(text)
        }
        Err(failure) => {
            state.record(call_id, &tool, false, Some(failure.code.as_str().to_string()));
            Err(throw_tool_call_error(&ctx, &tool, &failure))
        }
    }
}
