#![cfg_attr(not(test), forbid(unsafe_code))]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use qaqh_config::hooks::dispatcher::HookRunNotice;
use qaqh_config::hooks::{Discovery, Dispatch, HookRegistry, HookTrustStore, RunContext};
use qaqh_config_schema::hooks::{HookEventName, HookPayload, RunStatus};
use tokio::sync::mpsc;

pub struct SessionHooks {
    session_id: String,
    registry: HookRegistry,
    trust: Arc<Mutex<HookTrustStore>>,
    project_root: Option<PathBuf>,
    project_digest: Option<String>,
    project_trusted: AtomicBool,
    permission_mode: &'static str,
    notices_tx: mpsc::UnboundedSender<HookRunNotice>,
}

impl SessionHooks {

    pub fn spawn(
        session_id: &str,
        owner: Arc<qaqh_session::owner::SessionOwner>,
        config: &qaqh_config::Config,
        workspace_root: &std::path::Path,
        permission_level: u8,
    ) -> Option<Self> {
        let _ = owner;
        let data_dir = qaqh_config_schema::platform::data_dir();
        let trust_path = data_dir.join("security").join("workspace-hook-trust-v1.json");
        let trust = Arc::new(Mutex::new(HookTrustStore::load(trust_path)));
        let discovery: Discovery = qaqh_config::hooks::discovery::load(
            &config.hooks,
            &data_dir,
            Some(&data_dir),
            Some(workspace_root),
            &trust.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for warning in &discovery.warnings {
            log::warn!("[hooks] {warning}");
        }
        if discovery.registry.is_empty() {
            return None;
        }
        log::info!(
            "[hooks] session {session_id}: {} hook handlers loaded (project {})",
            discovery.registry.entries().len(),
            if discovery.project_trusted {
                "trusted"
            } else {
                "untrusted"
            }
        );

        let (tx, mut rx) = mpsc::unbounded_channel::<HookRunNotice>();
        let forwarder = crate::session_loop::spawn_task(async move {
            while let Some(notice) = rx.recv().await {
                emit_notice(notice);
            }
        });

        drop(forwarder);

        Some(Self {
            session_id: session_id.to_string(),
            registry: discovery.registry,
            trust,
            project_root: workspace_root.to_path_buf().into(),
            project_digest: discovery.project_digest,
            project_trusted: AtomicBool::new(discovery.project_trusted),
            permission_mode: permission_mode_name(permission_level),
            notices_tx: tx,
        })
    }

    #[cfg(test)]
    pub(crate) fn from_events_for_test(
        session_id: &str,
        events: qaqh_config_schema::hooks::HookEventsConfig,
        workspace_root: &std::path::Path,
        trust_path: PathBuf,
    ) -> Self {
        let trust = Arc::new(Mutex::new(HookTrustStore::load(trust_path)));
        let discovery = qaqh_config::hooks::discovery::load(
            &events,
            workspace_root,
            None,
            Some(workspace_root),
            &trust.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let (tx, _rx) = mpsc::unbounded_channel::<HookRunNotice>();
        Self {
            session_id: session_id.to_string(),
            registry: discovery.registry,
            trust,
            project_root: Some(workspace_root.to_path_buf()),
            project_digest: discovery.project_digest,
            project_trusted: AtomicBool::new(true),
            permission_mode: "workspace-write",
            notices_tx: tx,
        }
    }

    pub fn dispatch(&self, cwd: &str) -> Dispatch<'_> {
        Dispatch {
            registry: &self.registry,
            ctx: RunContext {
                session_id: self.session_id.clone(),
                workspace_root: self
                    .project_root
                    .as_ref()
                    .map(|root| root.to_string_lossy().to_string())
                    .unwrap_or_default(),
                cwd: cwd.to_string(),
                permission_mode: Some(self.permission_mode.to_string()),
                turn_id: None,
                call_id: None,
            },
            project_trusted: self.project_trusted.load(Ordering::Acquire),
            notices: Some(self.notices_tx.clone()),
        }
    }

    pub fn trust_project(&self) {
        let Some(root) = self.project_root.as_ref() else {
            return;
        };
        let Some(digest) = self.project_digest.as_ref() else {
            return;
        };
        let outcome = self
            .trust
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_trust(root, true, digest, &qaqh_config_schema::hooks::event::rfc3339_utc_now());
        match outcome {
            Ok(()) => {
                self.project_trusted.store(true, Ordering::Release);
                log::info!("[hooks] project hooks trusted for {}", root.display());
            }
            Err(error) => log::error!("[hooks] trust store write failed: {error}"),
        }
    }

    pub fn project_trusted(&self) -> bool {
        self.project_trusted.load(Ordering::Acquire)
    }

    pub async fn prompt_gate(&self, prompt: &str, typed: bool, cwd: &str) -> qaqh_config_schema::hooks::PromptOutcome {
        let dispatch = self.dispatch(cwd);
        if !typed || !dispatch.has_hooks(HookEventName::UserPromptSubmit) {
            return qaqh_config_schema::hooks::PromptOutcome::default();
        }
        dispatch.prompt(prompt).await
    }

    pub async fn pre_tool_use_gate(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
        cwd: &str,
    ) -> Option<qaqh_config_schema::hooks::PreToolUseOutcome> {
        let dispatch = self.dispatch(cwd);
        if !dispatch.has_hooks(HookEventName::PreToolUse) {
            return None;
        }
        Some(dispatch.pre_tool_use(tool_name, tool_input).await)
    }

    pub async fn permission_gate(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
        cwd: &str,
    ) -> Option<qaqh_config_schema::hooks::PermissionOutcome> {
        let dispatch = self.dispatch(cwd);
        if !dispatch.has_hooks(HookEventName::PermissionRequest) {
            return None;
        }
        Some(dispatch.permission_request(tool_name, tool_input).await)
    }

    pub async fn post_tool_use_gate(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
        tool_output: &str,
        cwd: &str,
    ) -> Option<qaqh_config_schema::hooks::PostToolUseOutcome> {
        let dispatch = self.dispatch(cwd);
        if !dispatch.has_hooks(HookEventName::PostToolUse) {
            return None;
        }
        Some(dispatch.post_tool_use(tool_name, tool_input, tool_output).await)
    }

    pub async fn stop_gate(
        &self,
        last_assistant_message: Option<&str>,
        stop_hook_active: bool,
        cwd: &str,
    ) -> Option<qaqh_config_schema::hooks::StopOutcome> {
        let dispatch = self.dispatch(cwd);
        if !dispatch.has_hooks(HookEventName::Stop) || stop_hook_active {
            return None;
        }
        Some(dispatch.stop(last_assistant_message, stop_hook_active).await)
    }

    pub async fn observe(
        &self,
        event: HookEventName,
        payload: HookPayload,
        cwd: &str,
        turn_id: Option<&str>,
        call_id: Option<&str>,
    ) {
        let dispatch = self.dispatch(cwd);
        if !dispatch.has_hooks(event) {
            return;
        }
        dispatch.observe(event, payload, turn_id, call_id).await;
    }
}

fn emit_notice(notice: HookRunNotice) {
    match notice {
        HookRunNotice::Started {
            run_id,
            event,
            hook_name,
            turn_id,
            call_id,
        } => {

            log::info!(
                "[hooks] run {run_id} started event={} hook={hook_name} turn={turn_id:?} call={call_id:?}",
                event.key()
            );
        }
        HookRunNotice::Finished {
            run_id,
            status,
            summary,
            duration_ms,
            ..
        } => {
            let status_name = match status {
                RunStatus::Completed => "completed",
                RunStatus::Failed => "failed",
                RunStatus::TimedOut => "timed_out",
                RunStatus::SkippedUntrusted => "skipped_untrusted",
                RunStatus::SkippedDisabled => "skipped_disabled",
            };
            log::info!(
                "[hooks] run {run_id} finished status={status_name} duration_ms={duration_ms} summary={}",
                summary.as_deref().unwrap_or("")
            );
        }
    }
}

fn permission_mode_name(level: u8) -> &'static str {
    match level {
        1 => "read-only",
        3 => "skip-permissions",
        _ => "workspace-write",
    }
}
