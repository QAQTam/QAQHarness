//! MCP 域强类型契约（`McpRequest` / `McpResponse`）。
//!
//! 本域是「工具」页 MCP 分栏的唯一数据源：服务端回执只允许出现**配置键名**
//! （`env_keys` / `header_keys`），敏感值永不上线缆；密钥在服务端经
//! `SecretStore::set_mcp` 落库，配置文件内只保留 `${secret:...}` 占位符。

use serde::{Deserialize, Serialize};

/// 传输类别视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpTransportView {
    /// 子进程 stdio。
    Stdio,
    /// Streamable HTTP（含 `unix://`）。
    Http,
}

/// 单服务连接状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpConnState {
    /// 配置层已停用。
    Disabled,
    /// 已配置但未连接。
    Idle,
    /// 正在握手。
    Connecting,
    /// 已连接可调用。
    Ready,
    /// 崩溃后退避冷却中。
    Cooldown,
    /// 最近一次连接失败。
    Error,
}

/// 敏感值提交形态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpSecretInput {
    /// 非敏感明文，直接写入配置文件。
    Plain(String),
    /// 敏感明文，服务端转存 `SecretStore` 后配置只留占位符。
    SecretPlaintext(String),
    /// 编辑既有条目时未改动的 `${secret:...}` 占位符，保持原引用。
    KeepSecretRef(String),
}

/// 一条环境变量或请求头。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSecretEntry {
    /// 键名（环境变量名或 HTTP 头名）。
    pub key: String,
    /// 值形态。
    pub value: McpSecretInput,
}

/// 新增或更新一个 MCP 服务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerUpsert {
    /// 服务名（工具面里的 `server` 标识）。
    pub name: String,
    /// 传输类别。
    pub transport: McpTransportView,
    /// stdio 可执行文件。
    pub command: String,
    /// stdio 参数表。
    pub args: Vec<String>,
    /// stdio 工作目录（空 = 继承守护进程）。
    pub cwd: String,
    /// stdio 环境变量。
    pub env: Vec<McpSecretEntry>,
    /// HTTP 端点。
    pub url: String,
    /// HTTP 请求头。
    pub headers: Vec<McpSecretEntry>,
    /// 工具白名单；`Some([])` 表示一律拒绝，`None` 表示放行全部。
    pub tools: Option<Vec<String>>,
    /// 单次调用默认超时（秒）。
    pub default_timeout_secs: u64,
    /// 单服并发上限。
    pub max_concurrent_calls: u32,
    /// 是否启用。
    pub enabled: bool,
}

/// 服务名长度上限。
pub const MAX_SERVER_NAME_CHARS: usize = 64;

/// 白名单条目数上限。
pub const MAX_TOOL_ALLOWLIST: usize = 256;

/// 单次调用超时上限（秒）。
pub const MAX_CALL_TIMEOUT_SECS: u64 = 3600;

/// 单服并发上限。
pub const MAX_CONCURRENT_CALLS: u32 = 16;

fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_SERVER_NAME_CHARS
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && name != "."
        && name != ".."
}

fn valid_secret_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

fn secret_ref_name(value: &str) -> Option<&str> {
    let inner = value.strip_prefix("${secret:")?.strip_suffix('}')?;
    (!inner.is_empty()).then_some(inner)
}

impl McpSecretEntry {
    /// 校验单条键值。
    pub fn validate(&self) -> Result<(), String> {
        if !valid_secret_key(&self.key) {
            return Err(format!(
                "MCP 条目键名 {:?} 非法（仅允许 ASCII 字母数字与 `-` / `_`）",
                self.key
            ));
        }
        match &self.value {
            McpSecretInput::Plain(text) => {
                if text.contains('\0') {
                    return Err(format!("MCP 条目 {:?} 的值含 NUL 字节", self.key));
                }
            }
            McpSecretInput::SecretPlaintext(text) => {
                if text.trim().is_empty() {
                    return Err(format!("MCP 密钥 {:?} 为空；请改为删除该条目", self.key));
                }
                if text.contains('\0') {
                    return Err(format!("MCP 密钥 {:?} 含 NUL 字节", self.key));
                }
            }
            McpSecretInput::KeepSecretRef(text) => {
                if secret_ref_name(text).is_none() {
                    return Err(format!(
                        "MCP 条目 {:?}: KeepSecretRef 必须形如 ${{secret:<name>}}，收到 {text:?}",
                        self.key
                    ));
                }
            }
        }
        Ok(())
    }
}

impl McpServerUpsert {
    /// 契约级校验：任何一条不过都必须在触碰磁盘前拒绝（Fail-Closed）。
    pub fn validate(&self) -> Result<(), String> {
        if !valid_server_name(&self.name) {
            return Err(format!(
                "MCP 服务名 {:?} 非法（1..={MAX_SERVER_NAME_CHARS} 个 ASCII 字母数字/`-`/`_`/`.`，且不得为 `.` 或 `..`）",
                self.name
            ));
        }
        if self.default_timeout_secs == 0 || self.default_timeout_secs > MAX_CALL_TIMEOUT_SECS {
            return Err(format!(
                "MCP 服务 {:?}: default_timeout_secs 必须在 1..={MAX_CALL_TIMEOUT_SECS}，收到 {}",
                self.name, self.default_timeout_secs
            ));
        }
        if self.max_concurrent_calls == 0 || self.max_concurrent_calls > MAX_CONCURRENT_CALLS {
            return Err(format!(
                "MCP 服务 {:?}: max_concurrent_calls 必须在 1..={MAX_CONCURRENT_CALLS}，收到 {}",
                self.name, self.max_concurrent_calls
            ));
        }
        match self.transport {
            McpTransportView::Stdio => {
                if self.command.trim().is_empty() {
                    return Err(format!("MCP 服务 {:?}: stdio 必须提供 command", self.name));
                }
                if !self.url.trim().is_empty() {
                    return Err(format!(
                        "MCP 服务 {:?}: stdio 与 url 互斥",
                        self.name
                    ));
                }
            }
            McpTransportView::Http => {
                if !self.command.trim().is_empty() {
                    return Err(format!(
                        "MCP 服务 {:?}: http 与 command 互斥",
                        self.name
                    ));
                }
                let url = self.url.trim();
                if !(url.starts_with("http://")
                    || url.starts_with("https://")
                    || url.starts_with("unix://"))
                {
                    return Err(format!(
                        "MCP 服务 {:?}: url 必须以 http:// 、https:// 或 unix:// 开头，收到 {url:?}",
                        self.name
                    ));
                }
            }
        }
        if self.args.len() > 128 {
            return Err(format!(
                "MCP 服务 {:?}: args 条目数 {} 超过 128",
                self.name,
                self.args.len()
            ));
        }
        if self.args.iter().any(|arg| arg.len() > 4096) {
            return Err(format!("MCP 服务 {:?}: 单个 arg 超过 4096 字节", self.name));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in self.env.iter().chain(self.headers.iter()) {
            entry.validate()?;
            if !seen.insert(entry.key.as_str()) {
                return Err(format!(
                    "MCP 服务 {:?}: 条目键 {:?} 重复（后写覆盖前写的歧义必须显式报错）",
                    self.name, entry.key
                ));
            }
        }
        if let Some(tools) = &self.tools {
            if tools.len() > MAX_TOOL_ALLOWLIST {
                return Err(format!(
                    "MCP 服务 {:?}: 工具白名单 {} 条超过 {MAX_TOOL_ALLOWLIST}",
                    self.name,
                    tools.len()
                ));
            }
            let mut unique = std::collections::BTreeSet::new();
            for tool in tools {
                if tool.trim().is_empty() {
                    return Err(format!(
                        "MCP 服务 {:?}: 工具白名单含空条目（空表请用 tools=[] 表达“全部拒绝”）",
                        self.name
                    ));
                }
                if !unique.insert(tool.trim()) {
                    return Err(format!(
                        "MCP 服务 {:?}: 工具白名单条目 {:?} 重复",
                        self.name, tool
                    ));
                }
            }
        }
        Ok(())
    }
}

/// 工具摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolBrief {
    /// 上游工具名。
    pub name: String,
    /// 描述（可能为空）。
    pub description: String,
    /// 紧凑参数规则。
    pub params: Option<String>,
}

/// 单服务运行视图（**永不携带密钥值**）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerRuntimeView {
    /// 服务名。
    pub name: String,
    /// 传输类别。
    pub transport: McpTransportView,
    /// 来源标签：`local` / `external:<source>` / `plugin:<marketplace>:<plugin>`。
    pub origin: String,
    /// 是否启用。
    pub enabled: bool,
    /// stdio 可执行文件。
    pub command: String,
    /// stdio 参数表。
    pub args: Vec<String>,
    /// stdio 工作目录。
    pub cwd: String,
    /// HTTP 端点。
    pub url: String,
    /// 环境变量键名（只展示键）。
    pub env_keys: Vec<String>,
    /// 请求头键名（只展示键）。
    pub header_keys: Vec<String>,
    /// 工具白名单。
    pub tools: Option<Vec<String>>,
    /// 默认超时（秒）。
    pub default_timeout_secs: u64,
    /// 并发上限。
    pub max_concurrent_calls: u32,
    /// 连接状态。
    pub state: McpConnState,
    /// 在途调用数。
    pub inflight: u32,
    /// 距空闲回收剩余秒数。
    pub idle_secs_left: Option<u64>,
    /// 已缓存工具。
    pub cached_tools: Vec<McpToolBrief>,
    /// 最近一次错误（已脱敏）。
    pub last_error: Option<String>,
}

/// 全局 MCP 运行快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRuntimeSnapshot {
    /// 生效开关（`explicit_enabled` 与单服状态的合成）。
    pub enabled: bool,
    /// 显式全局开关；`None` = 跟随单服状态。
    pub explicit_enabled: Option<bool>,
    /// 是否自动复用外部宿主配置。
    pub import_external: bool,
    /// 空闲回收秒数（0 = 永不回收）。
    pub idle_shutdown_secs: u64,
    /// 全部已配置服务。
    pub servers: Vec<McpServerRuntimeView>,
}

/// 探活回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpProbeOutcome {
    /// 服务名。
    pub server: String,
    /// 是否成功。
    pub ok: bool,
    /// 握手耗时（毫秒）。
    pub elapsed_ms: u64,
    /// 发现的工具数。
    pub tool_count: u32,
    /// 失败原因（已脱敏）。
    pub error: Option<String>,
    /// 脱敏后的 stderr 尾部（≤ 4 KiB）。
    pub stderr_tail: String,
}

/// 外部宿主候选服务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpExternalCandidate {
    /// 来源标识（`codex` / `claude` / `opencode`）。
    pub source: String,
    /// 外部宿主内的原始名。
    pub name: String,
    /// 导入后建议名。
    pub suggested_name: String,
    /// 传输类别。
    pub transport: McpTransportView,
    /// 一行摘要（命令或 URL，已脱敏）。
    pub summary: String,
    /// 同名服务是否已在配置中。
    pub already_present: bool,
}

/// 外部扫描结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpExternalScan {
    /// 候选列表。
    pub candidates: Vec<McpExternalCandidate>,
    /// 实际扫描过的路径。
    pub scanned_paths: Vec<String>,
}

/// 导入回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportOutcome {
    /// 已导入的服务名。
    pub imported: Vec<String>,
    /// 因同名已存在而跳过的服务名。
    pub skipped: Vec<String>,
    /// 因非法被拒绝的条目（`name: reason`）。
    pub rejected: Vec<String>,
}

/// MCP 域请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpRequest {
    /// 读取全局快照。
    ListStatus,
    /// 新增或更新一个服务。
    UpsertServer {
        /// 服务载体。
        server: McpServerUpsert,
    },
    /// 删除一个服务。
    DeleteServer {
        /// 服务名。
        name: String,
    },
    /// 单服启停。
    SetServerEnabled {
        /// 服务名。
        name: String,
        /// 目标状态。
        enabled: bool,
    },
    /// 探活并刷新工具缓存。
    ProbeServer {
        /// 服务名。
        name: String,
    },
    /// 断开连接（保留配置）。
    DisconnectServer {
        /// 服务名。
        name: String,
    },
    /// 扫描外部宿主配置。
    ScanExternal,
    /// 导入指定外部服务。
    ImportExternal {
        /// 外部原始名。
        names: Vec<String>,
    },
}

/// MCP 域回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpResponse {
    /// 全局快照。
    Status(McpRuntimeSnapshot),
    /// 单服视图（新增/更新后回显）。
    Server(McpServerRuntimeView),
    /// 已删除。
    Deleted {
        /// 服务名。
        name: String,
    },
    /// 已切换启停。
    Enabled {
        /// 服务名。
        name: String,
        /// 目标状态。
        enabled: bool,
    },
    /// 探活结果。
    Probe(McpProbeOutcome),
    /// 已断开。
    Disconnected {
        /// 服务名。
        name: String,
    },
    /// 外部扫描结果。
    External(McpExternalScan),
    /// 导入结果。
    Imported(McpImportOutcome),
}