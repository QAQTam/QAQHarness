use std::collections::BTreeSet;
use std::sync::Arc;

use qaqh_engine::ports::{BoxFuture, ToolBatch, ToolBatchOutcome, ToolExecutor};
use qaqh_engine::turn_engine::{DeclaredToolUse, SettledToolOutcome};
use qaqh_tool_core::v2::TurnDirective;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteToolRequest {
    pub turn_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub input: serde_json::Value,
    pub cwd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteToolResponse {
    pub ok: bool,
    pub model_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteToolError {
    PeerOffline(String),
    Cancelled,
    Transport(String),
}

impl std::fmt::Display for RemoteToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PeerOffline(msg) => write!(f, "desktop peer offline: {msg}"),
            Self::Cancelled => write!(f, "remote tool invocation cancelled"),
            Self::Transport(msg) => write!(f, "remote tool transport error: {msg}"),
        }
    }
}

pub trait RemoteToolTransport: Send + Sync {
    fn invoke_remote(
        &self,
        request: RemoteToolRequest,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<RemoteToolResponse, RemoteToolError>>;
}

#[derive(Debug, Default, Clone)]
pub struct OfflineRemoteTransport;

impl RemoteToolTransport for OfflineRemoteTransport {
    fn invoke_remote(
        &self,
        request: RemoteToolRequest,
        _cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<RemoteToolResponse, RemoteToolError>> {
        Box::pin(async move {
            Err(RemoteToolError::PeerOffline(format!(
                "工具 `{}` 需要已配对的电脑后端执行，当前未连接到电脑节点",
                request.tool_name
            )))
        })
    }
}

#[derive(Debug, Clone)]
pub struct RemoteToolRouter {
    extra_remote_tools: BTreeSet<String>,
}

impl Default for RemoteToolRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteToolRouter {
    pub fn new() -> Self {
        Self {
            extra_remote_tools: BTreeSet::new(),
        }
    }

    pub fn with_remote_tools(tools: impl IntoIterator<Item = String>) -> Self {
        Self {
            extra_remote_tools: tools.into_iter().collect(),
        }
    }

    pub fn should_delegate(&self, tool_name: &str) -> bool {
        let lower = tool_name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "exec" | "local-exec" | "local_exec" | "bash" | "shell" | "run_command"
        ) {
            return true;
        }
        if lower.starts_with("gitx_") || lower.starts_with("gitx.") || lower.starts_with("mcp__") {
            return true;
        }
        self.extra_remote_tools.contains(tool_name)
    }
}

pub struct RemoteToolExecutor<L, T> {
    local: Arc<L>,
    remote: Arc<T>,
    router: RemoteToolRouter,
}

impl<L, T> RemoteToolExecutor<L, T> {
    pub fn new(local: Arc<L>, remote: Arc<T>, router: RemoteToolRouter) -> Self {
        Self {
            local,
            remote,
            router,
        }
    }
}

impl<L, T> ToolExecutor for RemoteToolExecutor<L, T>
where
    L: ToolExecutor + 'static,
    T: RemoteToolTransport + 'static,
{
    fn execute_batch(&self, batch: ToolBatch) -> BoxFuture<'_, ToolBatchOutcome> {
        Box::pin(async move {
            let total = batch.uses.len();
            let mut local_indices = Vec::new();
            let mut local_uses = Vec::new();
            let mut remote_entries: Vec<(usize, DeclaredToolUse)> = Vec::new();

            for (idx, tool_use) in batch.uses.into_iter().enumerate() {
                if self.router.should_delegate(&tool_use.tool_name) {
                    remote_entries.push((idx, tool_use));
                } else {
                    local_indices.push(idx);
                    local_uses.push(tool_use);
                }
            }

            if remote_entries.is_empty() {
                return self
                    .local
                    .execute_batch(ToolBatch {
                        turn_id: batch.turn_id,
                        round: batch.round,
                        uses: local_uses,
                        cancel: batch.cancel,
                        hook: batch.hook,
                    })
                    .await;
            }

            let turn_id_str = batch.turn_id.as_str().to_string();
            let cwd = batch.hook.cwd.clone();
            let cancel_for_remote = batch.cancel.clone();

            let local_outcome = if local_uses.is_empty() {
                None
            } else {
                Some(
                    self.local
                        .execute_batch(ToolBatch {
                            turn_id: batch.turn_id.clone(),
                            round: batch.round,
                            uses: local_uses,
                            cancel: batch.cancel,
                            hook: batch.hook,
                        })
                        .await,
                )
            };

            let mut ordered: Vec<Option<SettledToolOutcome>> = vec![None; total];
            let mut model_messages = Vec::new();
            let mut directive = TurnDirective::Continue;
            let mut persist_failure = None;
            let mut suspended = None;

            if let Some(lo) = local_outcome {
                directive = lo.directive;
                persist_failure = lo.persist_failure;
                suspended = lo.suspended;
                model_messages.extend(lo.model_messages);
                for (slot, res) in local_indices.into_iter().zip(lo.results.into_iter()) {
                    ordered[slot] = Some(res);
                }
            }

            for (slot, tool_use) in remote_entries {
                let req = RemoteToolRequest {
                    turn_id: turn_id_str.clone(),
                    call_id: tool_use.call_id.as_str().to_string(),
                    tool_name: tool_use.tool_name.clone(),
                    input: tool_use.input.clone(),
                    cwd: cwd.clone(),
                };
                let settled = match self.remote.invoke_remote(req, cancel_for_remote.clone()).await {
                    Ok(resp) => SettledToolOutcome {
                        call_id: tool_use.call_id,
                        tool_name: tool_use.tool_name,
                        ok: resp.ok,
                        model_text: resp.model_text,
                    },
                    Err(err) => SettledToolOutcome {
                        call_id: tool_use.call_id,
                        tool_name: tool_use.tool_name,
                        ok: false,
                        model_text: err.to_string(),
                    },
                };
                ordered[slot] = Some(settled);
            }

            ToolBatchOutcome {
                results: ordered.into_iter().flatten().collect(),
                directive,
                model_messages,
                persist_failure,
                suspended,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_classifies_desktop_vs_mobile_tools() {
        let router = RemoteToolRouter::with_remote_tools(["custom_pc_build".to_string()]);
        assert!(router.should_delegate("exec"));
        assert!(router.should_delegate("local-exec"));
        assert!(router.should_delegate("gitx_status"));
        assert!(router.should_delegate("mcp__github__create_pr"));
        assert!(router.should_delegate("custom_pc_build"));
        assert!(!router.should_delegate("todo_write"));
        assert!(!router.should_delegate("web_fetch"));
    }
}
