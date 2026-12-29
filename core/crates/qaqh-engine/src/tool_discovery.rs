#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::BTreeSet;

use qaqh_config_schema::provider::DeferredToolsMode;
use qaqh_llm::model::Message;
use qaqh_tool_core::model::ContentPart;
use qaqh_tool_core::ToolDef;
use qaqh_tools::workspace::manager::{TOOL_LOAD_NAME, ToolLoadArgs, ToolManager};

use crate::control_plane::control_plane_tool;
use crate::provider_job::ProviderRequestSpec;
use crate::session_loop::SessionLoop;
use crate::tool_surface::filter_defs_for_sandbox;

#[derive(Debug, Clone, Default)]
pub(crate) struct DiscoveredTools {
    order: Vec<String>,
}

impl DiscoveredTools {
    pub(crate) fn record(&mut self, name: String) -> bool {
        if self.order.iter().any(|existing| existing == &name) {
            return false;
        }
        self.order.push(name);
        true
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.order.iter().any(|existing| existing == name)
    }

    pub(crate) fn order(&self) -> &[String] {
        &self.order
    }

    pub(crate) fn restore_from(&mut self, names: Vec<String>) {
        for name in names {
            self.record(name);
        }
    }
}

pub(crate) fn authorize_tool_call(
    loop_: &SessionLoop,
    name: &str,
    input: &serde_json::Value,
) -> Result<(), String> {
    if name == TOOL_LOAD_NAME {
        let args: ToolLoadArgs = serde_json::from_value(qaqh_tool_core::v2::strip_description(input))
            .map_err(|error| format!("invalid tool_load arguments: {error}"))?;
        let resolution = {
            let manager = loop_
                .port
                .manager
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            manager.resolve_load(&args)?
        };
        if !resolution.loaded.is_empty() {
            let mut discovered = loop_
                .discovered_tools
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for tool_name in resolution.loaded {
                if loop_.port.is_tool_discovered(&tool_name) {
                    discovered.record(tool_name);
                }
            }
        }
        return Ok(());
    }
    if is_tool_authorized_readonly(loop_, name) {
        Ok(())
    } else {
        Err(format!(
            "tool `{name}` is not declared or loaded via `tool_load` in this session"
        ))
    }
}

pub(crate) fn is_tool_authorized_readonly(loop_: &SessionLoop, name: &str) -> bool {
    if name == TOOL_LOAD_NAME {
        return loop_.port.is_tool_callable(name);
    }
    let discovered = loop_
        .discovered_tools
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop_.port.is_tool_callable(name)
        || control_plane_tool(name).is_some()
        || (discovered.contains(name) && loop_.port.is_tool_discovered(name))
}

pub(crate) fn rebuild_discovered_from_messages(
    messages: &[Message],
    manager: &ToolManager,
) -> Vec<String> {
    let mut load_call_ids = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    for message in messages {
        for part in &message.parts {
            match part {
                ContentPart::ToolCall(call) if call.name == TOOL_LOAD_NAME => {
                    if let Some(id) = call.id.as_deref() {
                        load_call_ids.insert(id.to_owned());
                    }
                }
                ContentPart::ToolResult {
                    tool_use_id,
                    result,
                    ..
                } if load_call_ids.contains(tool_use_id.as_str()) && result.is_success() => {
                    if let Ok(payload) = serde_json::from_str::<serde_json::Value>(&result.text)
                        && payload.get("catalog_only").and_then(|v| v.as_bool()) != Some(true)
                        && let Some(loaded) = payload.get("loaded").and_then(|v| v.as_array())
                    {
                        for item in loaded {
                            if let Some(name) = item.as_str()
                                && manager.is_discovered_deferred(name)
                                && !order.iter().any(|existing| existing == name)
                            {
                                order.push(name.to_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    order
}

pub(crate) fn restore_discovered_from_context(loop_: &SessionLoop, messages: &[Message]) {
    let rebuilt = {
        let manager = loop_
            .port
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        rebuild_discovered_from_messages(messages, &manager)
    };
    if !rebuilt.is_empty() {
        let mut discovered = loop_
            .discovered_tools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        discovered.restore_from(rebuilt);
    }
}

pub(crate) fn project_request_tools(
    base_tools: Option<Vec<ToolDef>>,
    manager: &ToolManager,
    discovered_order: &[String],
    sandbox_enabled: bool,
    mode: DeferredToolsMode,
) -> (Option<Vec<ToolDef>>, Option<Vec<ToolDef>>) {
    let mut direct = base_tools.unwrap_or_default();
    let present: BTreeSet<String> = direct.iter().map(|d| d.function.name.clone()).collect();
    match mode {
        DeferredToolsMode::AppendTools => {
            let mut appended = present;
            for name in discovered_order {
                if appended.contains(name) || !manager.is_discovered_deferred(name) {
                    continue;
                }
                if let Some(mut def) = manager.tool_def_for(name) {
                    filter_defs_for_sandbox(std::slice::from_mut(&mut def), sandbox_enabled);
                    appended.insert(def.function.name.clone());
                    direct.push(def);
                }
            }
            let out = (!direct.is_empty()).then_some(direct);
            (out, None)
        }
        DeferredToolsMode::ResponsesToolSearch | DeferredToolsMode::MessagesToolReference => {
            let mut deferred: Vec<ToolDef> = manager
                .deferred_tool_defs()
                .into_iter()
                .filter(|def| !present.contains(&def.function.name))
                .collect();
            deferred.sort_by(|a, b| a.function.name.cmp(&b.function.name));
            filter_defs_for_sandbox(&mut deferred, sandbox_enabled);
            let direct_out = (!direct.is_empty()).then_some(direct);
            let deferred_out = (!deferred.is_empty()).then_some(deferred);
            (direct_out, deferred_out)
        }
        DeferredToolsMode::SystemMessageTools => {
            let out = (!direct.is_empty()).then_some(direct);
            (out, None)
        }
    }
}

pub(crate) fn apply_deferred_projection(
    loop_: &SessionLoop,
    mut spec: ProviderRequestSpec,
) -> ProviderRequestSpec {
    let discovered_order: Vec<String> = loop_
        .discovered_tools
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .order()
        .to_vec();
    let sandbox_enabled = loop_.port.sandbox_spec().enabled;
    let mode = spec.provider.deferred_tools_mode;
    let (tools, deferred_tools) = {
        let manager = loop_
            .port
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        project_request_tools(spec.tools, &manager, &discovered_order, sandbox_enabled, mode)
    };
    spec.tools = tools;
    spec.deferred_tools = deferred_tools;
    spec
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_tool_core::model::{Role, ToolCall};
    use qaqh_tool_core::tool_payload::ToolOutputPayload;

    fn test_manager() -> ToolManager {
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let mut guard = manager.lock().unwrap();
        guard.apply_standard_direct();
        let snapshot = std::mem::take(&mut *guard);
        snapshot
    }

    #[test]
    fn discovered_order_preserves_insertion_order_unlike_btreeset() {
        let mut discovered = DiscoveredTools::default();
        assert!(discovered.record("worktree_list".into()));
        assert!(discovered.record("copy_range".into()));
        assert!(discovered.record("delete".into()));
        assert!(!discovered.record("worktree_list".into()));

        assert_eq!(
            discovered.order(),
            &["worktree_list", "copy_range", "delete"]
        );

        let btree: BTreeSet<&str> = discovered.order().iter().map(String::as_str).collect();
        let btree_order: Vec<&str> = btree.into_iter().collect();
        assert_ne!(
            discovered.order(),
            btree_order.as_slice(),
            "BTreeSet alphabetically reorders copy_range before worktree_list and breaks prefix cache"
        );
    }

    #[test]
    fn append_tools_keeps_direct_prefix_frozen_and_appends_in_discovery_order() {
        let manager = test_manager();
        let base = manager.filtered_defs();
        let base_names: Vec<String> = base.iter().map(|d| d.function.name.clone()).collect();
        let order = vec!["worktree_list".to_string(), "copy_range".to_string()];

        let (projected, deferred) = project_request_tools(
            Some(base.clone()),
            &manager,
            &order,
            false,
            DeferredToolsMode::AppendTools,
        );
        assert!(deferred.is_none());
        let names: Vec<String> = projected
            .expect("projected defs")
            .into_iter()
            .map(|d| d.function.name)
            .collect();
        assert_eq!(&names[..base_names.len()], base_names.as_slice());
        assert_eq!(
            &names[base_names.len()..],
            &["worktree_list", "copy_range"]
        );

        // Unlocking a lexicographically earlier tool must NOT reorder previously appended tools.
        let order_later = vec![
            "worktree_list".to_string(),
            "copy_range".to_string(),
            "delete".to_string(),
        ];
        let (projected_later, _) = project_request_tools(
            Some(base),
            &manager,
            &order_later,
            false,
            DeferredToolsMode::AppendTools,
        );
        let names_later: Vec<String> = projected_later
            .expect("projected later")
            .into_iter()
            .map(|d| d.function.name)
            .collect();
        assert_eq!(&names_later[..names.len()], names.as_slice());
        assert_eq!(names_later.last().map(String::as_str), Some("delete"));
    }

    #[test]
    fn rebuild_discovered_restores_order_and_ignores_catalog_or_errors() {
        let manager = test_manager();
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![
                    ContentPart::ToolCall(ToolCall {
                        id: Some("c-cat".into()),
                        name: TOOL_LOAD_NAME.into(),
                        arguments: serde_json::json!({ "query": "*" }),
                        provider_state: None,
                    }),
                    ContentPart::ToolCall(ToolCall {
                        id: Some("c-1".into()),
                        name: TOOL_LOAD_NAME.into(),
                        arguments: serde_json::json!({ "names": ["worktree_list"] }),
                        provider_state: None,
                    }),
                    ContentPart::ToolCall(ToolCall {
                        id: Some("c-err".into()),
                        name: TOOL_LOAD_NAME.into(),
                        arguments: serde_json::json!({ "names": ["delete"] }),
                        provider_state: None,
                    }),
                    ContentPart::ToolCall(ToolCall {
                        id: Some("c-2".into()),
                        name: TOOL_LOAD_NAME.into(),
                        arguments: serde_json::json!({ "names": ["copy_range", "worktree_list"] }),
                        provider_state: None,
                    }),
                ],
            ),
            Message::new(
                Role::Tool,
                vec![
                    ContentPart::ToolResult {
                        tool_use_id: "c-cat".into(),
                        name: None,
                        result: ToolOutputPayload::ok(
                            serde_json::json!({
                                "status": "ok",
                                "catalog_only": true,
                                "loaded": ["delete"],
                            })
                            .to_string(),
                        ),
                    },
                    ContentPart::ToolResult {
                        tool_use_id: "c-1".into(),
                        name: None,
                        result: ToolOutputPayload::ok(
                            serde_json::json!({
                                "status": "ok",
                                "catalog_only": false,
                                "loaded": ["worktree_list", "nonexistent_tool"],
                            })
                            .to_string(),
                        ),
                    },
                    ContentPart::ToolResult {
                        tool_use_id: "c-err".into(),
                        name: None,
                        result: ToolOutputPayload::error(
                            serde_json::json!({
                                "loaded": ["delete"],
                            })
                            .to_string(),
                        ),
                    },
                    ContentPart::ToolResult {
                        tool_use_id: "c-2".into(),
                        name: None,
                        result: ToolOutputPayload::ok(
                            serde_json::json!({
                                "status": "ok",
                                "catalog_only": false,
                                "loaded": ["copy_range", "worktree_list"],
                            })
                            .to_string(),
                        ),
                    },
                ],
            ),
        ];

        assert_eq!(
            rebuild_discovered_from_messages(&messages, &manager),
            vec!["worktree_list", "copy_range"]
        );
    }

    #[test]
    fn native_deferred_mode_keeps_direct_prefix_and_separates_deferred_defs() {
        let manager = test_manager();
        let base = manager.filtered_defs();
        let base_names: BTreeSet<String> = base.iter().map(|d| d.function.name.clone()).collect();
        let (direct, deferred) = project_request_tools(
            Some(base.clone()),
            &manager,
            &[],
            false,
            DeferredToolsMode::ResponsesToolSearch,
        );
        let direct = direct.expect("direct");
        let deferred = deferred.expect("deferred");
        assert_eq!(direct.len(), base.len());
        assert!(!deferred.is_empty());
        assert!(
            deferred
                .iter()
                .all(|d| !base_names.contains(&d.function.name)),
            "deferred defs must not duplicate direct prefix"
        );
        let deferred_names: Vec<&str> = deferred.iter().map(|d| d.function.name.as_str()).collect();
        let mut sorted = deferred_names.clone();
        sorted.sort_unstable();
        assert_eq!(deferred_names, sorted, "native deferred defs must be deterministically ordered");
    }
}
