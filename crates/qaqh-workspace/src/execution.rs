//! Authorized tool execution and context-aware admission（v4.9 P4-4 终局形态）。
//!
//! v1 `ErasedTool` 执行路径（prepare/finalize 三阶段 + tool_side_fold）已随
//! v1 SDK 处决。唯一执行入口是 [`dispatch_authorized_v2`]：授权核验、
//! high-risk 审计对等（quarantine 检查 + ToolIntent 屏障 + before/after
//! 内容指纹）与波次调度全部落在 v2 注册表上。

use crate::authorization::{Admission, AuthorizedToolCall, ToolInvocation, admit};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::permission::PermissionLevel;
use crate::tool_api::{CancellationToken, SandboxMode, ToolCallContext, ToolCallSource};

/// exec 输出字符上限（原 `tool_side_fold::StandardPolicy` 的单一缺省档，
/// 随 fold policy 迁移到执行入口；工具显式 `max_output_chars` 仍可覆盖）。
pub(crate) const EXEC_MAX_OUTPUT_CHARS: u32 = 32_000;

/// Return type for tool execution.
#[derive(Debug)]
pub struct ToolExecResult {
    pub content: String,
    pub success: bool,
    pub result: crate::ToolOutputPayload,
    pub code_delta: Option<qaqh_types::CodeDeltaRecord>,
    pub effects: Vec<crate::ToolEffect>,
    /// 契约终态(spec §4.2):typed 执行器(执行会话类工具)直接给出
    /// completed/yielded/failed 等事实;None 时按 success/error 派生。
    /// 不再从模型正文 JSON 推断任何状态。
    pub outcome: Option<qaqh_types::ToolCallOutcome>,
    /// V3 前端面强类型视图（P5-2 spec §2：`ToolSettlement.view` 的权威来源，
    /// 经 `dispatch_authorized_v2_with_causal` 直接透传，禁止恒传 None）。
    pub view: Option<qaqh_tool_core::v2::V3ToolView>,
    /// V3 前端面脱敏失败卡（v2 失败终态直携；拒绝类终态的失败卡由
    /// agent-runtime 结算面统一生产）。
    pub failure: Option<qaqh_tool_core::v2::V3ToolFailure>,
}

/// wire 投影边界的工具结果载荷构造单点（v4.10 P5-2→P5-4）：agent-runtime 只
/// 透传模型文本与成败，`ToolOutputPayload` 的构造收敛在本模块。
pub fn wire_tool_result(text: &str, ok: bool) -> qaqh_types::ToolOutputPayload {
    if ok {
        qaqh_types::ToolOutputPayload::ok(text)
    } else {
        qaqh_types::ToolOutputPayload::error(text)
    }
}

/// Parse, admit, and execute a call under an explicit [`ToolCtx`](crate::runtime::ToolCtx)
/// (PR-3-2): serve / CLI / tests assemble the context per call instead of
/// pre-mutating ambient state. v4.9 P4-4：执行走 v2 调度（async）。
pub async fn execute_with_context(
    name: &str,
    args: &str,
    tool_call_id: &str,
    progress_tx: Option<crate::ExecProgressSender>,
    ctx: &crate::runtime::ToolCtx,
) -> ToolExecResult {
    let started = Instant::now();
    // Fail closed：显式上下文缺会话等价于旧“runtime 未初始化”。
    // （无会话 = 无主体身份，拒绝事件无从归属，不落审计。）
    if ctx.session_id.is_empty() {
        return failure(name, crate::ToolError::RuntimeNotInitialized);
    }
    let call_id = if tool_call_id.is_empty() {
        format!(
            "agent_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        )
    } else {
        tool_call_id.to_string()
    };
    let resolved_name = name.to_owned();
    let args: serde_json::Value = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(error) => {
            let error = crate::ToolError::InvalidArgs {
                message: error.to_string(),
            };
            let audit_invocation = ToolInvocation {
                session_id: ctx.session_id.clone(),
                call_id,
                tool_name: resolved_name.clone(),
                args: serde_json::Value::Null,
                category: crate::runtime::lookup_category(&resolved_name)
                    .unwrap_or(crate::permission::ToolCategory::Write),
            };
            audit_rejected(
                &audit_invocation,
                "rejected",
                error.code(),
                Some(&error.to_string()),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::Subagent)),
                started,
            );
            return failure(&resolved_name, error);
        }
    };
    // workspace/sandbox 显式来自 ToolCtx——不再读写任何线程态。
    let workspace_root = match ctx.workspace_root.as_deref() {
        Some(root) if !root.is_empty() && root != "." => {
            crate::permission::resolve_target_path(std::path::PathBuf::from(root))
        }
        _ => crate::runtime::active_workspace_root(),
    };
    // 能力类别来自 handler 声明（单一事实源）；查不到时保守回退 Write。
    let category = crate::runtime::lookup_category(&resolved_name)
        .unwrap_or(crate::permission::ToolCategory::Write);
    let invocation = ToolInvocation {
        session_id: ctx.session_id.clone(),
        call_id,
        tool_name: resolved_name.clone(),
        args,
        category,
    };
    // admit 消费 invocation；拒绝路径需要完整授权快照来落审计。
    let audit_invocation = invocation.clone();

    match admit(
        invocation,
        ctx.permission_level,
        &workspace_root,
        &HashSet::new(),
    ) {
        Admission::Authorized(authorized) => {
            // 显式上下文的收口：直接把它落成 `ToolCallContext`（sandbox 从
            // ToolCtx 显式到达）。
            let permission_level = PermissionLevel::from_u8(ctx.permission_level);
            let context_workspace = {
                if ctx.workspace_root.is_none() || ctx.workspace_root.as_deref() == Some(".") {
                    authorized.workspace_root().to_path_buf()
                } else {
                    workspace_root.clone()
                }
            };
            let mut context = ToolCallContext {
                call_id: authorized.call_id().to_string(),
                session_id: ctx.session_id.clone(),
                workspace_root: context_workspace.clone(),
                permission_level,
                sandbox: ctx.sandbox.unwrap_or(SandboxMode::Main),
                sandbox_spec: crate::tool_api::SandboxSpec::for_permission(
                    context_workspace,
                    permission_level,
                    true,
                ),
                exec_default_shell: None,
                exec_max_output_chars: None,
                timeout: Duration::ZERO,
                cancellation: CancellationToken::new(),
                exec_progress: progress_tx,
                exec_host: None,
                official_web: None,
                source: ToolCallSource::Model,
            };
            context.exec_max_output_chars = Some(EXEC_MAX_OUTPUT_CHARS);
            // serve/CLI 面走进程快照 manager（v2-only 基础面）。
            if let Some(manager) = crate::runtime::process_manager_arc() {
                return dispatch_authorized_v2(authorized, context, &manager)
                    .await
                    .unwrap_or_else(|| {
                        failure(
                            &resolved_name,
                            crate::ToolError::UnknownTool {
                                name: resolved_name.clone(),
                            },
                        )
                    });
            }
            failure(&resolved_name, crate::ToolError::RuntimeNotInitialized)
        }
        Admission::ApprovalRequired(challenge) => {
            let error = crate::ToolError::PermissionDenied {
                reason: challenge.reason().to_string(),
            };
            audit_rejected(
                &audit_invocation,
                "challenge_required",
                error.code(),
                Some(challenge.reason()),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::Subagent)),
                started,
            );
            failure(&resolved_name, error)
        }
        Admission::Denied(reason) => {
            let error = crate::ToolError::PermissionDenied {
                reason: reason.clone(),
            };
            audit_rejected(
                &audit_invocation,
                "rejected",
                error.code(),
                Some(&reason),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::Subagent)),
                started,
            );
            failure(&resolved_name, error)
        }
    }
}

/// 记录一条"未进入执行"的拒绝事件（v1 CSV + v2 账本双写）。
///
/// 拒绝路径没有 `ToolResult`：错误码/原因由调用方给出，主体/工具面从
/// 授权快照提取。写失败只记日志——审计写入失败不改变工具调用结果，
/// fail-closed 策略属配置层，另行接线。
fn audit_rejected(
    invocation: &ToolInvocation,
    outcome: &str,
    error_code: &str,
    reason: Option<&str>,
    permission_level: Option<u8>,
    sandbox: bool,
    started: Instant,
) {
    let entry = crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::audit::v2::AuditKind::ToolRejected,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some(error_code.to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name: None,
        decision: Some(outcome.to_string()),
        // 原因上界 512 字符：账本可读性与磁盘占用保护（截断标记不必要——
        // 结构上仍是前缀，verify 只校验链）。
        decision_reason: reason.map(|text| text.chars().take(512).collect::<String>()),
        sandbox,
        objects: Vec::new(),
        causal: crate::audit::v2::CausalMeta {
            tool_origin: Some(crate::audit::v2::ToolOrigin::Native),
            terminal: Some(crate::audit::v2::TerminalState::Rejected),
            ..Default::default()
        },
    };
    if let Err(e) = crate::audit::append_audit(&entry) {
        log::error!(
            "audit: append rejected event for {} failed: {e}",
            invocation.tool_name
        );
    }
}

fn failure(_name: &str, error: crate::ToolError) -> ToolExecResult {
    ToolExecResult {
        content: error.to_string(),
        success: false,
        result: error.into_result(),
        code_delta: None,
        effects: Vec::new(),
        outcome: None,
        view: None,
        failure: None,
    }
}

// ── v4.9 P4-4：ToolDispatcher 唯一执行入口 ──────────────────────────────

/// 回合与冻结面因果头种子（由 `agent-runtime` 从当前 turn 与冻结状态传入）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditCausalSeed {
    pub turn_id: Option<String>,
    pub frozen_surface_hash: Option<String>,
    pub policy_hash: Option<String>,
}

fn tool_origin_for(name: &str, args: &serde_json::Value) -> crate::audit::v2::ToolOrigin {
    if name == "mcp_call" {
        let server = args
            .get("server")
            .and_then(|v| v.as_str())
            .unwrap_or("<unknown>")
            .to_string();
        let tool = args
            .get("tool")
            .and_then(|v| v.as_str())
            .unwrap_or("<unknown>")
            .to_string();
        return crate::audit::v2::ToolOrigin::Mcp { server, tool };
    }
    crate::audit::v2::ToolOrigin::Native
}

fn effective_name_for(origin: &crate::audit::v2::ToolOrigin) -> Option<String> {
    match origin {
        crate::audit::v2::ToolOrigin::Native => None,
        crate::audit::v2::ToolOrigin::Mcp { tool, .. } => Some(tool.clone()),
    }
}

fn causal_meta_for(
    seed: &AuditCausalSeed,
    invocation: &ToolInvocation,
    terminal: Option<crate::audit::v2::TerminalState>,
    artifact_blobs: Vec<crate::audit::v2::BlobRef>,
    resources: Vec<crate::audit::v2::ResourceAudit>,
) -> crate::audit::v2::CausalMeta {
    crate::audit::v2::CausalMeta {
        turn_id: seed.turn_id.clone(),
        tool_origin: Some(tool_origin_for(&invocation.tool_name, &invocation.args)),
        frozen_surface_hash: seed.frozen_surface_hash.clone(),
        policy_hash: seed.policy_hash.clone(),
        artifact_blobs,
        resources,
        terminal,
        ..Default::default()
    }
}

fn artifact_blobs_for(
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
) -> Vec<crate::audit::v2::BlobRef> {
    facts
        .blobs
        .iter()
        .map(|(hash, len)| crate::audit::v2::BlobRef {
            hash: hash.to_hex(),
            len: *len,
        })
        .collect()
}

fn resource_audits_for(
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    objects: &[crate::audit::v2::AuditObject],
) -> Vec<crate::audit::v2::ResourceAudit> {
    facts
        .resources
        .iter()
        .map(|resource| {
            let obj = objects.iter().find(|item| item.path == resource.key);
            crate::audit::v2::ResourceAudit {
                op: match resource.op {
                    qaqh_tool_core::v2::AuditResourceOp::Read => "read",
                    qaqh_tool_core::v2::AuditResourceOp::Write => "write",
                    qaqh_tool_core::v2::AuditResourceOp::Delete => "delete",
                    qaqh_tool_core::v2::AuditResourceOp::Network => "network",
                    qaqh_tool_core::v2::AuditResourceOp::OpaqueExec => "opaque_exec",
                }
                .to_string(),
                key: resource.key.clone(),
                before_sha: obj.and_then(|item| item.before_sha.clone()),
                after_sha: obj.and_then(|item| item.after_sha.clone()),
            }
        })
        .collect()
}

/// 波次短路跳过审计（前序写/独占失败后记录 `TerminalState::Skipped`）。
pub fn audit_batch_skipped(
    invocation: &ToolInvocation,
    cause_call_id: &str,
    permission_level: Option<u8>,
    sandbox: bool,
    causal: AuditCausalSeed,
) {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let entry = crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "skipped".to_string(),
        elapsed_ms: 0,
        kind: crate::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some("batch_short_circuit".to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name,
        decision: Some("terminal".to_string()),
        decision_reason: Some(format!("skipped after write/exclusive failure in call {cause_call_id}")),
        sandbox,
        objects: Vec::new(),
        causal: crate::audit::v2::CausalMeta {
            turn_id: causal.turn_id,
            tool_origin: Some(origin),
            frozen_surface_hash: causal.frozen_surface_hash,
            policy_hash: causal.policy_hash,
            terminal: Some(crate::audit::v2::TerminalState::Skipped {
                cause_call_id: cause_call_id.to_string(),
            }),
            ..Default::default()
        },
    };
    if let Err(error) = crate::audit::append_audit(&entry) {
        log::error!(
            "audit: append skipped event for {} failed: {error}",
            invocation.tool_name
        );
    }
}

/// 注册表驻留工具的 v2 执行入口（ADR-0049 §决策六）。
///
/// 授权核验语义与 v1 入口逐条一致（session/workspace 资源一致性、取消），
/// 核验失败落 `rejected` 审计；high-risk（category ∈ Write/Exec/Net 或
/// `tool_scope.requires_exclusive()`）补齐 v1 审计对等：quarantine 检查、
/// `ToolIntent` durable 屏障（对象路径从声明资源取）、成功/失败落账、
/// 账本追加失败 quarantine。返回 `None` = 注册表未注入或工具不在册
/// （调用方按 unknown tool Fail-Closed）；`Some` = 已终态（含核验拒绝）。
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_authorized_v2(
    call: AuthorizedToolCall,
    context: ToolCallContext,
    manager: &std::sync::Arc<std::sync::Mutex<crate::ToolManager>>,
) -> Option<ToolExecResult> {
    dispatch_authorized_v2_with_causal(call, context, manager, AuditCausalSeed::default()).await
}

/// 携带回合/冻结面因果头种子的 v2 授权调度入口（`agent-runtime` 专用主入口）。
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_authorized_v2_with_causal(
    call: AuthorizedToolCall,
    context: ToolCallContext,
    manager: &std::sync::Arc<std::sync::Mutex<crate::ToolManager>>,
    causal: AuditCausalSeed,
) -> Option<ToolExecResult> {
    use qaqh_tool_core::v2::{
        DispatchCall, FoldPolicy, ToolDispatcher, project_model, project_v3_failure,
        project_v3_view,
    };

    let started = Instant::now();
    let (invocation, mut authorized_resources, authorized_workspace, grant) = call.into_parts();
    let pre_bind_level = Some(context.permission_level as u8).filter(|level| *level > 0);
    let is_subagent_sandbox = matches!(context.sandbox, SandboxMode::Subagent);
    let name = invocation.tool_name.clone();

    // 注册表快照（不在册 → None，调用方按 unknown tool 收口）。
    let registry = {
        let manager = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.native_registry().cloned()
    }?;
    let Some(tool) = registry.snapshot().get(&name) else {
        return None;
    };
    let (category, risk, output_budget) = {
        let spec = tool.spec();
        (spec.category, spec.risk.clone(), spec.output_budget.clone())
    };
    // 调度器是执行层单一事实源：category ∈ {Write, Exec, Net} 或资源边界
    // requires_exclusive()（如 mcp_call）均视为 high-risk，必须走 Intent 屏障。
    let tool_scope = tool.resources(&invocation.args);
    let high_risk = matches!(
        category,
        qaqh_tool_core::permission::ToolCategory::Write
            | qaqh_tool_core::permission::ToolCategory::Exec
            | qaqh_tool_core::permission::ToolCategory::Net
    ) || tool_scope.requires_exclusive();

    // ── 授权核验（与 v1 入口同律；拒绝路径落审计）──
    let reject = |code: &str,
                  reason: String,
                  invocation: &ToolInvocation,
                  terminal: crate::audit::v2::TerminalState| {
        let result = audit_dispatch_terminal(
            invocation,
            started,
            &code,
            &reason,
            pre_bind_level,
            is_subagent_sandbox,
            terminal,
            &causal,
        );
        if let Err(error) = result {
            log::error!(
                "audit: append v2 reject event for {} failed: {error}",
                invocation.tool_name
            );
        }
        let content = if reason.starts_with("[ERROR]") {
            reason.clone()
        } else {
            format!("[ERROR] {reason}")
        };
        ToolExecResult {
            content,
            success: false,
            result: crate::ToolOutputPayload::error_with(code, reason, false, None),
            code_delta: None,
            effects: Vec::new(),
            outcome: None,
            view: None,
            failure: None,
        }
    };
    if invocation.session_id != context.session_id {
        let invocation = invocation.clone();
        return Some(reject(
            "session_mismatch",
            "session mismatch — invocation does not match the execution context".into(),
            &invocation,
            crate::audit::v2::TerminalState::Rejected,
        ));
    }
    let context_workspace = crate::permission::resolve_target_path(context.workspace_root.clone());
    if context_workspace != authorized_workspace {
        let invocation = invocation.clone();
        return Some(reject(
            "workspace_mismatch",
            "workspace mismatch — active workspace changed after authorization".into(),
            &invocation,
            crate::audit::v2::TerminalState::Rejected,
        ));
    }
    let mut current_resources = crate::permission::extract_target_paths_in(
        &invocation.tool_name,
        &invocation.args,
        context.workspace_root.as_path(),
    );
    current_resources.sort();
    current_resources.dedup();
    authorized_resources.sort();
    authorized_resources.dedup();
    if current_resources != authorized_resources {
        let invocation = invocation.clone();
        return Some(reject(
            "resource_mismatch",
            "resource mismatch — declared resources changed after authorization".into(),
            &invocation,
            crate::audit::v2::TerminalState::Rejected,
        ));
    }
    if context.cancellation.is_cancelled() {
        let invocation = invocation.clone();
        return Some(reject(
            "cancelled_before_start",
            "cancelled before dispatch".into(),
            &invocation,
            crate::audit::v2::TerminalState::Cancelled,
        ));
    }

    // 会话文件运行时（账本与工具 handler 同源；before/after 内容指纹）。
    let file_runtime = {
        let manager = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.file_runtime().clone()
    };

    // SafetyPolicy 最后闸门（v1 prepare_req 对等）：文件型 Destructive 工具
    // 出工区阻断 + apply_patch Delete 越界补杀。skip-permissions bypass 下
    // 它仍是进入 handler 前的最后一道安全闸。
    let in_workspace = crate::safety::call_in_workspace(
        &invocation.args,
        &context.workspace_root,
        &risk,
        category,
    );
    if let crate::safety::SafetyVerdict::Block(reason) = crate::safety::SafetyPolicy::evaluate_tool_call(
        &name,
        &invocation.args,
        &context.workspace_root,
        risk,
        in_workspace,
    ) {
        let invocation = invocation.clone();
        return Some(reject(
            "safety_block",
            reason,
            &invocation,
            crate::audit::v2::TerminalState::Rejected,
        ));
    }

    // P4 A1（v1 对等）: high-risk 工具必须先写 durable audit intent；
    // quarantine 未解除或 intent 写失败时不得进入 handler。
    // 声明资源在 move 前快照一次（intent 与结果账本共用同一口径）。
    let declared_resources: Vec<qaqh_tool_core::v2::ResourceAccess> = match tool_scope {
        qaqh_tool_core::v2::ResourceScope::Declared(resources) => resources,
        // Opaque（exec/mcp/code-mode）与 None：无静态可解析对象，账本
        // 由 artifact facts（audit_dispatch_success）承载。
        _ => Vec::new(),
    };
    let audit_objects = |after: bool| -> Vec<crate::audit::v2::AuditObject> {
        declared_resources
            .iter()
            .map(|access| {
                let (kind, path) = match access {
                    qaqh_tool_core::v2::ResourceAccess::NetworkHost { host } => {
                        ("net", host.clone())
                    }
                    access => ("file", access.key().to_string()),
                };
                let before_sha = (!after).then(|| file_runtime.last_hash(&path)).flatten();
                let after_sha = after.then(|| file_runtime.last_hash(&path)).flatten();
                crate::audit::v2::AuditObject {
                    kind: kind.to_string(),
                    path,
                    before_sha,
                    after_sha,
                }
            })
            .collect()
    };
    if high_risk {
        if crate::audit::is_quarantined() {
            return Some(failure(
                &name,
                crate::ToolError::AuditQuarantined {
                    message: "audit store is quarantined; high-risk tool dispatch is blocked"
                        .into(),
                },
            ));
        }
        let origin = tool_origin_for(&name, &invocation.args);
        let intent_effective = effective_name_for(&origin);
        let intent = crate::audit::AuditEntry {
            ts: chrono::Utc::now().to_rfc3339(),
            user: "agent".into(),
            tool: name.clone(),
            action: String::new(),
            args_hash: crate::audit::hash_args(&invocation.args),
            args_bytes: crate::audit::args_size(&invocation.args),
            status: "pending".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            kind: crate::audit::v2::AuditKind::ToolIntent,
            session: invocation.session_id.clone(),
            call_id: invocation.call_id.clone(),
            category: category.as_str().to_string(),
            permission_level: pre_bind_level,
            error_code: None,
            output_bytes: 0,
            retry_count: 0,
            effective_name: intent_effective,
            decision: Some(grant.as_str().to_string()),
            decision_reason: None,
            sandbox: is_subagent_sandbox,
            objects: audit_objects(false),
            causal: causal_meta_for(&causal, &invocation, None, Vec::new(), Vec::new()),
        };
        if let Err(error) = crate::audit::append_audit_intent(&intent) {
            log::error!("audit: intent barrier failed for {name}: {error}");
            return Some(failure(
                &name,
                crate::ToolError::AuditUnavailable {
                    message: format!("audit intent barrier failed: {error}"),
                },
            ));
        }
    }

    // ── 波次调度（单调用；并发/短路语义由 tool-core 反证锁定）──
    // P0-2：exec 输出上限在执行入口显式落进上下文（原 fold policy 的单一档）。
    let mut dispatch_context = context.clone();
    if dispatch_context.exec_max_output_chars.is_none() {
        dispatch_context.exec_max_output_chars = Some(EXEC_MAX_OUTPUT_CHARS);
    }
    let dispatch_call = DispatchCall {
        call_id: invocation.call_id.clone(),
        tool,
        args: invocation.args.clone(),
    };
    let spawned = tokio::spawn(ToolDispatcher::dispatch(
        vec![dispatch_call],
        dispatch_context,
        context.cancellation.clone(),
    ));
    let outcomes = match spawned.await {
        Ok(outcomes) => outcomes,
        Err(join_error) => {
            let invocation = invocation.clone();
            return Some(reject(
                "tool_panicked",
                format!("dispatcher join failed: {join_error}"),
                &invocation,
                crate::audit::v2::TerminalState::Indeterminate {
                    reason: "dispatcher_join_failed".to_string(),
                },
            ));
        }
    };
    let Some(outcome) = outcomes.into_iter().next() else {
        return None;
    };

    match outcome.result {
        Ok(artifact) => {
            let model = project_model(&artifact, &output_budget, &FoldPolicy::default());
            let mut result = crate::ToolOutputPayload::ok(model.text.clone());
            if let qaqh_tool_core::v2::ToolArtifact::ImageArtifact {
                mime,
                image: qaqh_tool_core::v2::ContentRef2::Inline { text },
                ..
            } = &artifact
            {
                result = result.with_image(mime.clone(), text.clone());
            }
            if let qaqh_tool_core::v2::ToolArtifact::FileMutation {
                diff: qaqh_tool_core::v2::ContentRef2::Inline { text },
                ..
            } = &artifact
            {
                result = result.with_diff(text.clone());
            }
            let code_delta = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::FileMutation {
                    path,
                    op,
                    lines_added,
                    lines_removed,
                    ..
                } if *op != qaqh_tool_core::v2::artifact::FileOp::Preview => {
                    let timestamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    Some(qaqh_types::CodeDeltaRecord {
                        timestamp,
                        lines_added: *lines_added as usize,
                        lines_removed: *lines_removed as usize,
                        files_created: usize::from(
                            *op == qaqh_tool_core::v2::artifact::FileOp::Created,
                        ),
                        files_deleted: usize::from(
                            *op == qaqh_tool_core::v2::artifact::FileOp::Deleted,
                        ),
                        file: Some(path.clone()),
                    })
                }
                _ => None,
            };
            let outcome_state = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::ExecOutput {
                    yielded: true,
                    exec_session_id: Some(id),
                    ..
                } => Some(qaqh_types::ToolCallOutcome::Yielded {
                    exec_session_id: qaqh_types::ExecSessionId::new(id.clone()),
                }),
                _ => Some(qaqh_types::ToolCallOutcome::Completed),
            };
            let effects = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::SubagentOp {
                    op: qaqh_tool_core::v2::artifact::SubagentOpKind::Spawned,
                    session_id,
                    name,
                    task_text: Some(task_text),
                    ..
                } => vec![crate::ToolEffect::SubagentSpawned {
                    child_session_id: session_id.clone(),
                    name: name.clone().unwrap_or_else(|| "subagent".to_string()),
                    task_text: task_text.clone(),
                }],
                _ => Vec::new(),
            };
            let facts = qaqh_tool_core::v2::project_audit(&artifact);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            // high-risk 结果账本带 before/after 内容指纹（v1 对等）；追加
            // 失败 → quarantine（结果不可追溯 = 副作用视为不可信）。
            let append = if high_risk {
                audit_high_risk_result(
                    &invocation,
                    &facts,
                    elapsed_ms,
                    pre_bind_level,
                    is_subagent_sandbox,
                    grant.as_str(),
                    audit_objects(true),
                    &causal,
                )
            } else {
                audit_dispatch_success(
                    &invocation,
                    started,
                    pre_bind_level,
                    is_subagent_sandbox,
                    &facts,
                    &causal,
                )
            };
            if let Err(error) = append {
                log::error!("audit: append failed for {name}: {error}");
                if high_risk {
                    let reason =
                        format!("result audit barrier failed after handler execution: {error}");
                    let entry = quarantine_entry(
                        &invocation,
                        &reason,
                        elapsed_ms,
                        pre_bind_level,
                        is_subagent_sandbox,
                        &causal,
                    );
                    if let Err(quarantine_error) = crate::audit::quarantine(&entry, &reason) {
                        log::error!(
                            "audit: quarantine sink failed for {name} after result barrier failure: {quarantine_error}"
                        );
                    }
                    return Some(failure(
                        &name,
                        crate::ToolError::AuditQuarantined { message: reason },
                    ));
                }
            }
            Some(ToolExecResult {
                content: model.text.clone(),
                success: true,
                result,
                code_delta,
                effects,
                outcome: outcome_state,
                // V3 前端面视图：与模型文本同源自同一 artifact（P5-2 spec §2）。
                view: Some(project_v3_view(&artifact)),
                failure: None,
            })
        }
        Err(failure_v2) => {
            // 模型/UI 走脱敏投影（物理剔除 internal_cause_chain）；审计保留完整 causal chain。
            let model_text = qaqh_tool_core::v2::project_model_failure(&failure_v2).model_text();
            let audit_reason = match &failure_v2.recovery_hint {
                Some(hint) if !hint.is_empty() => {
                    format!("{}\nHint: {hint}", failure_v2.audit_text())
                }
                _ => failure_v2.audit_text(),
            };
            let invocation = invocation.clone();
            let terminal = match failure_v2.stage {
                qaqh_tool_core::v2::ErrorStage::Cancelled => {
                    crate::audit::v2::TerminalState::Cancelled
                }
                _ => crate::audit::v2::TerminalState::Failed {
                    stage: format!("{:?}", failure_v2.stage),
                    code: failure_v2.code.as_str().to_string(),
                },
            };
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let append = audit_dispatch_terminal(
                &invocation,
                started,
                failure_v2.code.as_str(),
                &audit_reason,
                pre_bind_level,
                is_subagent_sandbox,
                terminal,
                &causal,
            );
            if let Err(error) = append {
                log::error!("audit: append failed for {name}: {error}");
                if high_risk {
                    let reason =
                        format!("result audit barrier failed after handler execution: {error}");
                    let entry = quarantine_entry(
                        &invocation,
                        &reason,
                        elapsed_ms,
                        pre_bind_level,
                        is_subagent_sandbox,
                        &causal,
                    );
                    if let Err(quarantine_error) = crate::audit::quarantine(&entry, &reason) {
                        log::error!(
                            "audit: quarantine sink failed for {name} after result barrier failure: {quarantine_error}"
                        );
                    }
                    return Some(failure(
                        &name,
                        crate::ToolError::AuditQuarantined { message: reason },
                    ));
                }
            }
            Some(ToolExecResult {
                content: model_text.clone(),
                success: false,
                result: crate::ToolOutputPayload::error_with(
                    failure_v2.code.as_str(),
                    model_text,
                    failure_v2.retryable,
                    failure_v2.recovery_hint.clone(),
                ),
                code_delta: None,
                effects: Vec::new(),
                outcome: None,
                view: None,
                // 脱敏失败卡与模型文本同源（P5-2 spec §2）。
                failure: Some(project_v3_failure(&failure_v2)),
            })
        }
    }
}

/// high-risk 结果账本（v1 对等）：grant/objects/before-after 指纹齐全。
#[allow(clippy::too_many_arguments)]
fn audit_high_risk_result(
    invocation: &ToolInvocation,
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    elapsed_ms: u64,
    permission_level: Option<u8>,
    sandbox: bool,
    decision: &str,
    objects: Vec<crate::audit::v2::AuditObject>,
    causal: &AuditCausalSeed,
) -> Result<(), crate::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let blobs = artifact_blobs_for(facts);
    let resources = resource_audits_for(facts, &objects);
    let entry = crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: facts.artifact_kind.to_string(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "ok".to_string(),
        elapsed_ms,
        kind: crate::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: None,
        output_bytes: facts.total_bytes,
        retry_count: 0,
        effective_name,
        decision: Some(decision.to_string()),
        decision_reason: None,
        sandbox,
        objects,
        causal: causal_meta_for(
            causal,
            invocation,
            Some(crate::audit::v2::TerminalState::Succeeded),
            blobs,
            resources,
        ),
    };
    crate::audit::append_audit(&entry)
}

/// result 审计追加失败后的 quarantine 账目（与结果账本同形态，status=error）。
fn quarantine_entry(
    invocation: &ToolInvocation,
    reason: &str,
    elapsed_ms: u64,
    permission_level: Option<u8>,
    sandbox: bool,
    causal: &AuditCausalSeed,
) -> crate::audit::AuditEntry {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms,
        kind: crate::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some("audit_unavailable".to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name,
        decision: Some("terminal".to_string()),
        decision_reason: Some(reason.chars().take(512).collect::<String>()),
        sandbox,
        objects: Vec::new(),
        causal: causal_meta_for(
            causal,
            invocation,
            Some(crate::audit::v2::TerminalState::Indeterminate {
                reason: "audit_append_failed".to_string(),
            }),
            Vec::new(),
            Vec::new(),
        ),
    }
}

/// v2 调度终态审计（成功与失败共用形态；审计 v2 CausalMeta 直通）。
/// 追加结果返回给调用方（high-risk 路径据此 quarantine）。
#[allow(clippy::too_many_arguments)]
fn audit_dispatch_terminal(
    invocation: &ToolInvocation,
    started: Instant,
    code: &str,
    reason: &str,
    permission_level: Option<u8>,
    sandbox: bool,
    terminal: crate::audit::v2::TerminalState,
    causal: &AuditCausalSeed,
) -> Result<(), crate::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let entry = crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some(code.to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name,
        decision: Some("terminal".to_string()),
        decision_reason: Some(reason.chars().take(512).collect::<String>()),
        sandbox,
        objects: Vec::new(),
        causal: causal_meta_for(causal, invocation, Some(terminal), Vec::new(), Vec::new()),
    };
    crate::audit::append_audit(&entry)
}

/// v2 调度成功审计（artifact facts 直通；blob 引用入存证）。
fn audit_dispatch_success(
    invocation: &ToolInvocation,
    started: Instant,
    permission_level: Option<u8>,
    sandbox: bool,
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    causal: &AuditCausalSeed,
) -> Result<(), crate::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let objects: Vec<crate::audit::v2::AuditObject> = facts
        .resources
        .iter()
        .map(|resource| crate::audit::v2::AuditObject {
            kind: match resource.op {
                qaqh_tool_core::v2::AuditResourceOp::Read => "file",
                qaqh_tool_core::v2::AuditResourceOp::Write => "file",
                qaqh_tool_core::v2::AuditResourceOp::Delete => "file",
                qaqh_tool_core::v2::AuditResourceOp::Network => "net",
                qaqh_tool_core::v2::AuditResourceOp::OpaqueExec => "process",
            }
            .to_string(),
            path: resource.key.clone(),
            before_sha: None,
            after_sha: None,
        })
        .collect();
    let blobs = artifact_blobs_for(facts);
    let resources = resource_audits_for(facts, &objects);
    let entry = crate::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: facts.artifact_kind.to_string(),
        args_hash: crate::audit::hash_args(&invocation.args),
        args_bytes: crate::audit::args_size(&invocation.args),
        status: "ok".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: None,
        output_bytes: facts.total_bytes,
        retry_count: 0,
        effective_name,
        decision: Some("terminal".to_string()),
        decision_reason: None,
        sandbox,
        objects,
        causal: causal_meta_for(
            causal,
            invocation,
            Some(crate::audit::v2::TerminalState::Succeeded),
            blobs,
            resources,
        ),
    };
    crate::audit::append_audit(&entry)
}

// ═══════════════════════════════════════════════════════
// Tests（v4.9 P4-4：v1 路径的授权核验语义以 v2 调度重写；intent/quarantine
// 反证在集成测试 audit_fail_closed.rs 以真实工具 + env 隔离覆盖）
// ═══════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::{Arc, Mutex};

    use qaqh_tool_core::v2::{
        AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceScope, ToolArtifact, ToolDomain,
        ToolSpec,
    };
    use qaqh_tool_core::tool_api::{
        Concurrency, OutputBudget, ToolCapabilities, ToolName,
    };

    fn ctx(session_id: &str, workspace_root: std::path::PathBuf) -> ToolCallContext {
        ToolCallContext {
            call_id: "c-test".to_owned(),
            session_id: session_id.to_owned(),
            workspace_root,
            permission_level: PermissionLevel::SkipPermissions,
            sandbox: SandboxMode::Main,
            sandbox_spec: crate::tool_api::SandboxSpec::for_permission(
                std::path::PathBuf::from("."),
                PermissionLevel::SkipPermissions,
                true,
            ),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        }
    }

    /// 最小 v2 工具桩：返回恒定 ack；category 可调（供 high-risk 审计路径）。
    fn fake_tool(
        name: &'static str,
        category: qaqh_tool_core::permission::ToolCategory,
    ) -> ErasedAsyncTool {
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct FakeArgs {
            #[serde(default)]
            _path: Option<String>,
        }
        struct Fake {
            name: &'static str,
            category: qaqh_tool_core::permission::ToolCategory,
        }
        impl AsyncTool for Fake {
            type Args = FakeArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("static tool name"),
                    domain: ToolDomain::ControlPlane,
                    description: format!("fake tool {}", self.name),
                    routing_hint: None,
                    category: self.category,
                    risk: qaqh_tool_core::ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: Concurrency::Parallel,
                        streaming: false,
                        cancel_grace: Duration::from_secs(1),
                        idempotent: true,
                        workspace_bound: false,
                        interactive: false,
                        image_output: false,
                    },
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(10),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(
                &self,
                _ctx: Arc<ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                Box::pin(std::future::ready(Ok(ToolArtifact::ControlAck {
                    tool: self.name.to_owned(),
                    message: "fake-ok".to_owned(),
                })))
            }
        }
        ErasedAsyncTool::erase(Fake { name, category })
    }

    /// 以 v2 注册表装配 manager（生产装配路径的最小复刻）。
    fn mgr_with(
        tools: Vec<ErasedAsyncTool>,
    ) -> Arc<Mutex<crate::ToolManager>> {
        let mut mgr = crate::ToolManager::new();
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(tools)
            .expect("fake registry must build");
        mgr.install_native_registry(registry);
        Arc::new(Mutex::new(mgr))
    }

    fn invocation_for(
        session: &str,
        call_id: &str,
        name: &str,
        args: serde_json::Value,
        workspace: &std::path::Path,
    ) -> AuthorizedToolCall {
        let category = match name {
            "write_tool" | "exec_tool" => crate::permission::ToolCategory::Write,
            _ => crate::permission::ToolCategory::Read,
        };
        match admit(
            ToolInvocation {
                session_id: session.to_owned(),
                call_id: call_id.to_owned(),
                tool_name: name.to_owned(),
                args,
                category,
            },
            3,
            &crate::permission::resolve_target_path(workspace.to_path_buf()),
            &HashSet::new(),
        ) {
            Admission::Authorized(call) => call,
            _other => panic!("test admission must authorize (got a non-authorized admission)"),
        }
    }

    #[tokio::test]
    async fn unknown_tool_returns_none() {
        let manager = mgr_with(vec![fake_tool("known_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-unknown");
        let call = invocation_for("s1", "c1", "ghost", serde_json::json!({}), &ws);
        // admit 只查 invocation 词汇，不在册工具照样授权；调度层 None 收口。
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager).await;
        assert!(result.is_none(), "unknown registry tool must return None");
    }

    #[tokio::test]
    async fn session_mismatch_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-session");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s2", ws), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("session mismatch"));
        assert!(result.outcome.is_none());
    }

    #[tokio::test]
    async fn workspace_change_after_authorization_is_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-ws-a");
        let other = std::env::temp_dir().join("qaqh-exec-ws-b");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", other), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("workspace mismatch"));
    }

    #[tokio::test]
    async fn resource_mismatch_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-res");
        // 准入按 path=a.txt 快照资源；伪造成相同授权快照 + path=b.txt 的
        // 调用（v1 同款反证构造）→ 调度期资源重算漂移。
        let auth = invocation_for(
            "s1",
            "c1",
            "read_tool",
            serde_json::json!({ "path": "a.txt" }),
            &ws,
        );
        let (invocation, resources, workspace, grant) = auth.into_parts();
        let forged = AuthorizedToolCall::new(
            ToolInvocation {
                session_id: invocation.session_id,
                call_id: invocation.call_id,
                tool_name: invocation.tool_name,
                args: serde_json::json!({ "path": "b.txt" }),
                category: invocation.category,
            },
            resources,
            workspace,
            grant,
        );
        let result = dispatch_authorized_v2(forged, ctx("s1", ws), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("resource mismatch"));
    }

    #[tokio::test]
    async fn explicit_cancellation_is_checked_before_dispatch() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-cancel");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let context = ctx("s1", ws);
        context.cancellation.cancel();
        let result = dispatch_authorized_v2(call, context, &manager)
            .await
            .expect("cancel is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("cancelled before dispatch"));
    }

    #[tokio::test]
    async fn read_only_tool_executes_and_reports_terminal_outcome() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-ok");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("happy path");
        assert!(result.success, "content: {}", result.content);
        // ControlAck 的模型投影带工具名前缀；正文词仍在。
        assert!(result.content.contains("fake-ok"), "content: {}", result.content);
        assert_eq!(
            result.outcome,
            Some(qaqh_types::ToolCallOutcome::Completed)
        );
    }

    #[tokio::test]
    async fn high_risk_tool_passes_intent_barrier_and_executes() {
        // high-risk（Write）反证正路：quarantine 干净 + intent 可写 → 正常
        // 执行并落结果账本。quarantine/intent 失败的 fail-closed 反证在
        // audit_fail_closed.rs（env 隔离 + 真实 write 工具）。
        let manager =
            mgr_with(vec![fake_tool("write_tool", crate::permission::ToolCategory::Write)]);
        let ws = std::env::temp_dir().join("qaqh-exec-highrisk");
        let call = invocation_for("s1", "c1", "write_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("high-risk happy path");
        assert!(result.success, "content: {}", result.content);
    }

    #[tokio::test]
    async fn high_risk_tool_is_blocked_while_quarantined() {
        // 反证：quarantine marker 存在 → high-risk 拒绝。单测隔离目录
        // （audit::audit_dir 的 unit_test_dir）内建 marker，测试后删除——
        // RUST_TEST_THREADS=1 全局串行，无交叉污染窗口。
        let manager =
            mgr_with(vec![fake_tool("write_tool", crate::permission::ToolCategory::Write)]);
        let ws = std::env::temp_dir().join("qaqh-exec-quarantine");
        let call = invocation_for("s1", "c1", "write_tool", serde_json::json!({}), &ws);

        let audit_root = crate::audit::audit_dir();
        std::fs::create_dir_all(&audit_root).expect("audit root");
        let marker = audit_root.join(crate::audit::QUARANTINE_FILE);
        std::fs::write(&marker, r#"{"schema":"qaqh.audit/quarantine/v1"}"#).expect("marker");
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager).await;
        let _ = std::fs::remove_file(&marker);
        let result = result.expect("quarantine block is a terminal Some");
        assert!(!result.success);
        assert!(
            result
                .result
                .error
                .as_ref()
                .expect("quarantine error")
                .code
                .starts_with("audit_quarantined"),
            "error: {:?}",
            result.result.error
        );
    }

    fn custom_tool(
        name: &'static str,
        category: qaqh_tool_core::permission::ToolCategory,
        artifact_fn: impl Fn() -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure>
            + Send
            + Sync
            + 'static,
    ) -> ErasedAsyncTool {
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct DynArgs {
            #[serde(default)]
            server: Option<String>,
            #[serde(default)]
            tool: Option<String>,
        }
        struct DynTool<F> {
            name: &'static str,
            category: qaqh_tool_core::permission::ToolCategory,
            artifact_fn: F,
        }
        impl<F> AsyncTool for DynTool<F>
        where
            F: Fn() -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure>
                + Send
                + Sync
                + 'static,
        {
            type Args = DynArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("static tool name"),
                    domain: ToolDomain::ControlPlane,
                    description: format!("dyn tool {}", self.name),
                    routing_hint: None,
                    category: self.category,
                    risk: qaqh_tool_core::ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: Concurrency::Parallel,
                        streaming: false,
                        cancel_grace: Duration::from_secs(1),
                        idempotent: true,
                        workspace_bound: false,
                        interactive: false,
                        image_output: false,
                    },
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(10),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(
                &self,
                _ctx: Arc<ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                let res = (self.artifact_fn)();
                Box::pin(std::future::ready(res))
            }
        }
        ErasedAsyncTool::erase(DynTool {
            name,
            category,
            artifact_fn,
        })
    }

    #[tokio::test]
    async fn failure_model_text_hides_internal_cause_and_preserves_error_code() {
        let manager = mgr_with(vec![custom_tool(
            "fail_tool",
            crate::permission::ToolCategory::Read,
            || {
                Err(qaqh_tool_core::v2::ToolFailure::new(
                    qaqh_tool_core::v2::ErrorStage::Execution,
                    qaqh_tool_core::v2::ToolErrorCode::new("permission_denied"),
                    qaqh_tool_core::v2::ErrorDetail::PolicyDenied {
                        reason: "policy blocked".to_string(),
                    },
                )
                .with_hint("ask user")
                .with_cause("SECRET_INTERNAL_STACK"))
            },
        )]);
        let ws = std::env::temp_dir().join("qaqh-exec-fail-model");
        let call = invocation_for("s1", "c1", "fail_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("terminal failure");
        assert!(!result.success);
        assert!(!result.content.contains("SECRET_INTERNAL_STACK"));
        assert!(result.content.contains("ask user"));
        let err = result.result.error.expect("error payload");
        assert_eq!(err.code, "permission_denied");
        assert!(!err.message.contains("SECRET_INTERNAL_STACK"));
    }

    #[tokio::test]
    async fn file_mutation_populates_code_delta_and_preview_does_not() {
        let manager = mgr_with(vec![
            custom_tool(
                "mut_real",
                crate::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::FileMutation {
                        path: "src/lib.rs".to_string(),
                        op: qaqh_tool_core::v2::artifact::FileOp::Created,
                        lines_added: 12,
                        lines_removed: 3,
                        diff: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "+abc".to_string(),
                        },
                        pending_id: None,
                    })
                },
            ),
            custom_tool(
                "mut_preview",
                crate::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::FileMutation {
                        path: "src/lib.rs".to_string(),
                        op: qaqh_tool_core::v2::artifact::FileOp::Preview,
                        lines_added: 12,
                        lines_removed: 3,
                        diff: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "+abc".to_string(),
                        },
                        pending_id: Some("p1".to_string()),
                    })
                },
            ),
        ]);
        let ws = std::env::temp_dir().join("qaqh-exec-delta");
        let real = dispatch_authorized_v2(
            invocation_for("s1", "c1", "mut_real", serde_json::json!({}), &ws),
            ctx("s1", ws.clone()),
            &manager,
        )
        .await
        .expect("real mutation");
        let delta = real.code_delta.expect("real mutation sets code_delta");
        assert_eq!(delta.lines_added, 12);
        assert_eq!(delta.lines_removed, 3);
        assert_eq!(delta.files_created, 1);
        assert_eq!(delta.files_deleted, 0);
        assert_eq!(delta.file.as_deref(), Some("src/lib.rs"));

        let preview = dispatch_authorized_v2(
            invocation_for("s1", "c2", "mut_preview", serde_json::json!({}), &ws),
            ctx("s1", ws),
            &manager,
        )
        .await
        .expect("preview mutation");
        assert!(preview.code_delta.is_none());
    }

    #[tokio::test]
    async fn exec_output_yielded_sets_yielded_outcome_and_spawned_sets_effect() {
        let manager = mgr_with(vec![
            custom_tool(
                "exec_yield",
                crate::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::ExecOutput {
                        exit_code: None,
                        output: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "running...".to_string(),
                        },
                        exec_session_id: Some("ex-42".to_string()),
                        yielded: true,
                    })
                },
            ),
            custom_tool(
                "spawn_colleague",
                crate::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::SubagentOp {
                        op: qaqh_tool_core::v2::artifact::SubagentOpKind::Spawned,
                        session_id: "ses-child".to_string(),
                        name: Some("reviewer".to_string()),
                        summary: "spawned".to_string(),
                        task_text: Some("audit code".to_string()),
                    })
                },
            ),
        ]);
        let ws = std::env::temp_dir().join("qaqh-exec-outcomes");
        let exec_res = dispatch_authorized_v2(
            invocation_for("s1", "c1", "exec_yield", serde_json::json!({}), &ws),
            ctx("s1", ws.clone()),
            &manager,
        )
        .await
        .expect("exec yield");
        assert_eq!(
            exec_res.outcome,
            Some(qaqh_types::ToolCallOutcome::Yielded {
                exec_session_id: qaqh_types::ExecSessionId::new("ex-42"),
            })
        );

        let spawn_res = dispatch_authorized_v2(
            invocation_for("s1", "c2", "spawn_colleague", serde_json::json!({}), &ws),
            ctx("s1", ws),
            &manager,
        )
        .await
        .expect("spawn effect");
        assert_eq!(spawn_res.effects.len(), 1);
        match &spawn_res.effects[0] {
            crate::ToolEffect::SubagentSpawned {
                child_session_id,
                name,
                task_text,
            } => {
                assert_eq!(child_session_id, "ses-child");
                assert_eq!(name, "reviewer");
                assert_eq!(task_text, "audit code");
            }
        }
    }

    #[tokio::test]
    async fn causal_meta_and_batch_skipped_record_complete_fields() {
        let manager = mgr_with(vec![custom_tool(
            "mcp_call",
            crate::permission::ToolCategory::Read,
            || {
                Ok(ToolArtifact::External {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                    payload: qaqh_tool_core::v2::ContentRef2::Inline {
                        text: "hit".to_string(),
                    },
                    preview: "hit".to_string(),
                })
            },
        )]);
        let ws = std::env::temp_dir().join("qaqh-exec-causal");
        let seed = AuditCausalSeed {
            turn_id: Some("turn-9".to_string()),
            frozen_surface_hash: Some("surf-hash-1".to_string()),
            policy_hash: Some("pol-hash-2".to_string()),
        };
        let call_id = format!(
            "c-mcp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let skip_id = format!("{call_id}-skip");
        let call = invocation_for(
            "s1",
            &call_id,
            "mcp_call",
            serde_json::json!({ "server": "files", "tool": "grep" }),
            &ws,
        );
        let res = dispatch_authorized_v2_with_causal(call, ctx("s1", ws.clone()), &manager, seed.clone())
            .await
            .expect("mcp_call ok");
        assert!(res.success);

        let skip_inv = ToolInvocation {
            session_id: "s1".to_string(),
            call_id: skip_id.clone(),
            tool_name: "read".to_string(),
            args: serde_json::json!({}),
            category: crate::permission::ToolCategory::Read,
        };
        audit_batch_skipped(&skip_inv, &call_id, Some(3), false, seed);

        let audit_path = crate::audit::audit_dir().join("v2.jsonl");
        let raw = std::fs::read_to_string(&audit_path).expect("v2 ledger exists");
        let records: Vec<crate::audit::v2::Record> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let mcp_rec = records
            .iter()
            .rfind(|r| r.actor.call_id == call_id)
            .expect("mcp record present");
        assert_eq!(mcp_rec.causal.turn_id.as_deref(), Some("turn-9"));
        assert_eq!(
            mcp_rec.causal.frozen_surface_hash.as_deref(),
            Some("surf-hash-1")
        );
        assert_eq!(mcp_rec.causal.policy_hash.as_deref(), Some("pol-hash-2"));
        assert_eq!(
            mcp_rec.causal.tool_origin,
            Some(crate::audit::v2::ToolOrigin::Mcp {
                server: "files".to_string(),
                tool: "grep".to_string(),
            })
        );
        assert_eq!(
            mcp_rec.causal.resources,
            vec![crate::audit::v2::ResourceAudit {
                op: "network".to_string(),
                key: "files/grep".to_string(),
                before_sha: None,
                after_sha: None,
            }]
        );

        let skip_rec = records
            .iter()
            .rfind(|r| r.actor.call_id == skip_id)
            .expect("skip record present");
        assert_eq!(
            skip_rec.causal.terminal,
            Some(crate::audit::v2::TerminalState::Skipped {
                cause_call_id: call_id,
            })
        );
        assert_eq!(skip_rec.causal.turn_id.as_deref(), Some("turn-9"));
    }
}
