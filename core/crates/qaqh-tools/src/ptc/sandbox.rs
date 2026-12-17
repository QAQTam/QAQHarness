use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rquickjs::{AsyncContext, AsyncRuntime, Ctx, Object, Value};

use crate::ptc::contract::ConsoleSink;

#[derive(Debug, Clone)]
pub struct SandboxLimits {
    pub memory_limit: usize,
    pub max_stack_size: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            memory_limit: 32 * 1024 * 1024,
            max_stack_size: 1024 * 1024,
        }
    }
}

pub const STATE_GLOBAL: &str = "__qaq_state";

// A thin top-level Proxy over the state object: records reassigned/deleted keys.
// Nested mutations (e.g. state.files.push) are deliberately not tracked.
const STATE_PROXY_SETUP: &str = r#"
(function () {
    var raw = globalThis.__qaq_state_raw__;
    if (raw === undefined || raw === null || typeof raw !== "object") {
        raw = {};
        globalThis.__qaq_state_raw__ = raw;
    }
    globalThis.__qaq_dirty__ = [];
    var seen = globalThis.__qaq_dirty__;
    globalThis.__qaq_state = new Proxy(raw, {
        set: function (t, p, v) { seen.push(String(p)); return Reflect.set(t, p, v); },
        deleteProperty: function (t, p) { seen.push(String(p)); return Reflect.deleteProperty(t, p); }
    });
})();
"#;

pub struct Sandbox {
    pub interrupt_flag: Arc<AtomicBool>,
    runtime: AsyncRuntime,
    ctx: AsyncContext,
    console_sink: Arc<Mutex<ConsoleSink>>,
}

impl Sandbox {
    pub async fn new(limits: &SandboxLimits) -> rquickjs::Result<Self> {
        let runtime = AsyncRuntime::new()?;
        runtime.set_memory_limit(limits.memory_limit).await;
        runtime.set_max_stack_size(limits.max_stack_size).await;
        let interrupt_flag = Arc::new(AtomicBool::new(false));
        {
            let flag = Arc::clone(&interrupt_flag);
            runtime
                .set_interrupt_handler(Some(Box::new(move || flag.load(Ordering::Relaxed))))
                .await;
        }
        let ctx = AsyncContext::full(&runtime).await?;
        let console_sink = Arc::new(Mutex::new(ConsoleSink::default()));
        Ok(Self {
            interrupt_flag,
            runtime,
            ctx,
            console_sink,
        })
    }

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

    pub fn take_console(&self) -> (Vec<String>, bool) {
        self.console_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub async fn state_is_initialized(&self) -> rquickjs::Result<bool> {
        self.with_context(|ctx| {
            let value: Value = ctx.globals().get(STATE_GLOBAL)?;
            Ok(!value.is_undefined() && !value.is_null())
        })
        .await
    }

    /// Install (or reinstall) the top-level state Proxy and reset the dirty log.
    /// The raw object is kept in `__qaq_state_raw__` so `reset_state` can swap
    /// the backing store without orphaning the Proxy.
    pub async fn install_state_proxy(&self) -> rquickjs::Result<()> {
        self.with_context(|ctx| {
            ctx.eval::<(), _>(STATE_PROXY_SETUP)?;
            Ok(())
        })
        .await
    }

    pub async fn reset_state(&self) -> rquickjs::Result<()> {
        self.with_context(|ctx| {
            ctx.eval::<(), _>(
                "globalThis.__qaq_state_raw__ = {}; globalThis.__qaq_dirty__ = [];",
            )?;
            ctx.eval::<(), _>(STATE_PROXY_SETUP)?;
            Ok(())
        })
        .await
    }

    pub async fn clear_state(&self) -> rquickjs::Result<()> {
        let _ = &self.runtime;
        self.with_context(|ctx| {
            ctx.eval::<(), _>(
                "globalThis.__qaq_state_raw__ = null; globalThis.__qaq_dirty__ = []; globalThis.__qaq_state = null;",
            )?;
            Ok(())
        })
        .await
    }

    pub async fn describe_state(&self) -> Option<String> {
        let value: rquickjs::Result<String> = self
            .with_context(|ctx| {
                let result: Value = ctx.eval(
                    r#"(function () {
    var raw = globalThis.__qaq_state_raw__;
    if (raw === undefined || raw === null || typeof raw !== "object") return "";
    var keys = Object.keys(raw);
    var parts = [];
    for (var i = 0; i < keys.length && i < 40; i++) {
        var k = keys[i];
        var v = raw[k];
        var t = Array.isArray(v) ? "Array" : (v === null ? "null" : typeof v);
        if (t === "object") t = "Object(" + Object.keys(v).length + " keys)";
        else if (t === "Array") t = "Array(" + v.length + ")";
        parts.push(k + "(" + t + ")");
    }
    var out = parts.join(", ");
    return out.length > 512 ? out.slice(0, 512) + "…" : out;
})()"#,
                )?;
                Ok(result
                    .as_string()
                    .map(|s| s.to_string().unwrap_or_default())
                    .unwrap_or_default())
            })
            .await;
        match value {
            Ok(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }

    pub async fn take_dirty_state_keys(&self) -> Vec<String> {
        let value: rquickjs::Result<String> = self
            .with_context(|ctx| {
                let value: Value = ctx.globals().get("__qaq_dirty__")?;
                let json = ctx.json_stringify(value)?;
                Ok(json.map(|s| s.to_string().unwrap_or_default()).unwrap_or_else(|| "[]".into()))
            })
            .await;
        match value {
            Ok(json) => serde_json::from_str::<Vec<String>>(&json).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    pub async fn install_console(&self) -> rquickjs::Result<()> {
        let sink = Arc::clone(&self.console_sink);
        self.with_context(move |ctx| {
            let console = Object::new(ctx.clone())?;
            for (key, level) in [
                ("log", "log"),
                ("warn", "warn"),
                ("error", "error"),
                ("info", "log"),
            ] {
                let function = crate::ptc::contract::console_function(ctx, &sink, level)?;
                console.set(key, function)?;
            }
            ctx.globals().set("console", console)?;
            crate::ptc::contract::install_tool_call_error_class(ctx)?;
            Ok(())
        })
        .await
    }

    pub(crate) fn context(&self) -> &AsyncContext {
        &self.ctx
    }
}
