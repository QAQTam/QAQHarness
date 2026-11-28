//! 首回合冻结工具面、白名单交集、并发只读分类与批次跳过审计（ADR-0049 §决策五）。

use std::sync::Arc;

use crate::tool_job::{ToolRequest, WorkspaceToolPort};

/// 首回合冻结的工具面快照。
pub(crate) struct FrozenSurfaceState {
    pub(crate) surface: Arc<qaqh_tool_core::v2::FrozenToolSurface>,
    pub(crate) defs: Vec<qaqh_types::ToolDef>,
}

/// 会话级白名单与全局天花板的 Fail-Closed 交集。
///
/// 两侧均为 `Some` 且交集为空时返回 `Some(vec![])`（零工具），绝不回退全开。
pub(crate) fn effective_allowlist(
    allowed: Option<Vec<String>>,
    global: Option<Vec<String>>,
) -> Option<Vec<String>> {
    match (allowed, global) {
        (None, None) => None,
        (Some(session), None) => Some(session),
        (None, Some(global)) => Some(global),
        (Some(session), Some(global)) => Some(
            session
                .into_iter()
                .filter(|name| global.iter().any(|allowed_name| allowed_name == name))
                .collect(),
        ),
    }
}

impl WorkspaceToolPort {
    /// 装配期注入权威 Native 注册表（一次性；重复注入被忽略并告警）。
    pub fn install_native_registry(&self, registry: qaqh_tool_core::v2::NativeToolRegistry) {
        if self.registry.set(Arc::new(registry)).is_err() {
            log::warn!("[TOOLS] native registry already installed; ignoring re-install");
        }
    }

    /// 本会话是否已完成首回合工具面冻结（`set_tool_mode` / RPC 修改闸门）。
    pub fn is_surface_frozen(&self) -> bool {
        self.frozen.get().is_some()
    }

    /// 首回合冻结面。首次消费（第一条消息的系统提示词构建）即冻结；
    /// 注册表未注入（如最小测试装配）时不冻结、返回 `None`，调用方回退
    /// 静态路由表。
    pub fn tool_surface(&self) -> Option<Arc<qaqh_tool_core::v2::FrozenToolSurface>> {
        if let Some(state) = self.frozen.get() {
            return Some(Arc::clone(&state.surface));
        }
        let registry = self.registry.get()?;
        let state = self.frozen.get_or_init(|| {
            let (allowed, global) = {
                let manager = self
                    .manager
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                (manager.allowed_names(), manager.global_allowed_names())
            };
            let effective = effective_allowlist(allowed, global);
            let policy = match effective {
                None => qaqh_tool_core::v2::EffectiveToolPolicy::allow_all(),
                Some(names) => qaqh_tool_core::v2::EffectiveToolPolicy::allow_list(names),
            };
            let surface = Arc::new(policy.freeze(registry));
            for diagnostic in surface.diagnostics() {
                log::warn!(
                    "[TOOLS] frozen surface diagnostic: {} ({}): {}",
                    diagnostic.code,
                    diagnostic.tool.as_deref().unwrap_or("-"),
                    diagnostic.message
                );
            }
            let defs = {
                let manager = self
                    .manager
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                manager.filtered_defs()
            };
            Arc::new(FrozenSurfaceState { surface, defs })
        });
        Some(Arc::clone(&state.surface))
    }

    /// 冻结面的 prompt Layer 2 路由条目（仅冻结面内真实在场工具）。
    pub fn prompt_routing_entries(&self) -> Vec<(String, String)> {
        self.tool_surface()
            .map(|surface| {
                surface
                    .prompt_routing_entries()
                    .into_iter()
                    .map(|(name, hint)| (name.to_owned(), hint.to_owned()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 最近一次被冻结面拒绝的勾选修改原因（可观测的 Fail-Closed）。
    pub fn surface_refusal(&self) -> Option<String> {
        self.surface_refusal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Replace the per-session and global tool filters, returning the catalog
    /// that the model may use after both filters are applied.
    ///
    /// v4.9 Fail-Closed：首回合冻结后本调用整体拒绝——模型面保持冻结时刻
    /// 目录，拒绝原因落在 [`Self::surface_refusal`]（前端勾选 RPC 的拒绝闸）。
    pub fn update_tool_allowlists(
        &self,
        allowed_tools: Vec<String>,
        global_allowed_tools: Option<Vec<String>>,
    ) -> Vec<qaqh_types::ToolDef> {
        if let Some(state) = self.frozen.get() {
            let reason = format!(
                "tool surface frozen at first turn (hash {}); allowlist change rejected",
                qaqh_types::sha256_hex(&state.surface.frozen_surface_hash()),
            );
            log::warn!("[TOOLS] {reason}");
            *self
                .surface_refusal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason);
            return state.defs.clone();
        }
        let mut manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.set_global_allowed(global_allowed_tools);
        manager.apply_init(allowed_tools);
        manager.filtered_defs()
    }

    /// 仅当注册表在册、`Concurrency::Parallel`、`ToolCategory::Read` 且资源边界
    /// 无独占约束（`!requires_exclusive()`）时返回 `true`。
    pub fn is_parallel_read_only(&self, name: &str, args: &serde_json::Value) -> bool {
        let registry = self.registry.get().cloned().or_else(|| {
            self.manager
                .lock()
                .ok()
                .and_then(|manager| manager.native_registry().cloned())
                .map(Arc::new)
        });
        let Some(registry) = registry else {
            return false;
        };
        let Some(tool) = registry.snapshot().get(name) else {
            return false;
        };
        let spec = tool.spec();
        spec.capabilities.concurrency == qaqh_tool_core::tool_api::Concurrency::Parallel
            && spec.category == qaqh_tool_core::permission::ToolCategory::Read
            && !tool.resources(args).requires_exclusive()
    }

    /// 写/串行/独占或未知工具均视为 `writeish`（Fail-Closed）。
    pub fn is_writeish(&self, name: &str, args: &serde_json::Value) -> bool {
        !self.is_parallel_read_only(name, args)
    }

    /// 为一次派发构造带 turn_id、冻结面哈希和策略哈希的因果头种子。
    pub(crate) fn causal_seed_for_turn(
        &self,
        turn_id: &str,
    ) -> qaqh_workspace::execution::AuditCausalSeed {
        let (frozen_surface_hash, policy_hash) = self
            .frozen
            .get()
            .map(|state| {
                (
                    Some(qaqh_types::sha256_hex(&state.surface.frozen_surface_hash())),
                    Some(qaqh_types::sha256_hex(&state.surface.policy_hash())),
                )
            })
            .unwrap_or((None, None));
        qaqh_workspace::execution::AuditCausalSeed {
            turn_id: Some(turn_id.to_string()),
            frozen_surface_hash,
            policy_hash,
        }
    }

    /// 波次短路跳过时记录 `TerminalState::Skipped` 审计事件。
    pub fn record_skipped_call(&self, request: &ToolRequest, cause_call_id: &str) {
        let args = serde_json::from_slice::<serde_json::Value>(&request.args)
            .unwrap_or(serde_json::Value::Null);
        let category = self
            .manager
            .lock()
            .ok()
            .and_then(|manager| manager.category_of(&request.tool_name))
            .unwrap_or(qaqh_workspace::ToolCategory::Write);
        let policy = self
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let pre_bind_level = Some(policy.permission_level as u8).filter(|level| *level > 0);
        let sandbox = matches!(
            policy.sandbox,
            qaqh_workspace::tool_api::SandboxMode::Subagent
        );
        let invocation = qaqh_workspace::ToolInvocation {
            session_id: self.session_id.clone(),
            call_id: request.call_id.clone(),
            tool_name: request.tool_name.clone(),
            args,
            category,
        };
        qaqh_workspace::execution::audit_batch_skipped(
            &invocation,
            cause_call_id,
            pre_bind_level,
            sandbox,
            self.causal_seed_for_turn(&request.turn_id),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::effective_allowlist;

    #[test]
    fn effective_allowlist_intersects_fail_closed() {
        assert_eq!(effective_allowlist(None, None), None);
        assert_eq!(
            effective_allowlist(Some(vec!["read".into()]), None),
            Some(vec!["read".into()])
        );
        assert_eq!(
            effective_allowlist(None, Some(vec!["grep".into()])),
            Some(vec!["grep".into()])
        );
        // 无交集 → Some([])（零工具），绝不回退 None（全量）。
        assert_eq!(
            effective_allowlist(Some(vec!["read".into()]), Some(vec!["grep".into()])),
            Some(Vec::new())
        );
        assert_eq!(
            effective_allowlist(
                Some(vec!["read".into(), "edit".into()]),
                Some(vec!["edit".into(), "grep".into()])
            ),
            Some(vec!["edit".into()])
        );
    }
}
