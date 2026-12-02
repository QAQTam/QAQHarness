
use std::time::Instant;

use crate::workspace::authorization::ToolInvocation;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditCausalSeed {
    pub turn_id: Option<String>,
    pub frozen_surface_hash: Option<String>,
    pub policy_hash: Option<String>,
}

pub(crate) fn tool_origin_for(name: &str, args: &serde_json::Value) -> crate::workspace::audit::v2::ToolOrigin {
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
        return crate::workspace::audit::v2::ToolOrigin::Mcp { server, tool };
    }
    crate::workspace::audit::v2::ToolOrigin::Native
}

pub(crate) fn effective_name_for(origin: &crate::workspace::audit::v2::ToolOrigin) -> Option<String> {
    match origin {
        crate::workspace::audit::v2::ToolOrigin::Native => None,
        crate::workspace::audit::v2::ToolOrigin::Mcp { tool, .. } => Some(tool.clone()),
    }
}

pub(crate) fn causal_meta_for(
    seed: &AuditCausalSeed,
    invocation: &ToolInvocation,
    terminal: Option<crate::workspace::audit::v2::TerminalState>,
    artifact_blobs: Vec<crate::workspace::audit::v2::BlobRef>,
    resources: Vec<crate::workspace::audit::v2::ResourceAudit>,
) -> crate::workspace::audit::v2::CausalMeta {
    crate::workspace::audit::v2::CausalMeta {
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
) -> Vec<crate::workspace::audit::v2::BlobRef> {
    facts
        .blobs
        .iter()
        .map(|(hash, len)| crate::workspace::audit::v2::BlobRef {
            hash: hash.to_hex(),
            len: *len,
        })
        .collect()
}

fn resource_audits_for(
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    objects: &[crate::workspace::audit::v2::AuditObject],
) -> Vec<crate::workspace::audit::v2::ResourceAudit> {
    facts
        .resources
        .iter()
        .map(|resource| {
            let obj = objects.iter().find(|item| item.path == resource.key);
            crate::workspace::audit::v2::ResourceAudit {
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

pub fn audit_batch_skipped(
    invocation: &ToolInvocation,
    cause_call_id: &str,
    permission_level: Option<u8>,
    sandbox: bool,
    causal: AuditCausalSeed,
) {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let entry = crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "skipped".to_string(),
        elapsed_ms: 0,
        kind: crate::workspace::audit::v2::AuditKind::ToolCall,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some("batch_short_circuit".to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name,
        decision: Some("terminal".to_string()),
        decision_reason: Some(format!(
            "skipped after write/exclusive failure in call {cause_call_id}"
        )),
        sandbox,
        objects: Vec::new(),
        causal: crate::workspace::audit::v2::CausalMeta {
            turn_id: causal.turn_id,
            tool_origin: Some(origin),
            frozen_surface_hash: causal.frozen_surface_hash,
            policy_hash: causal.policy_hash,
            terminal: Some(crate::workspace::audit::v2::TerminalState::Skipped {
                cause_call_id: cause_call_id.to_string(),
            }),
            ..Default::default()
        },
    };
    if let Err(error) = crate::workspace::audit::append_audit(&entry) {
        log::error!(
            "audit: append skipped event for {} failed: {error}",
            invocation.tool_name
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn audit_high_risk_result(
    invocation: &ToolInvocation,
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    elapsed_ms: u64,
    permission_level: Option<u8>,
    sandbox: bool,
    decision: &str,
    objects: Vec<crate::workspace::audit::v2::AuditObject>,
    causal: &AuditCausalSeed,
) -> Result<(), crate::workspace::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let blobs = artifact_blobs_for(facts);
    let resources = resource_audits_for(facts, &objects);
    let entry = crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: facts.artifact_kind.to_string(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "ok".to_string(),
        elapsed_ms,
        kind: crate::workspace::audit::v2::AuditKind::ToolCall,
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
            Some(crate::workspace::audit::v2::TerminalState::Succeeded),
            blobs,
            resources,
        ),
    };
    crate::workspace::audit::append_audit(&entry)
}

pub(crate) fn quarantine_entry(
    invocation: &ToolInvocation,
    reason: &str,
    elapsed_ms: u64,
    permission_level: Option<u8>,
    sandbox: bool,
    causal: &AuditCausalSeed,
) -> crate::workspace::audit::AuditEntry {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms,
        kind: crate::workspace::audit::v2::AuditKind::ToolCall,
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
            Some(crate::workspace::audit::v2::TerminalState::Indeterminate {
                reason: "audit_append_failed".to_string(),
            }),
            Vec::new(),
            Vec::new(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn audit_dispatch_terminal(
    invocation: &ToolInvocation,
    started: Instant,
    code: &str,
    reason: &str,
    permission_level: Option<u8>,
    sandbox: bool,
    terminal: crate::workspace::audit::v2::TerminalState,
    causal: &AuditCausalSeed,
) -> Result<(), crate::workspace::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let entry = crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::workspace::audit::v2::AuditKind::ToolCall,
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
    crate::workspace::audit::append_audit(&entry)
}

pub(crate) fn audit_dispatch_success(
    invocation: &ToolInvocation,
    started: Instant,
    permission_level: Option<u8>,
    sandbox: bool,
    facts: &qaqh_tool_core::v2::AuditArtifactFacts,
    causal: &AuditCausalSeed,
) -> Result<(), crate::workspace::audit::AuditError> {
    let origin = tool_origin_for(&invocation.tool_name, &invocation.args);
    let effective_name = effective_name_for(&origin);
    let objects: Vec<crate::workspace::audit::v2::AuditObject> = facts
        .resources
        .iter()
        .map(|resource| crate::workspace::audit::v2::AuditObject {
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
    let entry = crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: facts.artifact_kind.to_string(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "ok".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::workspace::audit::v2::AuditKind::ToolCall,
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
            Some(crate::workspace::audit::v2::TerminalState::Succeeded),
            blobs,
            resources,
        ),
    };
    crate::workspace::audit::append_audit(&entry)
}
