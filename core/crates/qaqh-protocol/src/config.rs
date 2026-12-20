//! Config 与 Provider 目录管理域强类型 RPC。

use crate::{CredentialSource, JsonText, ModelSelection, Wire};
use serde::{Deserialize, Serialize};

/// 配置分区。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigSection {
    /// 模型与端点。
    Providers,
    /// 工具与权限。
    Tools,
    /// 沙箱。
    Sandbox,
    /// 界面偏好。
    Ui,
    /// 钩子。
    Hooks,
}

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
    /// 读一个分区（原始 JSON 文本搬运）。
    Get {
        /// 分区。
        section: ConfigSection,
    },
    /// 写一个分区。
    Set {
        /// 分区。
        section: ConfigSection,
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

/// 配置域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigResponse {
    /// 分区取值。
    Value {
        /// 分区。
        section: ConfigSection,
        /// 原始 JSON 文本。
        value: JsonText,
    },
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
    /// 官方内置服务商预设表。
    ProviderPresets(Vec<ProviderPresetView>),
    /// 探测到的 ACP Agent 列表（含配置与可用性状态）。
    AcpAgents(Vec<AcpAgentView>),
    /// 单个 ACP Agent 的握手探测结果。
    AcpProbe(AcpProbeResultView),
    /// 三来源 Hooks 发现与信任状态总览。
    HooksOverview(HooksOverviewView),
    /// 已写入。
    Stored,
    /// 已重载。
    Reloaded,
    /// 变更受理。
    Ack,
}
