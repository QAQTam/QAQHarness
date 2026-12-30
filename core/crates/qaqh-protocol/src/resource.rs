//! 进程与运行域资源观察探针强类型 DTO（`ADR-0102`）。
//!
//! 全部字段采用纯整数或强类型枚举（零浮点、零字符串路径/明文、零 `serde_json`），
//! 满足 `postcard` 位置编码与 `Eq` 不变量；CPU 占用率由前端基于相邻样本差分计算。

use serde::{Deserialize, Serialize};

/// 进程级内存与 CPU 指标采集来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceSampleSource {
    /// 来自 `libmimalloc_sys::mi_process_info`（跨平台统一口径）。
    Mimalloc,
    /// 当前构建未启用 mimalloc 扩展统计，仅返回运行时与域级精确计数。
    Unavailable,
}

/// 运行域精确计数种类（只报事实，不报手工堆估算值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceGaugeKind {
    /// 当前已连接的客户端数。
    Peers,
    /// 处于非空闲态的会话数。
    ActiveSessions,
    /// 当前驻留内存的会话运行时数。
    LoadedSessions,
    /// 当前在途执行中的工具调用数。
    RunningToolCalls,
    /// 当前打开的交互式 Shell PTY 句柄数。
    ShellHandles,
    /// 服务端 Blob 缓存条目数。
    BlobEntries,
    /// 服务端 Blob 缓存总字节数。
    BlobBytes,
    /// 工作区图片元数据缓存条目数。
    ImageCacheEntries,
    /// 当前已注册的 MCP 连接数。
    McpConnections,
}

/// 单项运行域精确计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceGauge {
    /// 指标种类。
    pub kind: ResourceGaugeKind,
    /// 当前精确值（条数或字节数）。
    pub value: u64,
}

/// 单次资源采样点（纯整数，适用于时间序列折线/面积图渲染）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSample {
    /// 单调递增样本序号（服务端实例内从 1 开始）。
    pub seq: u64,
    /// 采样时刻（Unix 毫秒）。
    pub ts_ms: u64,
    /// 进程指标采集来源。
    pub source: ResourceSampleSource,
    /// 进程累计运行墙钟时间（毫秒）。
    pub elapsed_ms: u64,
    /// 进程累计用户态 CPU 时间（毫秒）。
    pub user_cpu_ms: u64,
    /// 进程累计内核态 CPU 时间（毫秒）。
    pub sys_cpu_ms: u64,
    /// 当前常驻内存 RSS（字节）。
    pub rss_bytes: Option<u64>,
    /// 进程生命周期峰值 RSS（字节）。
    pub peak_rss_bytes: Option<u64>,
    /// 当前已提交虚拟内存 Commit（字节）。
    pub commit_bytes: Option<u64>,
    /// 进程生命周期峰值 Commit（字节）。
    pub peak_commit_bytes: Option<u64>,
    /// 累计缺页中断次数。
    pub page_faults: Option<u64>,
    /// Tokio worker 线程数（稳定 API）。
    pub tokio_workers: Option<u32>,
    /// Tokio 存活任务数（稳定 API）。
    pub tokio_alive_tasks: Option<u64>,
    /// Tokio 全局注入队列深度（稳定 API）。
    pub tokio_queue_depth: Option<u64>,
}

/// 资源观察快照（仅 Owner 可读；前端仅在开发者面板打开时按需拉取）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSnapshotView {
    /// 宿主逻辑 CPU 核数（前端计算进程 CPU 占比分母）。
    pub cpu_cores: u16,
    /// 环形缓冲最新序号（等于 `current.seq`）。
    pub latest_seq: u64,
    /// 环形缓冲中最早仍保留的序号。
    pub oldest_seq: Option<u64>,
    /// 若 `since_seq` 已跌出环形缓冲覆盖范围则为 `true`（前端应视为新基线）。
    pub gap: bool,
    /// 环形缓冲容量上限（样本点数）。
    pub ring_capacity: u16,
    /// 本次即时采样点。
    pub current: ResourceSample,
    /// 满足 `seq > since_seq` 的历史样本（升序；`since_seq = None` 时返回全量缓冲）。
    pub history: Vec<ResourceSample>,
    /// 当前时刻的运行域精确计数快照。
    pub gauges: Vec<ResourceGauge>,
}
