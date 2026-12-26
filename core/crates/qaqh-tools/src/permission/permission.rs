
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::permission::conflict::paths_from_args;

pub use qaqh_config_schema::policy::{PermissionDecision, PermissionLevel, PermissionRisk, ToolCategory};

pub use crate::permission::command_class::{
    ExecCommandClass, ExecShellKind, classify_exec_args, classify_exec_command, default_shell_kind,
    exec_argument_tokens, exec_shell_kind,
};

pub fn classify_risk(
    category: ToolCategory,
    paths: &[PathBuf],
    workspace: &Path,
) -> PermissionRisk {
    if matches!(category, ToolCategory::Exec | ToolCategory::Net) {
        return PermissionRisk::High;
    }

    let workspace = resolve_target_path(workspace.to_path_buf());
    if paths
        .iter()
        .map(|path| resolve_target_path(path.clone()))
        .any(|path| !path_within_dir(path.as_path(), &workspace))
    {
        return PermissionRisk::High;
    }

    match category {
        ToolCategory::Read => PermissionRisk::Low,
        ToolCategory::Write => PermissionRisk::Medium,
        ToolCategory::Exec | ToolCategory::Net => PermissionRisk::High,
    }
}

fn extract_raw_target_paths(tool_name: &str, args: &serde_json::Value) -> Vec<String> {
    let mut paths = Vec::new();

    paths.extend(paths_from_args(args));

    if let Some(s) = args.get("source").and_then(|v| v.as_str()) {
        paths.push(s.to_string());
    }
    if let Some(d) = args.get("dest").and_then(|v| v.as_str()) {
        paths.push(d.to_string());
    }

    if tool_name == "copy_range" {
        if let Some(s) = args.get("source_path").and_then(|v| v.as_str()) {
            paths.push(s.to_string());
        }
        if let Some(t) = args.get("target_path").and_then(|v| v.as_str()) {
            paths.push(t.to_string());
        }
    }

    if tool_name == "web_fetch"
        && let Some(o) = args.get("output").and_then(|v| v.as_str())
    {
        paths.push(o.to_string());
    }

    if tool_name == "exec_command"
        && let Some(cwd) = args.get("workdir").and_then(|v| v.as_str())
    {
        paths.push(cwd.to_string());
    }

    if tool_name == "apply_patch"
        && let Some(patch) = args
            .get("input")
            .or_else(|| args.get("patch"))
            .and_then(|v| v.as_str())
    {
        paths.extend(patch_target_paths(patch));
    }

    paths
}

pub fn extract_target_paths_in(
    tool_name: &str,
    args: &serde_json::Value,
    base: &Path,
) -> Vec<PathBuf> {
    extract_raw_target_paths(tool_name, args)
        .into_iter()
        .map(|raw| resolve_target_path_in(PathBuf::from(raw), base))
        .collect()
}

/// Detect Windows extended-length/device namespace prefixes (`\\?\`, `\\.\`, `\??\`)
/// and alternate data streams (`:` outside an ASCII drive prefix) before path folding.
fn suspicious_path_syntax(raw: &str) -> Option<&'static str> {
    let slash_norm = raw.replace('/', "\\");
    if slash_norm.starts_with("\\\\?\\")
        || slash_norm.starts_with("\\\\.\\")
        || slash_norm.starts_with("\\??\\")
    {
        return Some("Win32 device or extended-length path prefix");
    }
    #[cfg(windows)]
    {
        let rest = if slash_norm.len() >= 2
            && slash_norm.as_bytes()[0].is_ascii_alphabetic()
            && slash_norm.as_bytes()[1] == b':'
        {
            &slash_norm[2..]
        } else {
            slash_norm.as_str()
        };
        if rest.contains(':') {
            return Some("alternate data stream or unexpected colon");
        }
    }
    None
}

pub fn summarize_permission_action(tool_name: &str, args: &serde_json::Value) -> Option<String> {
    if tool_name == "mcp_call" {
        return summarize_mcp_call(args);
    }
    if tool_name != "exec_command" {
        return None;
    }

    let mut parts = Vec::new();
    if let Some(command) = args
        .get("cmd")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        parts.push(format!("command: {}", json_display(command)));
    }
    for key in ["shell", "workdir"] {
        if let Some(value) = args
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            parts.push(format!("{key}: {}", json_display(value)));
        }
    }

    let escalate_reason = args
        .get("escalate_reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let with_escalated = escalate_reason.is_some();
    if let Some(reason) = escalate_reason {
        parts.push("escalated: true (runs outside the OS sandbox)".to_string());
        parts.push(format!("justification: {}", json_display(reason)));
    }

    if parts.is_empty() {
        return None;
    }

    if tool_name == "exec_command"
        && let Some(hint) = crate::permission::exec_admission::approval_risk_hint(args)
    {
        parts.push(hint);
    }

    #[cfg(feature = "local-exec")]
    let has_write_isolation = qaqh_sandbox::SandboxCapabilities::detect().filesystem_write_isolation;
    #[cfg(not(feature = "local-exec"))]
    let has_write_isolation = false;
    if !with_escalated && !has_write_isolation {
        parts.push(
            "WARNING: sandbox not enforced on this platform — the command will run with full user privileges (filesystem & network)"
                .to_string(),
        );
    }
    Some(bounded_action_summary(parts.join(" · ")))
}

fn json_display(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"?\"".to_string())
}

fn sensitive_field(key: &str) -> bool {
    let lowered = key.to_ascii_lowercase();
    ["key", "token", "secret", "password", "passwd", "authorization", "cookie"]
        .iter()
        .any(|needle| lowered.contains(needle))
}

fn redacted_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, value)| {
                    if sensitive_field(key) && !value.is_null() {
                        (
                            key.clone(),
                            serde_json::Value::String("[redacted]".to_string()),
                        )
                    } else {
                        (key.clone(), redacted_value(value))
                    }
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(redacted_value).collect())
        }
        other => other.clone(),
    }
}

fn redacted_preview(value: &serde_json::Value) -> String {
    redacted_value(value).to_string()
}

fn summarize_mcp_call(args: &serde_json::Value) -> Option<String> {
    const PREVIEW_CHARS: usize = 120;
    let server = args
        .get("server")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let tool = args
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    let mut parts = vec![
        format!("server: {}", json_display(server)),
        format!("tool: {}", json_display(tool)),
    ];
    if let Some(payload) = args.get("args") {
        let preview: String = redacted_preview(payload)
            .chars()
            .take(PREVIEW_CHARS)
            .collect();
        if !preview.trim().is_empty() && preview != "{}" && preview != "null" {
            parts.push(format!("args: {preview}"));
        }
    }
    Some(bounded_action_summary(parts.join(" · ")))
}

fn bounded_action_summary(value: String) -> String {
    const MAX_CHARS: usize = 4096;
    if value.chars().count() <= MAX_CHARS {
        return value;
    }
    let mut bounded: String = value.chars().take(MAX_CHARS - 1).collect();
    bounded.push('…');
    bounded
}

pub fn patch_target_paths(patch: &str) -> Vec<String> {
    const TAGS: [&str; 4] = [
        "*** Update File: ",
        "*** Add File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    let mut paths = Vec::new();
    for line in patch.lines() {
        let line = line.trim_start();
        for tag in TAGS {
            if let Some(rest) = line.strip_prefix(tag) {
                let p = rest.trim();
                if !p.is_empty() {
                    paths.push(p.to_string());
                }
                break;
            }
        }
    }
    paths
}

pub fn resolve_target_path(path: PathBuf) -> PathBuf {
    resolve_target_path_in(path, Path::new(""))
}

pub fn resolve_target_path_in(path: PathBuf, base: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path
    } else if base.as_os_str().is_empty() {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    } else {
        base.join(&path)
    };
    let normalized = normalize_lexically(&absolute);

    if !normalized
        .components()
        .any(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return normalized;
    }
    let mut ancestor = normalized.as_path();
    let mut missing = Vec::new();

    while !ancestor.exists() {
        let Some(name) = ancestor.file_name() else {
            return normalized;
        };
        missing.push(name.to_os_string());
        let Some(parent) = ancestor.parent() else {
            return normalized;
        };
        ancestor = parent;
    }

    let Ok(mut resolved) = std::fs::canonicalize(ancestor) else {
        return normalized;
    };
    for component in missing.iter().rev() {
        resolved.push(component);
    }
    resolved
}

pub fn normalize_lexically(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    path_clean::clean(path)
}

fn path_comparison_key(path: &Path) -> Vec<u8> {
    let raw = path.as_os_str().as_encoded_bytes();
    let stripped = match raw.strip_prefix(br"\\?\") {
        Some(rest) if rest.len() >= 2 && rest[0].is_ascii_alphabetic() && rest[1] == b':' => rest,
        _ => raw,
    };
    let mut bytes = stripped.to_vec();
    if cfg!(windows) {
        for b in &mut bytes {
            if *b == b'/' {
                *b = b'\\';
            } else {
                *b = b.to_ascii_lowercase();
            }
        }
    }
    bytes
}

fn trimmed_key(path: &Path) -> Option<Vec<u8>> {
    let mut key = path_comparison_key(path);
    while key.len() > 1 && matches!(key.last(), Some(b'/' | b'\\')) {
        key.pop();
    }
    if key.is_empty() || key == b"/" || key == b"\\" {
        return None;
    }
    Some(key)
}

pub fn path_within_dir(path: &Path, dir: &Path) -> bool {
    let Some(dir_key) = trimmed_key(dir) else {
        return false;
    };
    let Some(key) = trimmed_key(path) else {
        return false;
    };
    if key == dir_key {
        return true;
    }
    key.strip_prefix(dir_key.as_slice())
        .is_some_and(|rest| rest.first().is_some_and(|b| matches!(b, b'/' | b'\\')))
}

pub fn all_within_workspace(paths: &[PathBuf], workspace: &Path) -> bool {
    !paths.is_empty() && paths.iter().all(|p| path_within_dir(p, workspace))
}

pub fn is_self_administration_path(path: &Path) -> bool {
    // B7：清单迁入 `trust_roots`，由受保护判定与审批信任根过滤共用同一来源。
    crate::permission::trust_roots::is_self_administration_path_impl(path)
}

/// `exec_command` 的 cwd 或参数落在会话数据目录时同样按自管理面处理（P1-14）：
/// 相对路径 `cat messages.jsonl` 也能读到会话记录，不能因文件谓词放行会话数据而免审批。
pub fn is_exec_self_administration_path(path: &Path) -> bool {
    if is_self_administration_path(path) {
        return true;
    }
    let sessions = qaqh_config_schema::platform::sessions_dir();
    if !sessions.is_absolute() {
        return false;
    }
    let candidate = normalize_lexically(&resolve_target_path(path.to_path_buf()));
    let protected = normalize_lexically(&resolve_target_path(sessions));
    path_within_dir(&candidate, &protected)
}

pub fn is_skill_instruction_path(path: &Path, workspace_root: &Path) -> bool {
    let candidate = normalize_lexically(&resolve_target_path(path.to_path_buf()));
    if candidate.as_os_str().is_empty() {
        return false;
    }
    qaqh_skills::skill_roots(workspace_root).iter().any(|root| {
        let root_norm = normalize_lexically(&resolve_target_path(root.clone()));
        path_within_dir(&candidate, &root_norm)
    })
}

pub fn needs_permission(
    level: PermissionLevel,
    tool_name: &str,
    args: &serde_json::Value,
    workspace_root: &Path,
    trusted_dirs: &HashSet<PathBuf>,
    declared_category: ToolCategory,
) -> PermissionDecision {

    if matches!(tool_name, "todo_list" | "todo_update" | "todo_write") {
        return PermissionDecision::AutoApprove;
    }

    if tool_name == "ask" {
        return PermissionDecision::AutoApprove;
    }

    if tool_name == "a2ui" {
        return PermissionDecision::AutoApprove;
    }

    // C-03（v27.0.1）：ReadOnly 会话派生 `autonomous_sandbox` teammate 会在
    // authorization 侧获得无感工作区写（AskUser(Write) → SandboxAuto 静默升级），
    // 等效绕过只读模式；派生前必须经用户确认。
    if tool_name == "spawn_teammate"
        && level == PermissionLevel::ReadOnly
        && args
            .get("interaction_policy")
            .and_then(serde_json::Value::as_str)
            == Some("autonomous_sandbox")
    {
        return PermissionDecision::AskUser {
            reason: "read-only mode: spawning an autonomous-sandbox teammate would grant \
                     unattended workspace-write capabilities; confirmation required."
                .to_string(),
            paths: Vec::new(),
            category: ToolCategory::Exec,
            risk: PermissionRisk::High,
            consequence: "The teammate runs unattended and its workspace writes are \
                          auto-approved by the sandbox, bypassing read-only mode."
                .to_string(),
        };
    }

    if matches!(
        tool_name,
        "spawn_teammate"
            | "send_message"
            | "interrupt_teammate"
            | "task_create"
            | "task_claim"
            | "task_update"
            | "task_close"
    ) {
        return PermissionDecision::AutoApprove;
    }

    let raw_paths = extract_raw_target_paths(tool_name, args);
    let paths: Vec<PathBuf> = raw_paths
        .iter()
        .map(|raw| resolve_target_path_in(PathBuf::from(raw), workspace_root))
        .collect();

    if let Some(syntax_reason) = raw_paths
        .iter()
        .find_map(|raw| suspicious_path_syntax(raw))
    {
        return PermissionDecision::AskUser {
            reason: format!(
                "'{tool_name}' uses a restricted path form ({syntax_reason}) and requires confirmation."
            ),
            paths,
            category: declared_category,
            risk: PermissionRisk::High,
            consequence:
                "Special Win32 path prefixes or alternate data streams may bypass workspace boundary checks."
                    .to_string(),
        };
    }

    if paths.iter().any(|p| is_self_administration_path(p)) {
        let risk = PermissionRisk::High;
        return PermissionDecision::AskUser {
            reason: format!(
                "Daemon self-configuration access requires confirmation: '{}'",
                tool_name
            ),
            paths,
            category: ToolCategory::Read,
            risk,
            consequence:
                "May let the model rewrite its own permission tier / endpoint or read credentials."
                    .to_string(),
        };
    }

    let category = match tool_name {
        "write_stdin"
            if args
                .get("chars")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty) =>
        {
            ToolCategory::Read
        }
        "write_stdin" => ToolCategory::Exec,
        _ => declared_category,
    };
    let workspace_root = resolve_target_path(workspace_root.to_path_buf());
    let risk = classify_risk(category, &paths, &workspace_root);
    let consequence = risk.consequence().to_string();

    // C-02（v27.0.1）：工作区 `.git` / `.qaqh` 是宿主 gitx 与 harness 自身的控制面，
    // 写入等效改写执行面（hooks / fsmonitor / worktree registry / 项目 hooks），
    // 必须显式审批，且位于 `SkipPermissions` 旁路之前（不得静默放行）。
    if category == ToolCategory::Write
        && paths.iter().any(|path| {
            crate::permission::trust_roots::is_workspace_protected_path(path, &workspace_root)
        })
    {
        return PermissionDecision::AskUser {
            reason: format!(
                "Writing into workspace control directories (.git/.qaqh) requires confirmation: '{tool_name}'"
            ),
            paths,
            category,
            risk: PermissionRisk::High,
            consequence: "Control-plane writes (.git hooks/fsmonitor, .qaqh worktree registry \
                          or project hooks) can execute host-side commands on later git or \
                          harness calls."
                .to_string(),
        };
    }

    if category == ToolCategory::Write
        && paths
            .iter()
            .any(|path| is_skill_instruction_path(path, &workspace_root))
    {
        return PermissionDecision::AskUser {
            reason: format!(
                "Writing a skill file requires confirmation: '{}'",
                tool_name
            ),
            paths,
            category,
            risk: PermissionRisk::High,
            consequence: "Skill files are injected into model context as authoritative \
                          instructions and persist across sessions."
                .to_string(),
        };
    }

    if level == PermissionLevel::SkipPermissions {
        return PermissionDecision::AutoApprove;
    }

    let all_within_workspace_or_trusted = |targets: &[PathBuf]| -> bool {
        if all_within_workspace(targets, &workspace_root) {
            return true;
        }
        let trusted_keys: Vec<PathBuf> = trusted_dirs
            .iter()
            .map(|trusted| resolve_target_path(trusted.clone()))
            .collect();
        !targets.is_empty()
            && targets
                .iter()
                .filter(|path| !path_within_dir(path, &workspace_root))
                .all(|outside| {
                    trusted_keys
                        .iter()
                        .any(|trusted| path_within_dir(outside, trusted))
                })
    };

    if category == ToolCategory::Read {
        if paths.is_empty() || all_within_workspace_or_trusted(&paths) {
            return PermissionDecision::AutoApprove;
        }
    }

    if level >= PermissionLevel::WorkspaceWrite && category == ToolCategory::Write {
        if all_within_workspace_or_trusted(&paths) {
            return PermissionDecision::AutoApprove;
        }
    }

    let escalation_justification = (category == ToolCategory::Exec)
        .then(|| {
            args.get("escalate_reason")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .flatten();
    let requests_escalation = escalation_justification.is_some();

    let (reason, consequence) = if requests_escalation {
        let reason = match escalation_justification {
            Some(j) => format!(
                "'{tool_name}' requests escalated permissions outside the OS sandbox: {j}"
            ),
            None => format!(
                "'{tool_name}' requests escalated permissions outside the OS sandbox."
            ),
        };
        (
            reason,
            "Runs the command outside the OS sandbox with full user privileges (filesystem & network)."
                .to_string(),
        )
    } else if level == PermissionLevel::ReadOnly {
        (
            format!(
                "read-only mode: '{}' (write/exec/net) requires confirmation.",
                tool_name
            ),
            consequence,
        )
    } else if matches!(category, ToolCategory::Exec | ToolCategory::Net) {
        (
            format!(
                "'{}' requires execution or network confirmation.",
                tool_name
            ),
            consequence,
        )
    } else if category == ToolCategory::Read {
        (
            format!(
                "'{}' reads outside the workspace (one-time folder trust).",
                tool_name
            ),
            consequence,
        )
    } else {
        (
            format!(
                "'{}' writes outside the workspace (one-time folder trust).",
                tool_name
            ),
            consequence,
        )
    };

    PermissionDecision::AskUser {
        reason,
        paths,
        category,
        risk,
        consequence,
    }
}

fn workspace_trust_key(workspace_root: &Path) -> String {
    normalize_lexically(&resolve_target_path(workspace_root.to_path_buf()))
        .to_string_lossy()
        .into_owned()
}

/// 按工作区隔离的持久化信任目录集合（`始终允许` 仅针对所属工作区生效，非全局放开）。
pub struct TrustedFolderSet {
    session_id: String,
    by_workspace: std::collections::BTreeMap<String, Vec<String>>,
}

impl TrustedFolderSet {
    pub fn load(session_id: &str) -> Self {
        let path = trusted_folders_path(session_id);
        let by_workspace = if path.exists() {
            match std::fs::read_to_string(&path) {
                Ok(raw) => match serde_json::from_str::<std::collections::BTreeMap<String, Vec<String>>>(&raw) {
                    Ok(map) => map,
                    Err(error) => {
                        log::warn!(
                            "[permission] ignoring unrecognized trusted_folders format at {} (fail-closed): {error}",
                            path.display()
                        );
                        std::collections::BTreeMap::new()
                    }
                },
                Err(error) => {
                    log::warn!(
                        "[permission] failed to read trusted_folders at {}: {error}",
                        path.display()
                    );
                    std::collections::BTreeMap::new()
                }
            }
        } else {
            std::collections::BTreeMap::new()
        };
        Self {
            session_id: session_id.to_string(),
            by_workspace,
        }
    }

    pub fn trust_for(&mut self, workspace_root: &Path, dir: &Path) {
        let key = workspace_trust_key(workspace_root);
        let dir_str = dir.to_string_lossy().into_owned();
        if key.is_empty() || dir_str.is_empty() {
            return;
        }
        let list = self.by_workspace.entry(key).or_default();
        if !list.contains(&dir_str) {
            list.push(dir_str);
            self.save();
        }
    }

    pub fn dirs_for(&self, workspace_root: &Path) -> HashSet<PathBuf> {
        let key = workspace_trust_key(workspace_root);
        self.by_workspace
            .get(&key)
            .map(|list| list.iter().map(PathBuf::from).collect())
            .unwrap_or_default()
    }

    pub fn contains_for(&self, workspace_root: &Path, dir: &Path) -> bool {
        let key = workspace_trust_key(workspace_root);
        let dir_str = dir.to_string_lossy();
        self.by_workspace
            .get(&key)
            .is_some_and(|list| list.iter().any(|entry| entry == dir_str.as_ref()))
    }

    pub fn is_empty(&self) -> bool {
        self.by_workspace.values().all(Vec::is_empty)
    }

    fn save(&self) {
        let path = trusted_folders_path(&self.session_id);
        let Some(dir) = path.parent() else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(
            &path,
            serde_json::to_string_pretty(&self.by_workspace).unwrap_or_default(),
        );
    }
}

fn trusted_folders_path(session_id: &str) -> PathBuf {
    crate::permission::workspace::qaqh_dir_in("")
        .join("sessions")
        .join(session_id)
        .join("trusted_folders.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct LinkedTempTree {
        root: PathBuf,
        link: PathBuf,
    }

    impl Drop for LinkedTempTree {
        fn drop(&mut self) {
            #[cfg(windows)]
            let _ = std::fs::remove_dir(&self.link);
            #[cfg(unix)]
            let _ = std::fs::remove_file(&self.link);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn linked_temp_tree() -> (LinkedTempTree, PathBuf, PathBuf) {
        let unique = format!(
            "qaqh-permission-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock before Unix epoch")
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let workspace = root.join("workspace");
        let outside = root.join("outside");
        let link = workspace.join("external-link");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        std::fs::create_dir_all(&outside).expect("create outside directory");

        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .status()
                .expect("create directory junction");
            assert!(status.success(), "mklink /J failed: {status}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).expect("create directory symlink");

        (
            LinkedTempTree {
                root,
                link: link.clone(),
            },
            workspace,
            link.join("new.txt"),
        )
    }

    #[test]
    fn from_u8_is_exhaustively_fail_closed() {

        for raw in 0u8..=255 {
            let level = PermissionLevel::from_u8(raw);
            match raw {
                1..=4 => {
                    assert_eq!(level.to_u8(), raw, "legal tier {raw} must map to itself");
                    assert!(PermissionLevel::is_valid_u8(raw));
                    assert_eq!(PermissionLevel::try_from_u8(raw), Ok(level));
                }
                invalid => {
                    assert_eq!(
                        level,
                        PermissionLevel::ReadOnly,
                        "illegal tier {invalid} must degrade to read-only, not fail open"
                    );
                    assert!(!PermissionLevel::is_valid_u8(invalid));
                    assert!(
                        PermissionLevel::try_from_u8(invalid).is_err(),
                        "illegal level {invalid} must be rejected by the strict parser"
                    );
                }
            }
        }
    }

    #[test]
    fn grep_dir_alias_outside_workspace_requires_confirmation() {
        // C-01（v27.0.1）：`dir` 别名 / 标量 `paths` 曾绕过权限路径提取，
        // 空路径集让 `Read` 类无条件放行。
        let outside = std::env::temp_dir()
            .join("qaqh-c01-outside")
            .join("secrets.toml");
        for args in [
            serde_json::json!({"pattern": ".", "dir": outside.display().to_string()}),
            serde_json::json!({"pattern": ".", "paths": outside.display().to_string()}),
        ] {
            let decision = needs_permission(
                PermissionLevel::WorkspaceWrite,
                "grep",
                &args,
                Path::new("."),
                &HashSet::new(),
                ToolCategory::Read,
            );
            assert!(
                matches!(decision, PermissionDecision::AskUser { .. }),
                "grep via alias args outside the workspace must require confirmation: {args}"
            );
        }
    }

    #[test]
    fn workspace_control_dir_writes_always_require_confirmation() {
        // C-02（v27.0.1）：`.git` / `.qaqh` 是宿主 gitx 与 harness 自身的控制面，
        // 写入等效改写执行面（hooks / fsmonitor / worktree registry），
        // 即使 `SkipPermissions` 也不得静默放行。
        let workspace = std::env::temp_dir().join("qaqh-c02-ws");
        std::fs::create_dir_all(&workspace).unwrap();
        for target in [".git/hooks/pre-commit", ".git/config", ".qaqh/worktree/registry.json"] {
            for level in [PermissionLevel::WorkspaceWrite, PermissionLevel::SkipPermissions] {
                let decision = needs_permission(
                    level,
                    "write",
                    &serde_json::json!({"path": target}),
                    &workspace,
                    &HashSet::new(),
                    ToolCategory::Write,
                );
                assert!(
                    matches!(decision, PermissionDecision::AskUser { .. }),
                    "write to {target} at level {} must require confirmation",
                    level.to_u8()
                );
            }
        }
        // 防误伤：普通工作区文件与相邻命名目录保持自动放行。
        for target in [".gitignore", ".qaqh2/notes.md", "src/lib.rs"] {
            let decision = needs_permission(
                PermissionLevel::WorkspaceWrite,
                "write",
                &serde_json::json!({"path": target}),
                &workspace,
                &HashSet::new(),
                ToolCategory::Write,
            );
            assert!(
                matches!(decision, PermissionDecision::AutoApprove),
                "normal workspace write {target} must stay auto-approved"
            );
        }
    }

    #[test]
    fn autonomous_sandbox_teammate_spawn_is_gated_in_read_only_mode() {
        // C-03（v27.0.1）：ReadOnly 会话派生 `autonomous_sandbox` teammate 会在
        // authorization 侧获得无感工作区写（SandboxAuto 升级），必须先经用户确认；
        // interactive 派生保持放行。
        let interactive = needs_permission(
            PermissionLevel::ReadOnly,
            "spawn_teammate",
            &serde_json::json!({"task_description": "x"}),
            Path::new("."),
            &HashSet::new(),
            ToolCategory::Exec,
        );
        assert!(matches!(interactive, PermissionDecision::AutoApprove));

        let autonomous = needs_permission(
            PermissionLevel::ReadOnly,
            "spawn_teammate",
            &serde_json::json!({"task_description": "x", "interaction_policy": "autonomous_sandbox"}),
            Path::new("."),
            &HashSet::new(),
            ToolCategory::Exec,
        );
        assert!(
            matches!(autonomous, PermissionDecision::AskUser { .. }),
            "read-only session must not silently spawn an autonomous-sandbox teammate"
        );
    }

    #[test]
    fn ask_user_does_not_open_a_second_permission_dialog() {
        let decision = needs_permission(
            PermissionLevel::ReadOnly,
            "ask",
            &serde_json::json!({"question":"Continue?"}),
            Path::new("."),
            &HashSet::new(),
            ToolCategory::Read,
        );

        assert!(matches!(decision, PermissionDecision::AutoApprove));
    }

    #[test]
    fn session_todo_operations_never_open_permission_dialogs() {
        for level in [
            PermissionLevel::ReadOnly,
            PermissionLevel::WorkspaceWrite,
            PermissionLevel::SkipPermissions,
        ] {
            let tool_name = "todo_write";
            {
                let decision = needs_permission(
                    level,
                    tool_name,
                    &serde_json::json!({"items": [{"title": "t"}]}),
                    Path::new("."),
                    &HashSet::new(),
                    ToolCategory::Write,
                );
                assert!(
                    matches!(decision, PermissionDecision::AutoApprove),
                    "{tool_name} should be auto-approved at level {}",
                    level.to_u8()
                );
            }
        }
    }

    #[test]
    fn permission_risk_distinguishes_read_workspace_write_and_exec() {
        let workspace = resolve_target_path(PathBuf::from("C:/repo"));

        assert_eq!(
            classify_risk(ToolCategory::Read, &[], &workspace),
            PermissionRisk::Low
        );
        assert_eq!(
            classify_risk(
                ToolCategory::Write,
                &[workspace.join("src/lib.rs")],
                &workspace,
            ),
            PermissionRisk::Medium
        );
        assert_eq!(
            classify_risk(ToolCategory::Exec, &[], &workspace),
            PermissionRisk::High
        );
        assert_eq!(
            classify_risk(
                ToolCategory::Write,
                &[resolve_target_path(PathBuf::from("C:/outside/file"))],
                &workspace,
            ),
            PermissionRisk::High
        );
    }

    #[test]
    fn workspace_free_requires_approval_for_missing_file_beneath_external_link() {
        let (_temp, workspace, target) = linked_temp_tree();

        let decision = needs_permission(
            PermissionLevel::WorkspaceWrite,
            "write",
            &serde_json::json!({"path": target}),
            &workspace,
            &HashSet::new(),
            ToolCategory::Write,
        );

        assert!(
            matches!(decision, PermissionDecision::AskUser { .. }),
            "a missing file beneath an external directory link must not auto-approve"
        );
    }

    #[test]
    fn workspace_free_requires_approval_for_missing_file_after_parent_traversal() {
        let (_temp, workspace, _) = linked_temp_tree();
        let target = workspace
            .join("missing")
            .join("..")
            .join("..")
            .join("outside")
            .join("new.txt");

        let decision = needs_permission(
            PermissionLevel::WorkspaceWrite,
            "write",
            &serde_json::json!({"path": target}),
            &workspace,
            &HashSet::new(),
            ToolCategory::Write,
        );

        assert!(
            matches!(decision, PermissionDecision::AskUser { .. }),
            "parent traversal to a missing file outside the workspace must not auto-approve"
        );
    }

    #[test]
    fn self_administration_files_require_approval_but_session_data_does_not() {
        let data = qaqh_config_schema::platform::data_dir();
        if !data.is_absolute() {
            return;
        }
        let ws = std::env::temp_dir().join("qaqh-ws-admin");
        for path in [
            qaqh_config_schema::platform::config_path(),
            qaqh_config_schema::platform::providers_path(),
            data.join("secrets.toml"),
            data.join("daemon.endpoint"),
            data.join("daemon.sock"),
            qaqh_config_schema::platform::daemon_lock_path(),
        ] {
            assert!(
                is_self_administration_path(&path),
                "{path:?} is daemon self-configuration"
            );
            let decision = needs_permission(
                PermissionLevel::SkipPermissions,
                "read",
                &serde_json::json!({ "path": path.display().to_string() }),
                &ws,
                &HashSet::new(),
                ToolCategory::Read,
            );
            assert!(
                matches!(decision, PermissionDecision::AskUser { .. }),
                "self-config path {path:?} must require approval even under SkipPermissions, got {decision:?}"
            );
        }

        for path in [
            qaqh_config_schema::platform::sessions_dir()
                .join("abc")
                .join("meta.json"),
            data.join("workspace")
                .join("sessions")
                .join("abc")
                .join("trusted_folders.json"),
        ] {
            assert!(
                is_self_administration_path(&path),
                "{path:?} must be protected as session/trust data"
            );
        }

        assert!(
            !is_self_administration_path(&data.join("token_stats.jsonl")),
            "token_stats.jsonl must not be treated as self-configuration"
        );

        for path in [
            std::path::Path::new("C:/elsewhere/config.toml"),
            std::path::Path::new("/opt/project/myconfig.toml"),
        ] {
            assert!(
                !is_self_administration_path(path),
                "{path:?} must not be sensitive"
            );
        }
    }

    #[test]
    fn workspace_free_requires_approval_for_exec_and_network() {

        for (tool, category) in [
            ("exec_command", ToolCategory::Exec),
            ("web_fetch", ToolCategory::Net),
        ] {
            let decision = needs_permission(
                PermissionLevel::WorkspaceWrite,
                tool,
                &serde_json::json!({}),
                Path::new("."),
                &HashSet::new(),
                category,
            );
            assert!(
                matches!(decision, PermissionDecision::AskUser { .. }),
                "workspace-write must ask before {tool}"
            );
        }
    }

    #[test]
    fn skip_permissions_auto_approves_execution_and_network() {
        for (tool, category) in [
            ("exec_command", ToolCategory::Exec),
            ("spawn_teammate", ToolCategory::Exec),
            ("web_fetch", ToolCategory::Net),
        ] {
            let decision = needs_permission(
                PermissionLevel::SkipPermissions,
                tool,
                &serde_json::json!({}),
                Path::new("."),
                &HashSet::new(),
                category,
            );
            assert!(
                matches!(decision, PermissionDecision::AutoApprove),
                "SkipPermissions bypass must auto-approve {tool}"
            );
        }
    }

    #[test]
    fn skip_permissions_keeps_reads_and_writes_frictionless() {
        for (tool, category) in [
            ("read", ToolCategory::Read),
            ("write", ToolCategory::Write),
            ("edit", ToolCategory::Write),
        ] {
            let decision = needs_permission(
                PermissionLevel::SkipPermissions,
                tool,
                &serde_json::json!({"path": "src/lib.rs"}),
                Path::new("."),
                &HashSet::new(),
                category,
            );
            assert!(
                matches!(decision, PermissionDecision::AutoApprove),
                "SkipPermissions must keep {tool} auto-approved"
            );
        }
    }

}
