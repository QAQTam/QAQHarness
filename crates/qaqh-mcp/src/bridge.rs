//! 同步 ↔ MCP 连接的桥接收口（v4.9 P4-4 之后）。
//!
//! v1 动态投影管线已随 ADR-0049 P4-4 处决：`DynamicTool` 注册、§7
//! `ToolResult` 信封、投影批次与代数游标全部退役。模型面由
//! [`crate::gateway`] 的 v2 `AsyncTool`（`mcp_list`/`mcp_call`）直接承担，
//! 取消/超时三路竞争在 [`crate::gateway::GatewayTransport`] 实现内完成。
//! 本文件只剩三个无 v1 遗留语义的入口：
//! - [`runtime_handle`]：MCP actor 所在宿主 runtime 句柄；
//! - [`shutdown_global`]：daemon 退出路径的优雅关闭；
//! - [`get_prompt_blocking`]（doc(hidden) 测试垫片）：`prompts/get` 不是
//!   `tools/call`，无 v2 工具面对应物，保留阻塞桥供集成测试使用。

use std::time::Duration;

use qaqh_tool_core::async_rt::block_on_host;

/// MCP actor 所在 runtime 句柄（P1-1：宿主 ambient 优先，共享兜底其次）。
///
/// 见 [`qaqh_tool_core::async_rt`]：本 crate 不自建常驻 runtime，rmcp 的
/// RPC/关闭/watchdog 任务与 daemon 宿主 runtime 同域。
pub fn runtime_handle() -> tokio::runtime::Handle {
    qaqh_tool_core::async_rt::runtime_handle()
}

/// daemon 退出路径的优雅关闭入口：全局 manager 的 `shutdown_all`。
///
/// **必须在宿主 runtime 仍被驱动时 `await`**（daemon main 在
/// `runtime.block_on(...)` 的 async 块内收尾）：rmcp 的 transport actor
/// 就挂在这个 runtime 上，runtime 停摆后再找它收尾等于自己等自己。
/// 逐连接 cancel → transport close → 子进程组杀兜底（设计 §5.1）。
pub async fn shutdown_global() {
    crate::manager_slot().shutdown_all().await;
}

/// `get_prompt` 的可测形态：阻塞桥（`block_on_host` 等有界结果）。
/// 超时硬顶在连接层 `ServerConnection::get_prompt` 内完成；
/// prompts/get 不是 `tools/call`，无取消通知面。
/// 仅经 [`crate::bridge_for_tests`] 垫片暴露（doc(hidden)，非公共 API 契约）。
#[doc(hidden)]
pub fn get_prompt_blocking(
    conn: &std::sync::Arc<crate::connection::ServerConnection>,
    name: &str,
    arguments: Option<rmcp::model::JsonObject>,
    timeout: Duration,
) -> Result<rmcp::model::GetPromptResult, crate::error::McpError> {
    block_on_host(conn.get_prompt(name, arguments, timeout))
}
