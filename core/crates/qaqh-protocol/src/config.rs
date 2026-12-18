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
    /// 已写入。
    Stored,
    /// 已重载。
    Reloaded,
    /// 变更受理。
    Ack,
}
