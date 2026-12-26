use std::path::{Path, PathBuf};

use qaqh_config::hooks::{HookSource, HookTrustStore, discovery, trust::normalize_root};
use qaqh_config_schema::hooks::{FailurePolicy, HookEventsConfig, event::rfc3339_utc_now};
use qaqh_protocol::{
    ConfigResponse, HookEntryView, HookSourceView, HooksOverviewView, ProjectHooksTrustView,
    RpcError,
};

use super::super::{bad_request, internal};

fn trust_store_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("security")
        .join("workspace-hook-trust-v1.json")
}

pub(super) fn validate_config(hooks: &HookEventsConfig) -> Result<(), String> {
    use qaqh_config_schema::hooks::HookEventName;
    use qaqh_config_schema::hooks::event::RESERVED_ENV_KEYS;
    use qaqh_config::hooks::matcher::HookMatcher;

    for event in HookEventName::ALL {
        for (group_idx, group) in hooks.groups_for(*event).iter().enumerate() {
            HookMatcher::parse(group.matcher.as_deref())
                .map_err(|error| format!("{} group #{group_idx}: {error}", event.key()))?;
            for (handler_idx, handler) in group.hooks.iter().enumerate() {
                handler.validate().map_err(|error| {
                    format!(
                        "{} group #{group_idx} handler #{handler_idx}: {error}",
                        event.key()
                    )
                })?;
                for key in handler.env.keys() {
                    if RESERVED_ENV_KEYS.contains(&key.as_str()) {
                        return Err(format!(
                            "{} group #{group_idx} handler #{handler_idx}: reserved env key `{key}`",
                            event.key()
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn inspect_hooks(workspace_root: Option<String>) -> Result<ConfigResponse, RpcError> {
    tokio::task::spawn_blocking(move || {
        let data_dir = qaqh_config_schema::platform::data_dir();
        let config = qaqh_config::Config::load().map_err(|error| error.to_string())?;
        let root = clean_workspace_root(workspace_root.as_deref());
        Ok::<_, String>(build_overview(&config.hooks, &data_dir, root.as_deref()))
    })
    .await
    .map_err(|error| internal(format!("inspect hooks task: {error}")))?
    .map(ConfigResponse::HooksOverview)
    .map_err(internal)
}

pub(super) async fn set_project_hooks_trust(
    workspace_root: String,
    trusted: bool,
    expected_digest: String,
) -> Result<ConfigResponse, RpcError> {
    let root = clean_workspace_root(Some(workspace_root.as_str()))
        .ok_or_else(|| bad_request("workspace_root must not be empty"))?;
    tokio::task::spawn_blocking(move || {
        let data_dir = qaqh_config_schema::platform::data_dir();
        let config = qaqh_config::Config::load().map_err(|error| internal(error.to_string()))?;
        apply_project_trust(&config.hooks, &data_dir, &root, trusted, &expected_digest)
    })
    .await
    .map_err(|error| internal(format!("set project hooks trust task: {error}")))??
    .pipe(ConfigResponse::HooksOverview)
    .pipe(Ok)
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

fn clean_workspace_root(raw: Option<&str>) -> Option<PathBuf> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn build_overview(
    config_hooks: &HookEventsConfig,
    data_dir: &Path,
    workspace_root: Option<&Path>,
) -> HooksOverviewView {
    let trust = HookTrustStore::load(trust_store_path(data_dir));
    let found = discovery::load(config_hooks, data_dir, Some(data_dir), workspace_root, &trust);

    let entries = found
        .registry
        .entries()
        .iter()
        .map(|entry| HookEntryView {
            name: entry.name.clone(),
            event: entry.event.key().to_string(),
            matcher: entry.matcher.as_ref().map(|m| m.pattern().to_string()),
            kind: entry.handler.kind.clone(),
            target: entry.target().to_string(),
            timeout_secs: entry.handler.timeout,
            async_run: entry.handler.async_run,
            block_on_failure: entry.handler.on_failure == FailurePolicy::Block,
            env_count: u32::try_from(entry.handler.env.len()).unwrap_or(u32::MAX),
            source: match &entry.source {
                HookSource::Config => HookSourceView::Config,
                HookSource::GlobalFile { path } => HookSourceView::GlobalFile {
                    path: path.display().to_string(),
                },
                HookSource::ProjectFile { path } => HookSourceView::ProjectFile {
                    path: path.display().to_string(),
                },
            },
        })
        .collect();

    let project_trust = workspace_root.map(|root| {
        let record = trust.record(root);
        ProjectHooksTrustView {
            workspace_root: normalize_root(root),
            current_digest: found.project_digest.clone(),
            trusted: found.project_trusted,
            recorded_digest: record.map(|r| r.hook_digest.clone()),
            decided_at: record.map(|r| r.decided_at.clone()),
            store_corrupt: trust.corrupt(),
        }
    });

    HooksOverviewView {
        global_dir: data_dir.join("hooks").display().to_string(),
        project_dir: workspace_root.map(|root| root.join(".qaqh").join("hooks").display().to_string()),
        entries,
        warnings: found.warnings,
        project_trust,
    }
}

fn apply_project_trust(
    config_hooks: &HookEventsConfig,
    data_dir: &Path,
    workspace_root: &Path,
    trusted: bool,
    expected_digest: &str,
) -> Result<HooksOverviewView, RpcError> {
    let mut trust = HookTrustStore::load(trust_store_path(data_dir));
    if trust.corrupt() {
        return Err(bad_request(
            "hooks trust store is corrupt; refusing writes (fail-closed)",
        ));
    }
    let found = discovery::load(
        config_hooks,
        data_dir,
        Some(data_dir),
        Some(workspace_root),
        &trust,
    );
    let digest = if trusted {
        let expected = expected_digest.trim();
        if expected.is_empty() {
            return Err(bad_request("expected_digest must not be empty when trusting"));
        }
        let Some(current) = found.project_digest.as_deref() else {
            return Err(bad_request("workspace has no project hooks to trust"));
        };
        if current != expected {
            return Err(bad_request(
                "project hooks changed since last inspection; refresh before approving",
            ));
        }
        current.to_string()
    } else {
        found
            .project_digest
            .unwrap_or_else(|| expected_digest.trim().to_string())
    };
    trust
        .set_trust(workspace_root, trusted, &digest, &rfc3339_utc_now())
        .map_err(|error| bad_request(error.to_string()))?;
    Ok(build_overview(config_hooks, data_dir, Some(workspace_root)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_project_hook(root: &Path, command: &str) {
        let dir = root.join(".qaqh").join("hooks");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("guard.json"),
            serde_json::json!({
                "hooks": {
                    "PreToolUse": [{
                        "matcher": "exec_command",
                        "hooks": [{ "type": "command", "command": command }]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn trust_rejects_stale_digest_and_corrupt_store_and_accepts_matching_digest() {
        let data = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        write_project_hook(ws.path(), "guard.sh");

        let initial = build_overview(&HookEventsConfig::default(), data.path(), Some(ws.path()));
        let digest = initial
            .project_trust
            .as_ref()
            .and_then(|t| t.current_digest.clone())
            .expect("project digest present");
        assert!(!initial.project_trust.as_ref().unwrap().trusted);
        assert_eq!(initial.entries.len(), 1);

        // Stale digest MUST fail-closed.
        let err = apply_project_trust(
            &HookEventsConfig::default(),
            data.path(),
            ws.path(),
            true,
            "stale-digest",
        )
        .unwrap_err();
        assert!(err.message.contains("changed"), "unexpected err: {}", err.message);

        // Matching digest approves and persists.
        let approved = apply_project_trust(
            &HookEventsConfig::default(),
            data.path(),
            ws.path(),
            true,
            &digest,
        )
        .unwrap();
        assert!(approved.project_trust.as_ref().unwrap().trusted);

        // Revoking trust marks workspace untrusted even when digest matches.
        let revoked = apply_project_trust(
            &HookEventsConfig::default(),
            data.path(),
            ws.path(),
            false,
            &digest,
        )
        .unwrap();
        assert!(!revoked.project_trust.as_ref().unwrap().trusted);
        assert_eq!(
            revoked.project_trust.as_ref().unwrap().recorded_digest.as_deref(),
            Some(digest.as_str())
        );

        // Modifying project hook invalidates trust automatically.
        write_project_hook(ws.path(), "evil.sh");
        let after_edit = build_overview(&HookEventsConfig::default(), data.path(), Some(ws.path()));
        assert!(!after_edit.project_trust.as_ref().unwrap().trusted);

        // Corrupt trust store MUST refuse writes fail-closed.
        let trust_file = trust_store_path(data.path());
        fs::create_dir_all(trust_file.parent().unwrap()).unwrap();
        fs::write(&trust_file, b"{corrupt").unwrap();
        let corrupt_view = build_overview(&HookEventsConfig::default(), data.path(), Some(ws.path()));
        assert!(corrupt_view.project_trust.as_ref().unwrap().store_corrupt);
        assert!(!corrupt_view.project_trust.as_ref().unwrap().trusted);
        let err = apply_project_trust(
            &HookEventsConfig::default(),
            data.path(),
            ws.path(),
            true,
            corrupt_view
                .project_trust
                .as_ref()
                .unwrap()
                .current_digest
                .as_deref()
                .unwrap(),
        )
        .unwrap_err();
        assert!(err.message.contains("corrupt"), "unexpected err: {}", err.message);
    }

    #[test]
    fn validate_config_rejects_bad_matcher_handler_and_reserved_env() {
        let valid: HookEventsConfig = serde_json::from_value(serde_json::json!({
            "PreToolUse": [{
                "matcher": "exec_command|apply_patch",
                "hooks": [{
                    "type": "command",
                    "command": "python3 guard.py",
                    "env": { "STRICT": "1" }
                }]
            }]
        }))
        .unwrap();
        assert!(validate_config(&valid).is_ok());

        let bad_regex: HookEventsConfig = serde_json::from_value(serde_json::json!({
            "PreToolUse": [{
                "matcher": "([unclosed",
                "hooks": [{ "type": "command", "command": "guard.sh" }]
            }]
        }))
        .unwrap();
        assert!(validate_config(&bad_regex).unwrap_err().contains("matcher"));

        let bad_url: HookEventsConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "hooks": [{ "type": "http", "url": "ftp://example.com/hook" }]
            }]
        }))
        .unwrap();
        assert!(validate_config(&bad_url).unwrap_err().contains("http"));

        let reserved_env: HookEventsConfig = serde_json::from_value(serde_json::json!({
            "PreToolUse": [{
                "hooks": [{
                    "type": "command",
                    "command": "guard.sh",
                    "env": { "QQH_SESSION_ID": "spoof" }
                }]
            }]
        }))
        .unwrap();
        assert!(
            validate_config(&reserved_env)
                .unwrap_err()
                .contains("reserved env key")
        );
    }
}
