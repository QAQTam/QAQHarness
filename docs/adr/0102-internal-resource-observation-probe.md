# ADR-0102: 内部资源观察探针（替代已移除的 `memwatch`）

- **状态**: `Accepted`（`core/`、`qaqh-protocol` 与 `desktop/` GPUI「运行监控」多图表设置页已实现；真机 GUI 目视验收待执行）
- **日期**: 2026-12-30
- **关联**: ADR-0042（RingingV3）、ADR-0058（`qaqh-memwatch` 曾并入 `qaqh-engine`）

## 背景
此前为 Electron / RingingV2 设计的 `diagnostics.memory.{start,stop,snapshot}` 与 `diagnostics.memory` SSE 已随 V2 栈（`6787b549`）及 `qaqh-ringing`（`c21c2534`）拆除。`core/crates/qaqh-engine/src/memwatch.rs` 及 `QaqhService::diagnostics_memory_*` 成为零协议调用者的死代码，且存在以下缺陷：
- 手工估算 `heap_estimate_bytes` 与真实驻留内存漂移（并在 `AgentRegistry::memory_components` 中双计 `outbound_attempts.len()`）。
- 依赖旧 `serde_json` / `schemars` 与字符串前缀分类。
- 缺乏 CPU、Tokio 运行时与精确域计数，却维护 4096 条带字符串快照的全局 `Mutex<VecDeque>`。

## 决定
1. **彻底移除旧设计点**：删除 `memwatch.rs`、`memory_components()`、`diagnostics_memory_*` 及 `qaqh-engine` 仅用于此处的 `schemars`/`schema` feature（净删 837 行）。
2. **新增 RingingV3 按需拉取探针（方案 A）**：
   - 在 `qaqh-protocol/src/resource.rs` 定义纯整数/强类型枚举 DTO（零浮点、零 `serde_json`、零明文路径/提示词/凭据）：`ResourceSampleSource`、`ResourceGaugeKind`、`ResourceGauge`、`ResourceSample`、`ResourceSnapshotView`。
   - 扩充 `SystemRequest::ResourceSnapshot { since_seq: Option<u64> }` 与 `SystemResponse::ResourceSnapshot(ResourceSnapshotView)`；归类为只读（`is_mutating() == false`，不落幂等回执表），强制 `context.identity.require_owner("System::ResourceSnapshot")`（默认拒绝已配对远端设备）。
   - 后端实现在 `core/crates/qaqh-core/src/v3_server/resource_probe.rs`：
     - **零后台轮询线程**：仅在收到请求时即时采样并写入容量 120 点的有界环形缓冲（约 120s@1Hz）。
     - **进程内存 + CPU**：`desktop` feature 下直接复用已链接的 `libmimalloc_sys::mi_process_info(...)`（一次调用覆盖 RSS / Peak RSS / Commit / Peak Commit / Page Faults / User & System CPU ms / Elapsed ms，零新依赖）；未启用 `desktop` 时如实返回 `ResourceSampleSource::Unavailable`（不伪造 0 值）。
     - **Tokio 指标**：只使用稳定 API `Handle::metrics()` 的 `num_workers`、`num_alive_tasks`、`global_queue_depth`（不强绑 `tokio_unstable`）。
     - **运行域精确计数**：`Peers`、`ActiveSessions`、`LoadedSessions`、`RunningToolCalls`、`ShellHandles`、`BlobEntries`、`BlobBytes`，并在 `RealBackend` 追加 `ImageCacheEntries`、`McpConnections`。
   - CPU 占比由前端根据相邻两点 `(Δuser + Δsys) / (Δwall × cpu_cores)` 差分渲染，保持线缆 DTO 全整数与 `Eq`。

## 权衡与拒绝的方案
- **拒绝独立 `StreamKind::Diagnostics`（方案 B）作为首版**：需要新增流类型并处理订阅生命周期，收益暂不及按需拉取（面板关闭即零流量、零定时器）。
- **拒绝向 `DaemonEvents` 塞入 1Hz 采样帧**：`DaemonEvents` 为 `Reliable` 流，高频遥测违背 `ADR-0042` 铁律 4。
- **拒绝生产默认开启全局逐分配原子计数**：多线程热点小分配易产生缓存行争用；深度分配栈归因留作独立 feature（如 `dhat`）。

## 兼容性影响
- 新增 `SystemRequest`/`SystemResponse` 变体及 `resource.rs`，**会改变 `PROTOCOL_FINGERPRINT`**；`core`、`desktop`、`tui` 须保持同版构建。
