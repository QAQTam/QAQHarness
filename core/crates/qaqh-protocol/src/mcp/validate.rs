//! MCP 契约纯校验逻辑（不定义任何线缆 DTO，不参与 `PROTOCOL_FINGERPRINT` 计算）。

use super::{McpSecretEntry, McpSecretInput, McpServerUpsert, McpTransportView};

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
