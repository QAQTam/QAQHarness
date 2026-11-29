//! 同步 ↔ MCP 连接的桥接收口（v4.9 P4-4 之后）。
//!
//! v1 动态投影管线已随 ADR-0049 P4-4 处决：`DynamicTool` 注册、§7
//! `ToolResult` 信封、投影批次与代数游标全部退役。模型面由
//! [`crate::gateway`] 的 v2 `AsyncTool`（`mcp_list`/`mcp_call`）直接承担，
//! 取消/超时三路竞争在 [`crate::gateway::GatewayTransport`] 实现内完成。
//! 本文件只剩三个无 v1 遗留语义的入口：
//! - [`shutdown_global`]：daemon 退出路径的优雅关闭。
//!
//! 本 crate 不自建常驻 runtime：rmcp 的 RPC/关闭/watchdog 任务一律
//! `tokio::spawn` 到宿主 runtime（调用点恒在异步上下文内）。

/// daemon 退出路径的优雅关闭入口：全局 manager 的 `shutdown_all`。
///
/// **必须在宿主 runtime 仍被驱动时 `await`**（daemon main 在
/// `runtime.block_on(...)` 的 async 块内收尾）：rmcp 的 transport actor
/// 就挂在这个 runtime 上，runtime 停摆后再找它收尾等于自己等自己。
/// 逐连接 cancel → transport close → 子进程组杀兜底（设计 §5.1）。
pub async fn shutdown_global() {
    crate::manager_slot().shutdown_all().await;
}
