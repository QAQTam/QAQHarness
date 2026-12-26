//! Config 与 Provider 目录管理域强类型 RPC。

use crate::{CredentialSource, JsonText, ModelSelection, Wire};
use serde::{Deserialize, Serialize};

/// ACP Agent 配置来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpAgentOrigin {
    /// 内置预设（`agy`）。
    Preset,
    /// 用户自定义。
    Custom,
}

/// ACP Agent 可用性。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpAvailability {
    /// 已解析到可执行文件。
    Ready {
        /// 解析后的可执行文件路径。
        resolved_path: String,
    },
    /// 未检测到可执行文件。
    NotFound,
    /// 已被配置禁用。
    Disabled,
    /// 最近一次握手失败。
    ProbeFailed {
        /// 失败原因。
        reason: String,
    },
}

/// 外部 ACP Agent 配置与状态视图（设置页与引擎选择器用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgentView {
    /// Agent 配置标识（如 `"agy"`）。
    pub id: String,
    /// 面向用户的展示名称。
    pub display_name: String,
    /// 可执行文件路径或命令名。
    pub command: String,
    /// 启动参数。
    pub args: Vec<String>,
    /// 追加环境变量（键值对，按序）。
    pub env: Vec<(String, String)>,
    /// 是否启用。
    pub enabled: bool,
    /// 配置来源。
    pub origin: AcpAgentOrigin,
    /// 当前可用性。
    pub availability: AcpAvailability,
    /// 最近一次握手探测结果。
    pub last_probe: Option<AcpProbeResultView>,
}

/// 新增/编辑自定义 ACP Agent 的草稿。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgentDraft {
    /// Agent 配置标识。
    pub id: String,
    /// 展示名称。
    pub display_name: String,
    /// 可执行文件路径或命令名。
    pub command: String,
    /// 启动参数。
    pub args: Vec<String>,
    /// 追加环境变量。
    pub env: Vec<(String, String)>,
    /// 是否启用。
    pub enabled: bool,
}

/// ACP `initialize` 握手探测结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpProbeResultView {
    /// 探测的 Agent id。
    pub agent_id: String,
    /// 协商的协议版本（如 `"1"`）。
    pub protocol_version: String,
    /// Agent 名称（`agent_info.name`）。
    pub agent_name: Option<String>,
    /// Agent 版本（`agent_info.version`）。
    pub agent_version: Option<String>,
    /// 是否支持 `session/load`。
    pub supports_load_session: bool,
    /// 认证方式 id 列表。
    pub auth_methods: Vec<String>,
}

/// 内置服务商预设视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPresetView {
    /// 预设 id。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 默认 API 根地址。
    pub base_url: String,
    /// 线缆协议类别。
    pub wire: Wire,
    /// 凭据来源类别。
    pub credential: CredentialSource,
}

/// 配置域请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigRequest {
    /// 读取 `config.toml` 的 `[hooks]` 原始配置（保留 `unknown_events`）。
    GetHooksConfig,
    /// 写入 `config.toml` 的 `[hooks]` 原始配置。
    SetHooksConfig {
        /// 原始 JSON 文本。
        value: JsonText,
    },
    /// 重新加载磁盘配置。
    Reload,
    /// 读取全量只读配置快照（`ConfigDto` 原始文本）。
    LoadFull,
    /// 应用全量配置补丁（`ConfigPatch` 原始文本）。
    PatchFull {
        /// 补丁负载。
        patch: JsonText,
    },
    /// 查询服务商与模型目录。
    ListProviders,
    /// 查询官方内置服务商预设列表。
    ListProviderPresets,
    /// 新增或更新服务商条目。
    UpsertProvider {
        /// 服务商载体（已做秘密脱敏/表单提交）。
        provider: JsonText,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 删除服务商。
    DeleteProvider {
        /// 服务商 id。
        provider_id: String,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 新增或更新服务商下的模型。
    UpsertProviderModel {
        /// 服务商 id。
        provider_id: String,
        /// 模型配置。
        model: JsonText,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 批量新增或更新服务商下的模型（单次 CAS 原子写入）。
    UpsertProviderModelsBatch {
        /// 服务商 id。
        provider_id: String,
        /// 模型 JSON 数组（每项须含 `id` 字段）。
        models: JsonText,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 探测指定服务商的上游可用模型清单（Chat / Responses / Messages）。
    ProbeProviderModels {
        /// 服务商 id。
        provider_id: String,
    },
    /// 删除服务商下的模型。
    DeleteProviderModel {
        /// 服务商 id。
        provider_id: String,
        /// 模型 id。
        model_id: String,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 设置全局默认模型选择。
    SetDefaultModel {
        /// 默认模型选择。
        selection: ModelSelection,
        /// 乐观锁配置修订号。
        expected_revision: u64,
    },
    /// 重载全部会话代理配置与 MCP。
    ReloadAgents,
    /// 探测可用的 ACP Agent 列表（如 `agy`）与配置状态。
    ListAcpAgents,
    /// 重新扫描本机 ACP Agent 可执行文件并刷新状态。
    ScanAcpAgents,
    /// 新增或更新外部 ACP Agent 配置。
    UpsertAcpAgent {
        /// 待写入的 Agent 草稿。
        agent: AcpAgentDraft,
    },
    /// 删除自定义外部 ACP Agent 配置（内置预设不可删除）。
    DeleteAcpAgent {
        /// Agent 配置标识。
        agent_id: String,
    },
    /// 对指定 ACP Agent 执行真实 `initialize` 握手探测。
    ProbeAcpAgent {
        /// Agent 配置标识。
        agent_id: String,
    },
    /// 检查三来源 Hooks 发现结果、告警与项目信任状态。
    InspectHooks {
        /// 可选工作区根目录；为空时仅检查全局与 `config.toml` 来源。
        workspace_root: Option<String>,
    },
    /// 批准或撤销指定工作区的项目级 Hooks 信任。
    SetProjectHooksTrust {
        /// 工作区根目录。
        workspace_root: String,
        /// 是否信任当前工作区的项目级 Hooks。
        trusted: bool,
        /// 期望的项目 Hooks 摘要（Fail-Closed：批准时必须与磁盘重算摘要一致）。
        expected_digest: String,
    },
    /// 启动沙箱环境分步自检；`force=false` 时在运行中或已有终态时直接返回当前快照，
    /// `force=true` 时重跑全部探针。
    StartSandboxPreflight {
        /// 是否强制忽略已完成缓存重新运行全部探针。
        force: bool,
    },
    /// 纯读取当前沙箱环境自检状态与步骤详情，不启动、不修改自检。
    SandboxPreflightStatus,
}

/// Hook 来源类型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookSourceView {
    /// 主配置 `config.toml` 的 `[[hooks.<Event>]]`（默认可信）。
    Config,
    /// 全局目录 `<data_dir>/hooks/*.json`（默认可信）。
    GlobalFile {
        /// 配置文件绝对路径。
        path: String,
    },
    /// 工作区目录 `<workspace>/.qaqh/hooks/*.json`（需信任审批）。
    ProjectFile {
        /// 配置文件绝对路径。
        path: String,
    },
}

/// 单个已发现的 Hook 处理项视图（只读观测与信任审计用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEntryView {
    /// 引擎生成的稳定标识。
    pub name: String,
    /// 事件名称（PascalCase，权威枚举见 `qaqh_config::hooks::HookEventName`）。
    pub event: String,
    /// 工具或通知匹配正则；`None` 表示全部匹配。
    pub matcher: Option<String>,
    /// 处理器类型（`command` 或 `http`）。
    pub kind: String,
    /// 目标命令或 HTTP URL。
    pub target: String,
    /// 超时秒数（`None` 表示使用事件默认值）。
    pub timeout_secs: Option<u64>,
    /// 是否异步执行。
    pub async_run: bool,
    /// 失败策略是否阻断（`onFailure = "block"`）。
    pub block_on_failure: bool,
    /// 环境变量键值数（不回传明文）。
    pub env_count: u32,
    /// 配置来源。
    pub source: HookSourceView,
}

/// 项目级 Hooks 信任存储状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectHooksTrustView {
    /// 规范化工作区根路径。
    pub workspace_root: String,
    /// 当前磁盘项目级 Hooks 的 SHA-256 摘要（若存在项目级 hook）。
    pub current_digest: Option<String>,
    /// 是否已批准且摘要匹配当前磁盘声明。
    pub trusted: bool,
    /// 信任存储中记录的摘要（若有）。
    pub recorded_digest: Option<String>,
    /// 最近一次决定时间（RFC3339，若有）。
    pub decided_at: Option<String>,
    /// 信任存储文件是否损坏（Fail-Closed：损坏时拒绝写入且项目 hooks 均视作未信任）。
    pub store_corrupt: bool,
}

/// 三来源 Hooks 完整发现视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HooksOverviewView {
    /// 全局 JSON 目录路径（`<data_dir>/hooks`）。
    pub global_dir: String,
    /// 项目 JSON 目录路径（`<workspace>/.qaqh/hooks`，若指定工作区）。
    pub project_dir: Option<String>,
    /// 全部有效发现条目（含 `config.toml` / 全局 JSON / 项目 JSON）。
    pub entries: Vec<HookEntryView>,
    /// 发现、解析与校验告警（Fail-Closed 可见化）。
    pub warnings: Vec<String>,
    /// 项目级信任状态（若指定工作区）。
    pub project_trust: Option<ProjectHooksTrustView>,
}

/// 沙箱后端类型视图（对应 `qaqh_config::policy::SandboxBackend`；Windows 唯一后端为
/// MXC ProcessContainer，见 ADR-0080）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxBackendView {
    /// 自动探测平台最佳沙箱后端。
    Auto,
    /// Linux Bubblewrap 命名空间隔离。
    LinuxBubblewrap,
    /// Linux Landlock LSM + seccomp-bpf 隔离。
    LinuxLandlockSeccomp,
    /// 仅基础进程加固。
    ProcessHardening,
    /// Windows MXC ProcessContainer（单层 Windows 内核沙箱，ADR-0080）。
    WindowsProcessContainer,
    /// Windows 11 26H2+ 双层隔离（IsolationSession 智能体账户 × 内层 PSEC + 原生 ConPTY，ADR-0090）。
    WindowsLayeredIsolationPsec,
    /// macOS Seatbelt（`/usr/bin/sandbox-exec`）隔离。
    MacosSeatbelt,
    /// 无内核沙箱隔离。
    None,
}

/// 沙箱自检整体运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxPreflightStateView {
    /// 尚未运行。
    Idle,
    /// 正在分步执行探针。
    Running,
    /// 全部必选步骤完成。
    Completed,
    /// 必选步骤失败。
    Failed,
}

/// 沙箱自检单步状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxPreflightStepStatusView {
    /// 等待执行。
    Pending,
    /// 正在执行。
    Running,
    /// 通过。
    Passed,
    /// 告警（可运行但能力受限或处于降级模式）。
    Warning,
    /// 失败。
    Failed,
    /// 已跳过。
    Skipped,
}

/// 沙箱自检单步结果视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPreflightStepView {
    /// 步骤稳定标识（如 `mxc_platform`、`mxc_write_isolation`、`mxc_network_isolation`）。
    pub id: String,
    /// 面向用户的中文步骤标题。
    pub label: String,
    /// 当前步骤状态。
    pub status: SandboxPreflightStepStatusView,
    /// 实测说明文本。
    pub detail: String,
    /// 可选修复建议（告警或失败时给出）。
    pub remediation: Option<String>,
    /// 是否为必选探针。
    pub required: bool,
    /// 步骤耗时（毫秒）。
    pub duration_ms: Option<u64>,
}

/// 沙箱环境分步自检报告视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPreflightReportView {
    /// 本次运行标识。
    pub run_id: String,
    /// 整体状态。
    pub state: SandboxPreflightStateView,
    /// 平台名称（如 `Windows`、`linux`）。
    pub platform: String,
    /// 当前实际生效的沙箱后端。
    pub effective_backend: SandboxBackendView,
    /// 是否已实测强制文件系统写隔离。
    pub filesystem_write_enforced: bool,
    /// 是否强制网络隔离。
    pub network_isolation_enforced: bool,
    /// 沙箱内是否支持原生交互式 PTY（如 Linux bwrap / macOS Seatbelt / Windows 26H2+ 双层 ConPTY×PSEC）。
    pub pty_supported: bool,
    /// daemon 当前是否处于提权（管理员）状态。
    pub elevated: bool,
    /// 总体进度百分比（0–100）。
    pub progress_percent: u8,
    /// 当前正在执行的步骤 ID。
    pub current_step_id: Option<String>,
    /// 全部分步结果。
    pub steps: Vec<SandboxPreflightStepView>,
    /// 去重后的修复建议汇总。
    pub remediations: Vec<String>,
    /// 开始时间戳（Unix 毫秒）。
    pub started_at_ms: i64,
    /// 结束时间戳（Unix 毫秒）。
    pub finished_at_ms: Option<i64>,
}

/// 从上游 `/models` 端点探测到的候选模型视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedModelView {
    /// 模型标识（如 `glm-5.4`）。
    pub id: String,
    /// 可选展示名称（与 `id` 相同时留空）。
    pub display_name: Option<String>,
    /// 上游声明的上下文窗口 Token 数。
    pub context_window: Option<u32>,
    /// 上游声明的最大输出 Token 数。
    pub max_output_tokens: Option<u32>,
    /// 上游声明是否支持图片输入。
    pub image_input: Option<bool>,
    /// 上游声明是否支持工具调用。
    pub tool_calls: Option<bool>,
    /// 上游声明是否支持推理。
    pub reasoning: Option<bool>,
    /// 上游声明的推理档位列表。
    pub reasoning_levels: Vec<String>,
    /// 上游声明的默认推理档位。
    pub default_reasoning_effort: Option<String>,
    /// 当前服务商目录中是否已配置该模型。
    pub already_configured: bool,
}

/// 配置域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigResponse {
    /// `[hooks]` 原始配置文档（保留 `unknown_events`）。
    HooksConfig(JsonText),
    /// 全量配置文档。
    FullDocument {
        /// 原始文档。
        raw: JsonText,
    },
    /// 服务商目录快照。
    Providers {
        /// 权威服务商文档。
        raw: JsonText,
        /// 当前修订号。
        revision: u64,
    },
    /// 服务商上游探测到的候选模型列表。
    ProbedProviderModels {
        /// 服务商 id。
        provider_id: String,
        /// 探测结果列表（按 id 排序去重）。
        models: Vec<ProbedModelView>,
    },
    /// 官方内置服务商预设表。
    ProviderPresets(Vec<ProviderPresetView>),
    /// 探测到的 ACP Agent 列表（含配置与可用性状态）。
    AcpAgents(Vec<AcpAgentView>),
    /// 单个 ACP Agent 的握手探测结果。
    AcpProbe(AcpProbeResultView),
    /// 三来源 Hooks 发现与信任状态总览。
    HooksOverview(HooksOverviewView),
    /// 沙箱环境分步自检状态与报告。
    SandboxPreflight(SandboxPreflightReportView),
    /// 已写入。
    Stored,
    /// 已重载。
    Reloaded,
    /// 变更受理。
    Ack,
}
