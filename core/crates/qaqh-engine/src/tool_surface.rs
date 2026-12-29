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

pub(crate) fn filter_defs_for_sandbox(
    defs: &mut [qaqh_tool_core::ToolDef],
    sandbox_enabled: bool,
) {
    if sandbox_enabled {
        return;
    }
    for def in defs {
        if def.function.name == "exec_command"
            && let Some(props) = def
                .function
                .parameters
                .get_mut("properties")
                .and_then(|v| v.as_object_mut())
        {
            props.remove("escalate_reason");
        }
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
        manager.apply_standard_direct();
        manager.hide_ptc_wrapped();
        manager.promote_tools([qaqh_tool_core::PTC_TOOL_NAME]);
    } else if is_standard {
        manager.apply_standard_direct();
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
            let mut defs = {
                let manager = self
                    .manager
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                manager.filtered_defs()
            };
            let sandbox_enabled = self
                .policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .sandbox_spec
                .enabled;
            filter_defs_for_sandbox(&mut defs, sandbox_enabled);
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
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.is_callable(name) && manager.is_global_allowed(name)
    }

    pub fn is_tool_discovered(&self, name: &str) -> bool {
        self.manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_discovered_deferred(name)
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

    pub fn is_ptc_wrapped(&self, name: &str) -> bool {
        self.manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_ptc_wrapped(name)
    }

    pub fn ptc_wrapped_names(&self) -> Vec<String> {
        self.manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .ptc_wrapped_names()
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
                hex::encode(state.surface.frozen_surface_hash()),
            );
            log::warn!("[TOOLS] {reason}");
            *self
                .surface_refusal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason);
            return state.defs.clone();
        }
        let mut defs = {
            let mut manager = self
                .manager
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            apply_mode_allowlists_for_mode(&mut manager, tool_mode, allowed_tools, global_allowed_tools);
            manager.filtered_defs()
        };
        let sandbox_enabled = self
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sandbox_spec
            .enabled;
        filter_defs_for_sandbox(&mut defs, sandbox_enabled);
        defs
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
        let scope = tool.resources(args);
        spec.capabilities.concurrency == qaqh_tool_core::tool_api::Concurrency::Parallel
            && spec.risk == qaqh_tool_core::ToolRisk::ReadOnly
            && matches!(
                spec.category,
                qaqh_tool_core::permission::ToolCategory::Read
                    | qaqh_tool_core::permission::ToolCategory::Net
            )
            && !scope.requires_exclusive()
            && !scope.has_mutation()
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
                    Some(hex::encode(state.surface.frozen_surface_hash())),
                    Some(hex::encode(state.surface.policy_hash())),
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

    #[tokio::test]
    async fn frozen_surface_and_policy_hashes_are_hex_encoded_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let owners = qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db");
        let owner = owners
            .create_session(qaqh_session::db::sessions::NewSession {
                session_id: "SES-HASH".into(),
                parent_session_id: None,
                title: "hash-test".into(),
                title_source: Some("user".into()),
                cwd: None,
                model: None,
                tool_mode: None,
                model_selection: None,
                custom_tools: None,
                frozen_annotation: None,
                ephemeral: false,
                backend_kind: "native".into(),
                acp_agent_id: None,
            })
            .await
            .expect("create session");
        let manager = std::sync::Arc::new(std::sync::Mutex::new(
            qaqh_tools::workspace::ToolManager::new(),
        ));
        let port = crate::tool_job::WorkspaceToolPort::new(
            "SES-HASH",
            manager,
            crate::tool_job::ToolPolicySnapshot::workspace_write(dir.path()),
            owner.lifecycle(),
            std::sync::Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        );
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(Vec::new()).expect("registry");
        port.install_native_registry(registry);
        let surface = port.tool_surface().expect("freeze surface");

        let expected_surface = hex::encode(surface.frozen_surface_hash());
        let expected_policy = hex::encode(surface.policy_hash());
        let double_surface = qaqh_config_schema::sha256_hex(&surface.frozen_surface_hash());
        let double_policy = qaqh_config_schema::sha256_hex(&surface.policy_hash());

        let seed = port.causal_seed_for_turn("turn-1");
        assert_eq!(seed.frozen_surface_hash.as_deref(), Some(expected_surface.as_str()));
        assert_eq!(seed.policy_hash.as_deref(), Some(expected_policy.as_str()));
        assert_ne!(seed.frozen_surface_hash.as_deref(), Some(double_surface.as_str()));
        assert_ne!(seed.policy_hash.as_deref(), Some(double_policy.as_str()));

        let _ = port.update_tool_allowlists_for_mode("", Vec::new(), None);
        let refusal = port.surface_refusal().expect("refusal recorded");
        assert!(refusal.contains(&expected_surface), "refusal={refusal}");
        assert!(!refusal.contains(&double_surface), "refusal={refusal}");
    }

    #[test]
    fn filter_defs_for_sandbox_hides_escalate_reason_when_disabled() {
        let mut defs = vec![qaqh_tool_core::ToolDef {
            call_type: "function".to_string(),
            function: qaqh_tool_core::ToolFunction {
                name: "exec_command".to_string(),
                description: "run".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "cmd": { "type": "string" },
                        "escalate_reason": { "type": "string" }
                    },
                    "required": ["cmd"]
                }),
            },
        }];

        super::filter_defs_for_sandbox(&mut defs, true);
        assert!(
            defs[0].function.parameters["properties"]
                .get("escalate_reason")
                .is_some(),
            "sandbox-enabled session must expose escalate_reason"
        );

        super::filter_defs_for_sandbox(&mut defs, false);
        assert!(
            defs[0].function.parameters["properties"]
                .get("escalate_reason")
                .is_none(),
            "unsandboxed session must hide escalate_reason"
        );
        assert!(defs[0].function.parameters["properties"].get("cmd").is_some());
    }

    #[tokio::test]
    async fn readonly_net_tool_is_parallel_only_without_write_path() {
        use std::sync::Arc;
        use std::time::Duration;
        use qaqh_tool_core::permission::ToolCategory;
        use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
        use qaqh_tool_core::v2::{
            AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceAccess, ResourceScope,
            ToolArtifact, ToolDomain, ToolSpec,
        };

        struct NetStub {
            name: &'static str,
            risk: qaqh_tool_core::ToolRisk,
        }

        impl AsyncTool for NetStub {
            type Args = serde_json::Value;

            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("valid name"),
                    domain: ToolDomain::Web,
                    description: "net stub".to_string(),
                    category: ToolCategory::Net,
                    risk: self.risk.clone(),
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

            fn resources(&self, args: &Self::Args) -> ResourceScope {
                let mut res = vec![ResourceAccess::NetworkHost {
                    host: "example.test".to_string(),
                }];
                if let Some(output) = args.get("output").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    res.push(ResourceAccess::WritePath {
                        path: output.to_string(),
                    });
                }
                ResourceScope::Declared(res)
            }

            fn run(
                &self,
                _ctx: Arc<qaqh_tool_core::tool_api::ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                Box::pin(async move {
                    Ok(ToolArtifact::ControlAck {
                        tool: "net_stub".to_string(),
                        message: "ok".to_string(),
                    })
                })
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let owners = qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db");
        let owner = owners
            .create_session(qaqh_session::db::sessions::NewSession {
                session_id: "SES-NET-PAR".into(),
                parent_session_id: None,
                title: "net-par-test".into(),
                title_source: Some("user".into()),
                cwd: None,
                model: None,
                tool_mode: None,
                model_selection: None,
                custom_tools: None,
                frozen_annotation: None,
                ephemeral: false,
                backend_kind: "native".into(),
                acp_agent_id: None,
            })
            .await
            .expect("create session");
        let manager = Arc::new(std::sync::Mutex::new(qaqh_tools::workspace::ToolManager::new()));
        let port = crate::tool_job::WorkspaceToolPort::new(
            "SES-NET-PAR",
            manager,
            crate::tool_job::ToolPolicySnapshot::workspace_write(dir.path()),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        );
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(vec![
            ErasedAsyncTool::erase(NetStub {
                name: "net_read",
                risk: qaqh_tool_core::ToolRisk::ReadOnly,
            }),
            ErasedAsyncTool::erase(NetStub {
                name: "net_write",
                risk: qaqh_tool_core::ToolRisk::Write,
            }),
        ])
        .expect("registry");
        port.install_native_registry(registry);

        let read_args = serde_json::json!({ "url": "https://example.test" });
        let save_args = serde_json::json!({ "url": "https://example.test", "output": "a.md" });

        assert!(port.is_parallel_read_only("net_read", &read_args));
        assert!(!port.is_writeish("net_read", &read_args));

        assert!(!port.is_parallel_read_only("net_read", &save_args));
        assert!(port.is_writeish("net_read", &save_args));

        assert!(!port.is_parallel_read_only("net_write", &read_args));
        assert!(port.is_writeish("net_write", &read_args));
    }
}
