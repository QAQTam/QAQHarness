//! 准确错误契约 `ToolFailure`（ADR-0049 §决策二）：显式阶段归属 + 稳定机器码
//! + 封闭强类型 `ErrorDetail` + 三面分级可见性。
//!
//! 三面分级：
//! - **模型面** [`project_model_failure`]：`stage + code + detail + hint`，
//!   物理剔除 `internal_cause_chain`（凭据/宿主路径/errno 不出内核）；
//! - **前端面**：`ErrorDetail` 本身即强类型错误卡（V3 `postcard` 直通，零正则）；
//! - **审计面**：完整 `ToolFailure`（含 `internal_cause_chain`）。

use serde::{Deserialize, Serialize};

/// 失败发生阶段（10 阶段闭集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorStage {
    /// 注册表构建/查找失败。
    Registry,
    /// 策略拒绝（白名单/权限策略，未执行任何副作用）。
    Policy,
    /// wire 参数强类型解码失败。
    ArgsDecode,
    /// 人工审批拒绝或权限闸拒绝。
    Permission,
    /// OS 沙箱拦截。
    Sandbox,
    /// 调度器自身失败（含波次短路）。
    Scheduler,
    /// 执行期失败（工具逻辑/IO/上游协议）。
    Execution,
    /// 超时。
    Timeout,
    /// 取消（用户/令牌）。
    Cancelled,
    /// 传输层失败（MCP/网络传输）。
    Transport,
    /// 资源护栏击杀（systemd scope MemoryMax / Job Object / oom_score_adj 靶标）。
    Resource,
}

/// 稳定机器码（`^[a-z][a-z0-9_]*$`，≤ 48 字符；P4-C JS 契约的 `code: string`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolErrorCode(String);

impl ToolErrorCode {
    /// 构造并校验；非法码 panic（内置常量构造路径，拼写错误应在测试期爆出）。
    pub fn new(raw: &str) -> Self {
        Self::try_new(raw).expect("ToolErrorCode must be a valid snake_case atom")
    }

    /// 非抛出版。
    pub fn try_new(raw: &str) -> Result<Self, String> {
        let valid = !raw.is_empty()
            && raw.len() <= 48
            && raw.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && raw
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid ToolErrorCode: {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    // ── 内置码（与 `ErrorDetail` 变体一一对应）────────────────────────
    pub fn field_violation() -> Self {
        Self::new("field_violation")
    }
    pub fn text_mismatch() -> Self {
        Self::new("text_mismatch")
    }
    pub fn path_outside_workspace() -> Self {
        Self::new("path_outside_workspace")
    }
    pub fn sandbox_blocked() -> Self {
        Self::new("sandbox_blocked")
    }
    pub fn policy_denied() -> Self {
        Self::new("policy_denied")
    }
    pub fn process_exited() -> Self {
        Self::new("process_exited")
    }
    pub fn skipped_after_prior_failure() -> Self {
        Self::new("skipped_after_prior_failure")
    }
    pub fn mcp_fault() -> Self {
        Self::new("mcp_fault")
    }
    pub fn blob_store_fault() -> Self {
        Self::new("blob_store_fault")
    }
    pub fn resource_missing() -> Self {
        Self::new("resource_missing")
    }
    /// 资源护栏击杀（D1-2 层 3 / ADR-0051）。
    pub fn resource_oom_killed() -> Self {
        Self::new("resource_oom_killed")
    }
    pub fn io_fault() -> Self {
        Self::new("io_fault")
    }
    pub fn timeout() -> Self {
        Self::new("timeout")
    }
    pub fn cancelled() -> Self {
        Self::new("cancelled")
    }
    pub fn registry_duplicate() -> Self {
        Self::new("registry_duplicate")
    }
}

impl std::fmt::Display for ToolErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// MCP 故障细类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpFaultKind {
    /// Server 未授权或不存在。
    ServerUnknown,
    /// 上游清单中无此工具名。
    ToolUnknown,
    /// 上游返回错误。
    UpstreamError,
    /// 上游超时（含取消宽限耗尽）。
    Timeout,
    /// 用户/策略拒绝。
    Denied,
}

/// 封闭强类型错误明细（前端错误卡直通；禁 `serde_json::Value`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorDetail {
    /// 参数字段违例。
    FieldViolation { field: String, reason: String },
    /// edit/apply_patch 内容锚失配。
    TextMismatch { path: String, reason: String },
    /// 路径越界（workspace 外）。
    PathOutsideWorkspace { path: String },
    /// 沙箱拦截。
    SandboxBlocked { reason: String },
    /// 策略/权限拒绝。
    PolicyDenied { reason: String },
    /// 进程退出（非零或信号）。
    ProcessExited { exit_code: i32 },
    /// 波次短路：前序写/独占调用失败后本调用被跳过。
    SkippedAfterFailure { cause_call_id: String },
    /// MCP 网关故障。
    McpFault {
        server: String,
        tool: String,
        kind: McpFaultKind,
    },
    /// Blob 存储故障。
    BlobStoreFault { reason: String },
    /// 目标资源不存在。
    ResourceMissing { path: String },
    /// 一般 IO 故障。
    IoFault { reason: String },
    /// 资源护栏击杀（D1-2 层 3：scope unit / Job / oom_score_adj 靶标）。
    ResourceOom {
        /// scope unit 名 / job 标识 / `"process"`。
        scope: String,
        /// 峰值 RSS（kernel ≥ 5.19 memory.peak 或会话自跟踪）。
        peak_rss_bytes: Option<u64>,
    },
}

/// 准确失败契约。终态产出（`Err` 通道）唯一形态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFailure {
    /// 阶段归属。
    pub stage: ErrorStage,
    /// 稳定机器码。
    pub code: ToolErrorCode,
    /// 是否值得重试（决策输入，不做自动重试）。
    pub retryable: bool,
    /// 封闭强类型明细（三面共用）。
    pub detail: ErrorDetail,
    /// 面向恢复的提示（模型面可见）。
    pub recovery_hint: Option<String>,
    /// **仅审计面可见**：底层 Error 链/errno/宿主细节；模型与前端投影物理剔除。
    pub internal_cause_chain: Vec<String>,
}

impl ToolFailure {
    /// 最短构造：默认不可重试、无链。
    pub fn new(stage: ErrorStage, code: ToolErrorCode, detail: ErrorDetail) -> Self {
        Self {
            stage,
            code,
            retryable: false,
            detail,
            recovery_hint: None,
            internal_cause_chain: Vec::new(),
        }
    }

    /// 标记可重试。
    #[must_use]
    /// D1-2 层 3：资源护栏 OOM 失败卡构造（恒 retryable，recovery_hint 给
    /// 降级建议——把「换招重跑」交给 LLM 自主完成）。
    pub fn resource_oom(scope: &str, peak: Option<u64>, hint: &str) -> Self {
        Self::new(
            ErrorStage::Resource,
            ToolErrorCode::resource_oom_killed(),
            ErrorDetail::ResourceOom {
                scope: scope.to_owned(),
                peak_rss_bytes: peak,
            },
        )
        .as_retryable()
        .with_hint(hint)
    }

    pub fn as_retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// 附加恢复提示。
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.recovery_hint = Some(hint.into());
        self
    }

    /// 附加审计面底层原因（模型/前端投影物理剔除）。
    #[must_use]
    pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
        self.internal_cause_chain.push(cause.into());
        self
    }

    /// **仅审计面可见**完整文本（含 `internal_cause_chain`）；严禁直返模型或 UI 面。
    pub fn audit_text(&self) -> String {
        let mut text = format!(
            "stage={:?} code={} retryable={} detail={:?}",
            self.stage, self.code, self.retryable, self.detail
        );
        for cause in &self.internal_cause_chain {
            text.push_str(&format!("\n  caused by: {cause}"));
        }
        text
    }
}

/// 模型面脱敏投影（物理无 `internal_cause_chain` 字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelToolFailure {
    pub stage: ErrorStage,
    pub code: ToolErrorCode,
    pub retryable: bool,
    pub detail: ErrorDetail,
    pub recovery_hint: Option<String>,
}

impl ModelToolFailure {
    /// 面向模型/前端的脱敏文本（物理不含 `internal_cause_chain`）。
    pub fn model_text(&self) -> String {
        let base = format!(
            "stage={:?} code={} retryable={} detail={:?}",
            self.stage, self.code, self.retryable, self.detail
        );
        match &self.recovery_hint {
            Some(hint) if !hint.is_empty() => format!("{base}\nHint: {hint}"),
            _ => base,
        }
    }
}

/// 三面分级投影：模型面。
pub fn project_model_failure(failure: &ToolFailure) -> ModelToolFailure {
    ModelToolFailure {
        stage: failure.stage,
        code: failure.code.clone(),
        retryable: failure.retryable,
        detail: failure.detail.clone(),
        recovery_hint: failure.recovery_hint.clone(),
    }
}

// ── P5-0 冻结：V3 前端面脱敏错误卡（v4.10 spec §1.3）──

/// V3 前端面脱敏错误卡（与 `qaqh-ringing-v3::stream::ToolFailureView` 同型，
/// 供下游逐字段直填线缆 DTO；物理无 `internal_cause_chain`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V3ToolFailure {
    /// 失败阶段（稳定 snake_case，如 `policy`）。
    pub stage: String,
    /// 稳定机器码。
    pub code: String,
    /// 是否值得重试。
    pub retryable: bool,
    /// 脱敏摘要（由 `ErrorDetail` 生成，物理排除内部原因链）。
    pub summary: String,
    /// 面向恢复的提示。
    pub recovery_hint: Option<String>,
}

/// `ErrorStage` → 稳定 snake_case（显式枚举映射，不依赖 `Debug` 的派生稳定性）。
fn stage_code(stage: ErrorStage) -> &'static str {
    match stage {
        ErrorStage::Registry => "registry",
        ErrorStage::Policy => "policy",
        ErrorStage::ArgsDecode => "args_decode",
        ErrorStage::Permission => "permission",
        ErrorStage::Sandbox => "sandbox",
        ErrorStage::Scheduler => "scheduler",
        ErrorStage::Execution => "execution",
        ErrorStage::Timeout => "timeout",
        ErrorStage::Cancelled => "cancelled",
        ErrorStage::Transport => "transport",
        ErrorStage::Resource => "resource",
    }
}

/// `ErrorDetail` → 脱敏摘要文本。明细载荷本就是模型面安全内容
/// （`project_model_failure` 同源），内部原因链在类型上不可达。
fn detail_summary(detail: &ErrorDetail) -> String {
    match detail {
        ErrorDetail::FieldViolation { field, reason } => {
            format!("field violation `{field}`: {reason}")
        }
        ErrorDetail::TextMismatch { path, reason } => {
            format!("text anchor mismatch at {path}: {reason}")
        }
        ErrorDetail::PathOutsideWorkspace { path } => format!("path outside workspace: {path}"),
        ErrorDetail::SandboxBlocked { reason } => format!("sandbox blocked: {reason}"),
        ErrorDetail::PolicyDenied { reason } => format!("denied by permission policy: {reason}"),
        ErrorDetail::ProcessExited { exit_code } => format!("process exited with code {exit_code}"),
        ErrorDetail::SkippedAfterFailure { cause_call_id } => {
            format!("skipped after failure of call {cause_call_id}")
        }
        ErrorDetail::McpFault {
            server,
            tool,
            kind,
        } => format!("mcp fault at {server}/{tool}: {kind:?}"),
        ErrorDetail::BlobStoreFault { reason } => format!("blob store fault: {reason}"),
        ErrorDetail::ResourceMissing { path } => format!("resource missing: {path}"),
        ErrorDetail::ResourceOom { scope, peak_rss_bytes } => {
            let peak = peak_rss_bytes
                .map(|bytes| format!(" (peak {:.2} GiB)", bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
                .unwrap_or_default();
            format!("process tree exceeded memory limit (scope={scope}){peak}")
        }
        ErrorDetail::IoFault { reason } => format!("io fault: {reason}"),
    }
}

/// V3 前端面投影（纯函数）：从模型面 [`ModelToolFailure`] 生成脱敏摘要，
/// **物理排除** `internal_cause_chain`（仅审计面可见）。
pub fn project_v3_failure(failure: &ToolFailure) -> V3ToolFailure {
    let model = project_model_failure(failure);
    V3ToolFailure {
        stage: stage_code(model.stage).to_owned(),
        code: model.code.as_str().to_owned(),
        retryable: model.retryable,
        summary: detail_summary(&model.detail),
        recovery_hint: model.recovery_hint,
    }
}
