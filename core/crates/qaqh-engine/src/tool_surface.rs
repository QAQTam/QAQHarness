#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use crate::tool_job::{ToolRequest, WorkspaceToolPort};

pub(crate) struct FrozenSurfaceState {
    pub(crate) surface: Arc<qaqh_tool_core::v2::FrozenToolSurface>,
    pub(crate) defs: Vec<qaqh_tool_core::ToolDef>,
}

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

pub(crate) fn apply_mode_allowlists_for_mode(
    manager: &mut qaqh_tools::workspace::ToolManager,
    tool_mode: &str,
    allowed_tools: Vec<String>,
    global_allowed_tools: Option<Vec<String>>,
) {
    manager.reset_exposures();
    manager.set_global_allowed(global_allowed_tools);
    let is_ptc = tool_mode == qaqh_tool_core::tool_mode::PTC;
    let is_standard = allowed_tools.is_empty();
    let explicit = allowed_tools.clone();
    manager.apply_init(allowed_tools);
    if is_ptc {
        manager.defer_non_direct(qaqh_tool_core::STANDARD_DIRECT_TOOLS);
        manager.hide_tools(qaqh_tool_core::PTC_WRAPPED_TOOLS);
        manager.promote_tools([qaqh_tool_core::PTC_TOOL_NAME]);
    } else if is_standard {
        manager.defer_non_direct(qaqh_tool_core::STANDARD_DIRECT_TOOLS);
        manager.hide_tools(&[qaqh_tool_core::PTC_TOOL_NAME]);
    } else {
        let keep_ptc = explicit.iter().any(|name| name == qaqh_tool_core::PTC_TOOL_NAME);
        manager.promote_tools(explicit);
        if !keep_ptc {
            manager.hide_tools(&[qaqh_tool_core::PTC_TOOL_NAME]);
        }
    }
}

impl WorkspaceToolPort {

    pub fn install_native_registry(&self, registry: qaqh_tool_core::v2::NativeToolRegistry) {
        if self.registry.set(Arc::new(registry)).is_err() {
            log::warn!("[TOOLS] native registry already installed; ignoring re-install");
        }
    }

    pub fn is_surface_frozen(&self) -> bool {
        self.frozen.get().is_some()
    }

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

    pub fn is_tool_callable(&self, name: &str) -> bool {
        if let Some(surface) = self.frozen.get()
            && !surface.surface.is_allowed(name)
        {
            return false;
        }
        self.manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_callable(name)
    }

    pub fn surface_refusal(&self) -> Option<String> {
        self.surface_refusal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn is_global_allowed(&self, name: &str) -> bool {
        self.manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_global_allowed(name)
    }

    pub fn update_tool_allowlists(
        &self,
        allowed_tools: Vec<String>,
        global_allowed_tools: Option<Vec<String>>,
    ) -> Vec<qaqh_tool_core::ToolDef> {
        self.update_tool_allowlists_for_mode("", allowed_tools, global_allowed_tools)
    }

    pub fn update_tool_allowlists_for_mode(
        &self,
        tool_mode: &str,
        allowed_tools: Vec<String>,
        global_allowed_tools: Option<Vec<String>>,
    ) -> Vec<qaqh_tool_core::ToolDef> {
        if let Some(state) = self.frozen.get() {
            let reason = format!(
                "tool surface frozen at first turn (hash {}); allowlist change rejected",
                qaqh_config::image_store::sha256_hex(&state.surface.frozen_surface_hash()),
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
        apply_mode_allowlists_for_mode(&mut manager, tool_mode, allowed_tools, global_allowed_tools);
        manager.filtered_defs()
    }

    pub fn ptc_instructions(&self, tool_mode: &str) -> Option<String> {
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::ptc_host::ptc_instructions(tool_mode, &manager)
    }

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

    pub fn is_writeish(&self, name: &str, args: &serde_json::Value) -> bool {
        !self.is_parallel_read_only(name, args)
    }

    pub(crate) fn causal_seed_for_turn(
        &self,
        turn_id: &str,
    ) -> qaqh_tools::workspace::execution::AuditCausalSeed {
        let (frozen_surface_hash, policy_hash) = self
            .frozen
            .get()
            .map(|state| {
                (
                    Some(qaqh_config::image_store::sha256_hex(&state.surface.frozen_surface_hash())),
                    Some(qaqh_config::image_store::sha256_hex(&state.surface.policy_hash())),
                )
            })
            .unwrap_or((None, None));
        qaqh_tools::workspace::execution::AuditCausalSeed {
            turn_id: Some(turn_id.to_string()),
            frozen_surface_hash,
            policy_hash,
        }
    }

    pub fn record_skipped_call(&self, request: &ToolRequest, cause_call_id: &str) {
        let args = serde_json::from_slice::<serde_json::Value>(&request.args)
            .unwrap_or(serde_json::Value::Null);
        let category = self
            .manager
            .lock()
            .ok()
            .and_then(|manager| manager.category_of(&request.tool_name))
            .unwrap_or(qaqh_tools::workspace::ToolCategory::Write);
        let policy = self
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let pre_bind_level = Some(policy.permission_level as u8).filter(|level| *level > 0);
        let sandbox = matches!(
            policy.sandbox,
            qaqh_tools::workspace::tool_api::SandboxMode::AutonomousSandbox
        );
        let invocation = qaqh_tools::workspace::ToolInvocation {
            session_id: self.session_id.clone(),
            call_id: request.call_id.clone(),
            tool_name: request.tool_name.clone(),
            args,
            category,
        };
        qaqh_tools::workspace::execution::audit_batch_skipped(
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
