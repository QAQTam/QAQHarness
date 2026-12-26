//! B7 / ADR-0074 / P0-9：会话授权最小化。
//!
//! 旧模型用四个“整类布尔”（exec / 提权 exec / net / write 各一个）记录会话授权：任意一条
//! 命令的会话批准都会在整个会话里放开整类能力（B12 守卫要求这些字段标识符出现 0 次）。
//! 本模块用窄授权集合替换：
//!
//! - **exec**：记录命令前缀（[`exec_prefix_of`]：用户实际看到的完整 trim 命令文本，不截短），
//!   并绑定 shell 方言与提权维度 `escalated`；匹配只允许“同一前缀 + 同一方言 + 同一提权维度
//!   + 仅追加纯字面量 argv 词元”（见 [`prefix_matches`]）。提权批准不是所有 exec 的通行证。
//! - **write**：只记录经解析、且通过受保护过滤的具体路径（精确匹配；目录不展开子树）。
//! - **net**：本切片没有协议/UI 的显式开网字段，`Session` / `Persistent` 一律不记录、不放行
//!   （fail-closed 取舍，见 [`challenge_is_session_approved`] 的 Net 分支）。
//! - **mcp**：保留按 server 的会话级许可（`allowed_mcp_servers`）。
//!
//! 命中这里的前缀/路径只是“替代本次审批”的必要条件之一：engine 的
//! `WorkspaceToolPort::is_session_approved` 还独立复核 A1 的硬门
//! （受保护路径 / 敏感 / 高危，见 `exec_admission::exec_requires_fresh_approval`）与
//! “Daemon self-configuration” / “Writing a skill file” 文案前缀。硬门命中时必须逐次审批。
//!
//! [`session_grant_target`] 是“本对话授权能替代什么”的唯一事实：命中检查
//! （[`challenge_is_session_approved`]）与审批卡按钮供给（[`GrantOffer`]）都由它派生；
//! 卡片没有供给的作用域经 [`effective_answer`] 收敛后不得生效。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use qaqh_protocol::{PermissionGrantScope, PermissionRequestView};
use qaqh_tools::permission::exec_admission::exec_requires_fresh_approval;
use qaqh_tools::permission::trust_roots::approval_trust_root_allowed;
use qaqh_tools::workspace::permission::exec_shell_kind;
use qaqh_tools::workspace::{PermissionChallenge, PermissionLevel, ToolCategory, ToolInvocation};

use super::approval_trust::trusted_dir_candidates;
use super::mcp_server_of;
use crate::ports::PermissionAnswer;

/// 会话级 exec 授权：一条字面前缀 + shell 方言 + 提权维度。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecSessionGrant {
    /// `cmd.trim()` 的完整字面文本（见 [`exec_prefix_of`]）。
    prefix: String,
    /// `posix` / `powershell` / `cmd`（来自 `exec_shell_kind`）。
    shell: &'static str,
    /// 是否来自 `escalate_reason` 非空的越沙箱批准；两个维度互不包含。
    escalated: bool,
}

/// 会话级 write 授权：只覆盖这一个具体路径（不展开目录子树）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct WriteSessionGrant {
    path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct SessionApprovalStore {
    exec_grants: Vec<ExecSessionGrant>,
    write_grants: Vec<WriteSessionGrant>,
    pub allowed_mcp_servers: HashSet<String>,
}

fn shell_key(hint: Option<&str>) -> &'static str {
    // 未指定 shell 时以执行层实际采用的缺省 shell 为准，而不是平台缺省值：
    // 否则同一条命令在“带 / 不带 shell 字段”时会落进两个授权桶。
    let hint = hint.unwrap_or_else(|| qaqh_tools::process::exec::shell::default_shell_name());
    match exec_shell_kind(Some(hint)) {
        qaqh_tools::workspace::permission::ExecShellKind::Posix => "posix",
        qaqh_tools::workspace::permission::ExecShellKind::PowerShell => "powershell",
        qaqh_tools::workspace::permission::ExecShellKind::Cmd => "cmd",
    }
}

fn escalated_flag(args: &serde_json::Value) -> bool {
    args.get("escalate_reason")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|reason| !reason.trim().is_empty())
}

/// 从 `cmd` 提取会话授权前缀：取用户实际看到的完整命令文本（去首尾空白），**不截短**。
///
/// 选型理由：协议/UI 还没有独立的“授权范围（前缀）”展示字段，审批视图展示的是完整命令；
/// 把整条命令作为前缀，命中范围永远是“已展示命令文本 + 仅追加的纯字面量词元”，
/// 不会出现“用户批准 `rm -rf build`，会话却放行 `rm` 的任意参数”的整类扩权。
/// 空命令 / 纯空白返回 `None`，绝不记录成万能前缀。
pub(crate) fn exec_prefix_of(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

/// 纯字面量字符白名单：字母数字与 `- _ . / \ : , = + @`。刻意**排除**空白、
/// 引号、`$`、`%`、反引号、`; | & < > ( ) { } [ ] * ? ~ ! # ^` 以及换行等控制字符，
/// 因此任何环境展开 / 命令替换 / 重定向 / 管道 / 链式执行 / 通配 / 注释都无法出现在前缀后缀里。
fn is_plain_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '-' | '_' | '.' | '/' | '\\' | ':' | ',' | '=' | '+' | '@'
        )
}

fn is_plain_fragment(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|ch| is_plain_char(ch) || ch == ' ' || ch == '\t')
}

/// 前缀匹配：同一命令文本，或（仅当已授权前缀是纯字面量时）在同一词元边界后追加
/// 纯字面量参数。`lsof` 不匹配前缀 `ls`；`ls -la` 匹配 `ls`；`ls ; rm x` / `ls $(x)` 不匹配。
fn prefix_matches(granted: &str, command: &str) -> bool {
    if granted.is_empty() || command.is_empty() {
        return false;
    }
    if command == granted {
        return true;
    }
    if !is_plain_fragment(granted) {
        return false;
    }
    let Some(rest) = command.strip_prefix(granted) else {
        return false;
    };
    let Some(first) = rest.chars().next() else {
        return false;
    };
    if first != ' ' && first != '\t' {
        return false;
    }
    is_plain_fragment(rest)
}

fn same_path(left: &Path, right: &Path) -> bool {
    qaqh_tools::workspace::path_within_dir(left, right)
        && qaqh_tools::workspace::path_within_dir(right, left)
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

impl SessionApprovalStore {
    /// 记录一次会话级批准。
    ///
    /// - `mcp_call`：沿用按 server 的许可；
    /// - `exec_command`：按 [`exec_prefix_of`] 记录前缀，绑定 shell 与提权维度；
    /// - 其它（含 `net`）：不记录（write 路径需要 `details.paths`，走 [`Self::grant_write_paths`]）。
    pub fn grant(&mut self, tool_name: &str, category: &str, args: &serde_json::Value) {
        if tool_name == "mcp_call" {
            if let Some(server) = mcp_server_of(args) {
                self.allowed_mcp_servers.insert(server.to_owned());
            }
            return;
        }
        if tool_name != "exec_command" || category != "exec" {
            return;
        }
        let Some(command) = args.get("cmd").and_then(serde_json::Value::as_str) else {
            return;
        };
        let Some(prefix) = exec_prefix_of(command) else {
            return;
        };
        let grant = ExecSessionGrant {
            prefix,
            shell: shell_key(args.get("shell").and_then(serde_json::Value::as_str)),
            escalated: escalated_flag(args),
        };
        push_unique(&mut self.exec_grants, grant);
    }

    /// 记录 write 会话授权的具体路径（来自 `details.paths`，解析后逐个过滤）。
    ///
    /// 受保护自管理路径与 skill 指令路径（以及包含它们的目录）永不记录；
    /// 记录的是目标本身而不是父目录 —— 目录授权不展开为子树。
    pub(crate) fn grant_write_paths(&mut self, paths: &[String], workspace_root: &Path) {
        for raw in paths {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let resolved =
                qaqh_tools::workspace::resolve_target_path_in(PathBuf::from(raw), workspace_root);
            if resolved.as_os_str().is_empty()
                || !approval_trust_root_allowed(&resolved, workspace_root)
            {
                continue;
            }
            push_unique(&mut self.write_grants, WriteSessionGrant { path: resolved });
        }
    }

    pub fn allows_mcp_server(&self, server: &str) -> bool {
        self.allowed_mcp_servers.contains(server)
    }

    /// 纯语法匹配：前缀 + shell 方言 + 提权维度全部一致。**不含** A1 硬门复核，
    /// 调用方必须同时经过 [`challenge_is_session_approved`]（或等价地先跑硬门）。
    pub(crate) fn matches_exec(&self, args: &serde_json::Value) -> bool {
        let Some(command) = args.get("cmd").and_then(serde_json::Value::as_str) else {
            return false;
        };
        let command = command.trim();
        if command.is_empty() {
            return false;
        }
        let shell = shell_key(args.get("shell").and_then(serde_json::Value::as_str));
        let escalated = escalated_flag(args);
        self.exec_grants.iter().any(|grant| {
            grant.shell == shell && grant.escalated == escalated && prefix_matches(&grant.prefix, command)
        })
    }

    /// 本次挑战的**所有**资源路径都必须落在已授权的具体路径集合内；空集合 fail-closed。
    pub(crate) fn covers_write_targets(&self, resources: &[PathBuf]) -> bool {
        if self.write_grants.is_empty() || resources.is_empty() {
            return false;
        }
        resources.iter().all(|resource| {
            if resource.as_os_str().is_empty() {
                return false;
            }
            let resolved = qaqh_tools::workspace::resolve_target_path(resource.clone());
            !resolved.as_os_str().is_empty()
                && self
                    .write_grants
                    .iter()
                    .any(|grant| same_path(&grant.path, &resolved))
        })
    }
}

/// B7：批准只替代“本次审批”，不得隐式修改 `NetworkPolicy`。
///
/// - 带 `escalate_reason` 的 `exec_command` 获批后，沿用既有语义使用
///   `SandboxSpec::disabled()`（仅本次调用；policy 本身不落回写）；
/// - 非提权命令获批（Once / Session / Persistent 任一来源）保持原 `sandbox_spec`，
///   network 不变。旧实现在这里把 `network` 改成 `disabled().network`（Allow），
///   是 P0-9 的隐式开网，已物理删除。
pub(crate) fn approved_exec_sandbox_spec(
    base: &qaqh_tools::workspace::tool_api::SandboxSpec,
    tool_name: &str,
    args: &serde_json::Value,
    approved: bool,
) -> qaqh_tools::workspace::tool_api::SandboxSpec {
    if approved && tool_name == "exec_command" && escalated_flag(args) {
        qaqh_tools::workspace::tool_api::SandboxSpec::disabled()
    } else {
        base.clone()
    }
}

fn is_builtin_fs_write_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "write" | "edit" | "apply_patch" | "delete" | "delete_file" | "copy_range"
    )
}

fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    let mut current = path.parent()?;
    while !current.as_os_str().is_empty() {
        if current.parent().is_none() {
            return None;
        }
        match std::fs::symlink_metadata(current) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(meta) if meta.is_dir() => return Some(current.to_path_buf()),
            Ok(_) => return None,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                current = current.parent()?;
            }
            Err(_) => return None,
        }
    }
    None
}

/// 为已获批的内置文件写工具计算单次沙箱策略（覆盖 `Once`、尚不存在的新子目录、
/// 以及父目录含受保护路径但目标文件本身未受保护的跨工作区写入）。
/// 返回 `(spec, widened)`；`widened == true` 时调用方须在执行后立即驱逐临时 `fs-worker`。
pub(crate) fn approved_write_sandbox_spec(
    base: &qaqh_tools::workspace::tool_api::SandboxSpec,
    tool_name: &str,
    category: ToolCategory,
    resources: &[PathBuf],
    workspace_root: &Path,
    approved: bool,
) -> Result<(qaqh_tools::workspace::tool_api::SandboxSpec, bool), String> {
    if !approved
        || !base.enabled
        || category != ToolCategory::Write
        || !is_builtin_fs_write_tool(tool_name)
        || resources.is_empty()
    {
        return Ok((base.clone(), false));
    }

    let ws_norm = qaqh_tools::workspace::resolve_target_path(workspace_root.to_path_buf());
    let mut spec = base.clone();
    let mut widened = false;

    for raw in resources {
        if raw.as_os_str().is_empty() {
            continue;
        }
        let target = qaqh_tools::workspace::normalize_lexically(
            &qaqh_tools::workspace::resolve_target_path_in(raw.clone(), &ws_norm),
        );
        if qaqh_tools::workspace::path_within_dir(&target, &ws_norm) {
            continue;
        }
        if base.writable_roots.iter().any(|root| {
            let root_norm = qaqh_tools::workspace::resolve_target_path(root.clone());
            qaqh_tools::workspace::path_within_dir(&target, &root_norm)
                && std::fs::symlink_metadata(&root_norm).is_ok_and(|meta| meta.is_dir())
        }) {
            continue;
        }
        if !approval_trust_root_allowed(&target, &ws_norm) {
            return Err(format!(
                "protected path {} cannot be widened for sandboxed file write",
                target.display()
            ));
        }
        let Some(mount_dir) = nearest_existing_dir(&target) else {
            return Err(format!(
                "cannot locate a safe non-root existing parent directory for {}",
                target.display()
            ));
        };
        if !spec.writable_roots.contains(&mount_dir) {
            spec.writable_roots.push(mount_dir.clone());
            widened = true;
        }
        if !approval_trust_root_allowed(&mount_dir, &ws_norm) {
            for protected in qaqh_tools::permission::protected_descendants_under(&mount_dir, &ws_norm)
            {
                if !spec.deny_write_paths.contains(&protected) {
                    spec.deny_write_paths.push(protected);
                    widened = true;
                }
            }
        }
    }

    Ok((spec, widened))
}

/// 挑战在「本对话」作用域下会被记住、并被后续命中检查复用的对象。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionGrantTarget {
    /// 同一条 `exec_command` 命令文本（绑定 shell 方言与提权维度）。
    ExecCommand,
    /// 挑战所列的具体路径集合。
    WritePaths,
    /// 同一 MCP server。
    McpServer,
}

/// 审批卡可以如实承诺的授权范围。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantOffer {
    /// 「本对话」按钮承诺并被记住的对象；`None` = 只能逐次审批。
    pub session: Option<SessionGrantTarget>,
    /// 会整目录进入信任集合的工作区外目录（会话期即时生效，「始终允许」时落盘）。
    /// 非空时按钮文案承诺的是文件夹而不是具体路径。
    pub trusted_dirs: Vec<PathBuf>,
}

impl GrantOffer {
    /// 由挑战与其审批视图路径推出；只读档位下目录信任不改变任何判定，故不供给。
    pub(crate) fn for_challenge(challenge: &PermissionChallenge, paths: &[String]) -> Self {
        let session = session_grant_target(challenge);
        let trusted_dirs = match session {
            Some(SessionGrantTarget::WritePaths)
                if challenge.context().permission_level >= PermissionLevel::WorkspaceWrite =>
            {
                trusted_dir_candidates(paths, challenge.workspace_root())
            }
            _ => Vec::new(),
        };
        Self {
            session,
            trusted_dirs,
        }
    }

    /// 「始终允许」只在整目录信任会落盘时才如实。
    pub(crate) fn is_persistent(&self) -> bool {
        !self.trusted_dirs.is_empty()
    }
}

/// 未被供给的作用域不得生效：把答复收敛到该审批实际承诺的最大范围。
/// 请求了更宽作用域的客户端（如 TUI 固定键位）仍完成本次批准，但不会被记住任何未承诺的授权。
pub(crate) fn effective_answer(
    offer: &GrantOffer,
    mut answer: PermissionAnswer,
) -> PermissionAnswer {
    if answer.approved {
        answer.scope = match (answer.scope, offer.session.is_some(), offer.is_persistent()) {
            (PermissionGrantScope::Persistent, _, true) => PermissionGrantScope::Persistent,
            (PermissionGrantScope::Persistent | PermissionGrantScope::Session, true, _) => {
                PermissionGrantScope::Session
            }
            (_, _, _) => PermissionGrantScope::Once,
        };
    }
    answer.trust_folder = answer.approved && answer.scope == PermissionGrantScope::Persistent;
    answer
}

/// 挑战能否被「本对话」授权替代，以及被记住的对象；硬门命中时恒为 `None`。
///
/// 两把独立的锁：
/// 1. A1 准入（`admit_with_context` → `exec_admission::sandbox_classified_auto` / `needs_permission`）
///    已经决定本次调用会不会走到挑战；会话授权只能替代“用户点批准”这一步，不能把
///    `Admission::Denied` 变成可执行。
/// 2. 对 exec 挑战，这里再次独立调用 [`exec_requires_fresh_approval`]（与 A1 第①②③级共用
///    同一份受保护路径清单与 `scan_command_risks` 扫描器）：命中受保护路径 / 敏感路径 /
///    高危分类的命令必须逐次审批，此前相似前缀的会话授权不生效。
pub(crate) fn session_grant_target(challenge: &PermissionChallenge) -> Option<SessionGrantTarget> {
    let reason = challenge.reason();
    if reason.starts_with("Daemon self-configuration") || reason.starts_with("Writing a skill file") {
        return None;
    }
    if challenge.tool_name() == "mcp_call" {
        return mcp_server_of(challenge.normalized_args()).map(|_| SessionGrantTarget::McpServer);
    }
    let workspace_root = challenge.workspace_root();
    match challenge.category() {
        ToolCategory::Exec => {
            // 仅 exec_command 走前缀授权；write_stdin 等其它 Exec 类工具一律不继承（P1-5 另行切片）。
            if challenge.tool_name() != "exec_command" {
                return None;
            }
            let invocation = ToolInvocation {
                session_id: challenge.context().session_id.clone(),
                call_id: challenge.context().call_id.clone(),
                tool_name: challenge.tool_name().to_string(),
                args: challenge.normalized_args().clone(),
                category: ToolCategory::Exec,
            };
            if exec_requires_fresh_approval(&invocation, workspace_root) {
                return None;
            }
            Some(SessionGrantTarget::ExecCommand)
        }
        // P0-9 fail-closed：没有显式开网字段前，Net 只能 Once；会话/持久作用域永不自动放行。
        ToolCategory::Net => None,
        ToolCategory::Write => {
            let resources = challenge.resources();
            if resources.is_empty() {
                return None;
            }
            if resources
                .iter()
                .any(|path| !approval_trust_root_allowed(path, workspace_root))
            {
                return None;
            }
            Some(SessionGrantTarget::WritePaths)
        }
        ToolCategory::Read => None,
    }
}

/// 挑战是否可被既有会话授权替代“本次审批”；判定对象与 [`GrantOffer`] 同源。
pub(crate) fn challenge_is_session_approved(
    store: &SessionApprovalStore,
    challenge: &PermissionChallenge,
) -> bool {
    match session_grant_target(challenge) {
        None => false,
        Some(SessionGrantTarget::ExecCommand) => store.matches_exec(challenge.normalized_args()),
        Some(SessionGrantTarget::WritePaths) => store.covers_write_targets(challenge.resources()),
        Some(SessionGrantTarget::McpServer) => mcp_server_of(challenge.normalized_args())
            .is_some_and(|server| store.allows_mcp_server(server)),
    }
}

/// 把一次会话/持久批准写进授权集合：exec/net/MCP 由 [`SessionApprovalStore::grant`] 处理，
/// write 的具体路径来自 `details.paths`（challenge.resources 的投影）。
pub(crate) fn grant_from_approval(
    store: &mut SessionApprovalStore,
    details: &PermissionRequestView,
    args: &serde_json::Value,
    workspace_root: &Path,
) {
    store.grant(&details.tool_name, &details.category, args);
    if details.category == ToolCategory::Write.as_str() && details.tool_name != "mcp_call" {
        store.grant_write_paths(&details.paths, workspace_root);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use qaqh_config_schema::policy::NetworkPolicy;

    #[test]
    fn exec_prefix_is_the_visible_trimmed_command_and_empty_never_grants() {
        assert_eq!(exec_prefix_of("   ").as_deref(), None);
        assert_eq!(exec_prefix_of("").as_deref(), None);
        assert_eq!(exec_prefix_of("\t\n").as_deref(), None);
        assert_eq!(
            exec_prefix_of("  cargo test --lib  ").as_deref(),
            Some("cargo test --lib"),
            "the prefix is the full visible command, never a shortened program-only wildcard"
        );

        let mut store = SessionApprovalStore::default();
        store.grant("exec_command", "exec", &serde_json::json!({ "cmd": "   " }));
        store.grant("exec_command", "exec", &serde_json::json!({}));
        assert!(!store.matches_exec(&serde_json::json!({ "cmd": "ls" })));
        assert!(!store.matches_exec(&serde_json::json!({ "cmd": "" })));
        assert!(!store.matches_exec(&serde_json::json!({})));
    }

    #[test]
    fn prefix_matching_requires_a_token_boundary_and_plain_literal_suffix() {
        assert!(prefix_matches("ls", "ls"));
        assert!(prefix_matches("ls", "ls -la"));
        assert!(prefix_matches("ls", "ls\t-la"));
        assert!(prefix_matches("cargo test --lib", "cargo test --lib --quiet --features a,b"));
        assert!(!prefix_matches("ls", "lsof"));
        assert!(!prefix_matches("ls", "ls;rm x"));
        assert!(!prefix_matches("ls", "ls && rm x"));
        assert!(!prefix_matches("ls", "ls | cat"));
        assert!(!prefix_matches("ls", "ls > out.txt"));
        assert!(!prefix_matches("ls", "ls $(echo x)"));
        assert!(!prefix_matches("ls", "ls `echo x`"));
        assert!(!prefix_matches("ls", "ls \"-la\""));
        assert!(!prefix_matches("ls", "ls %USERPROFILE%"));
        assert!(!prefix_matches("ls", "ls *.rs"));
        assert!(!prefix_matches("", "ls"));
        assert!(!prefix_matches("ls", ""));

        // Non-plain granted commands can only be matched exactly, never extended.
        assert!(prefix_matches("echo $(x)", "echo $(x)"));
        assert!(!prefix_matches("echo $(x)", "echo $(x) more"));
        assert!(!prefix_matches("echo hi; ls", "echo hi; ls extra"));
    }

    #[test]
    fn exec_grants_are_dimensioned_by_shell_and_escalation() {
        let mut store = SessionApprovalStore::default();
        store.grant(
            "exec_command",
            "exec",
            &serde_json::json!({ "cmd": "cargo test", "shell": "bash" }),
        );
        assert!(store.matches_exec(&serde_json::json!({ "cmd": "cargo test --lib", "shell": "bash" })));
        assert!(
            !store.matches_exec(
                &serde_json::json!({ "cmd": "cargo test --lib", "shell": "bash", "escalate_reason": "need host network" })
            ),
            "a non-escalated grant must not cover the escalated dimension"
        );
        assert!(
            !store.matches_exec(&serde_json::json!({ "cmd": "cargo test", "shell": "pwsh" })),
            "same text under another shell dialect is a different grant"
        );
        assert!(!store.matches_exec(&serde_json::json!({ "cmd": "cargo build", "shell": "bash" })));
    }

    #[test]
    fn net_and_non_exec_categories_never_record_session_grants() {
        let mut store = SessionApprovalStore::default();
        store.grant("web_fetch", "net", &serde_json::json!({ "url": "https://example.com" }));
        store.grant("write", "write", &serde_json::json!({ "path": "/tmp/qaqh-probe" }));
        store.grant("write_stdin", "exec", &serde_json::json!({ "chars": "ls\n" }));
        assert!(store.exec_grants.is_empty());
        assert!(store.write_grants.is_empty());
        assert!(store.allowed_mcp_servers.is_empty());
        assert!(!store.matches_exec(&serde_json::json!({ "cmd": "ls" })));
        assert!(!store.covers_write_targets(&[PathBuf::from("/tmp/qaqh-probe")]));
    }

    #[test]
    fn write_targets_require_every_resource_to_be_a_granted_concrete_path() {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("ws");
        let a_dir = temp.path().join("outside-a");
        let b_dir = temp.path().join("outside-b");
        for dir in [&ws, &a_dir, &b_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let a = a_dir.join("a.md");
        let b = b_dir.join("b.md");
        let c = b_dir.join("c.md");
        let mut store = SessionApprovalStore::default();
        store.grant_write_paths(
            &[
                a.to_string_lossy().into_owned(),
                b.to_string_lossy().into_owned(),
                "   ".to_string(),
            ],
            &ws,
        );
        assert!(store.covers_write_targets(&[a.clone()]));
        assert!(store.covers_write_targets(&[a.clone(), b.clone()]));
        assert!(!store.covers_write_targets(&[a.clone(), c.clone()]));
        assert!(!store.covers_write_targets(&[]));
        assert!(!store.covers_write_targets(&[a_dir.clone()]), "directories do not expand to subtrees");
        assert!(!store.covers_write_targets(&[c]));
    }

    #[test]
    fn approved_exec_sandbox_spec_never_opens_network_for_non_escalated_calls() {
        let base = qaqh_tools::workspace::tool_api::SandboxSpec::workspace_write(PathBuf::from(
            "C:/qaqh-session-grant-probe-ws",
        ));
        assert_eq!(base.network, NetworkPolicy::Deny);
        let plain = serde_json::json!({ "cmd": "cargo test" });
        let escalated = serde_json::json!({ "cmd": "cargo test", "escalate_reason": "need host network" });

        for approved in [true, false] {
            let kept = approved_exec_sandbox_spec(&base, "exec_command", &plain, approved);
            assert_eq!(kept, base, "non-escalated approval must leave the whole spec untouched");
            assert_eq!(kept.network, NetworkPolicy::Deny);
        }
        let disabled = approved_exec_sandbox_spec(&base, "exec_command", &escalated, true);
        assert_eq!(
            disabled,
            qaqh_tools::workspace::tool_api::SandboxSpec::disabled(),
            "escalated approval keeps the existing disabled() semantics for this call"
        );
        assert!(!disabled.enabled);
        assert_eq!(disabled.network, NetworkPolicy::Allow);
        assert_eq!(
            approved_exec_sandbox_spec(&base, "exec_command", &escalated, false),
            base,
            "without an approval the spec is never weakened"
        );
        assert_eq!(
            approved_exec_sandbox_spec(&base, "write", &escalated, true),
            base,
            "only exec_command can ever switch to the disabled spec"
        );
    }

    #[test]
    fn approved_write_sandbox_spec_handles_parent_of_workspace_new_subdirs_and_denies_protected_targets() {
        let temp = tempfile::tempdir().unwrap();
        let parent = qaqh_tools::workspace::resolve_target_path(temp.path().to_path_buf());
        let ws = parent.join("QAQHarness");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::create_dir_all(ws.join(".qaqh")).unwrap();
        let base = qaqh_tools::workspace::tool_api::SandboxSpec::workspace_write(ws.clone());

        // Regression: writing ../test.md (parent is workspace ancestor) must mount parent
        // for this single call while overlaying workspace .git and .qaqh read-only.
        let sibling_file = parent.join("test.md");
        let (spec, widened) = approved_write_sandbox_spec(
            &base,
            "write",
            ToolCategory::Write,
            std::slice::from_ref(&sibling_file),
            &ws,
            true,
        )
        .expect("ordinary file under workspace ancestor should be allowed for single write");
        assert!(widened);
        assert!(spec.writable_roots.contains(&parent));
        assert!(spec.deny_write_paths.contains(&ws.join(".git")));
        assert!(spec.deny_write_paths.contains(&ws.join(".qaqh")));

        // New nonexistent nested dir falls back to nearest existing non-root ancestor.
        let other = parent.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let nested_new = other.join("a").join("b").join("new.md");
        let (nested_spec, nested_widened) = approved_write_sandbox_spec(
            &base,
            "write",
            ToolCategory::Write,
            &[nested_new],
            &ws,
            true,
        )
        .expect("new nested external directory should mount nearest existing parent");
        assert!(nested_widened);
        assert!(nested_spec.writable_roots.contains(&other));

        // Protected target itself must fail closed.
        assert!(
            approved_write_sandbox_spec(
                &base,
                "write",
                ToolCategory::Write,
                &[ws.join(".git").join("config")],
                &ws,
                true,
            )
            .is_ok(),
            "inside-workspace targets stay handled by existing workspace mount (not widened)"
        );
        let home = qaqh_config_schema::platform::home_dir();
        if home.is_absolute() {
            assert!(
                approved_write_sandbox_spec(
                    &base,
                    "write",
                    ToolCategory::Write,
                    &[home.join(".ssh").join("config")],
                    &ws,
                    true,
                )
                .is_err(),
                "sensitive home target must fail closed"
            );
        }
        assert!(
            approved_write_sandbox_spec(
                &base,
                "write",
                ToolCategory::Write,
                &[PathBuf::from("/test.md")],
                &ws,
                true,
            )
            .is_err(),
            "direct child of filesystem root must fail closed (never mount /)"
        );
        let (not_approved, w) = approved_write_sandbox_spec(
            &base,
            "write",
            ToolCategory::Write,
            &[sibling_file],
            &ws,
            false,
        )
        .unwrap();
        assert!(!w);
        assert_eq!(not_approved, base);
    }

    fn answer(scope: PermissionGrantScope) -> PermissionAnswer {
        PermissionAnswer {
            approved: true,
            trust_folder: scope == PermissionGrantScope::Persistent,
            scope,
        }
    }

    #[test]
    fn grant_key_defaults_to_the_shell_the_exec_layer_actually_uses() {
        let detected = qaqh_tools::process::exec::shell::default_shell_name();
        let mut store = SessionApprovalStore::default();
        store.grant(
            "exec_command",
            "exec",
            &serde_json::json!({ "cmd": "cargo test" }),
        );
        assert!(
            store.matches_exec(&serde_json::json!({ "cmd": "cargo test", "shell": detected })),
            "an unset shell must be keyed by the exec layer default ({detected}), not the platform default"
        );
    }

    #[test]
    fn effective_answer_never_widens_and_drops_unoffered_scopes() {
        let once_only = GrantOffer::default();
        let exec = GrantOffer {
            session: Some(SessionGrantTarget::ExecCommand),
            trusted_dirs: Vec::new(),
        };
        let folder = GrantOffer {
            session: Some(SessionGrantTarget::WritePaths),
            trusted_dirs: vec![PathBuf::from("/tmp/qaqh-outside")],
        };

        for offer in [&once_only, &exec, &folder] {
            let kept = effective_answer(offer, answer(PermissionGrantScope::Once));
            assert_eq!(
                (kept.scope, kept.trust_folder),
                (PermissionGrantScope::Once, false)
            );
        }
        let narrowed = effective_answer(&once_only, answer(PermissionGrantScope::Persistent));
        assert_eq!(
            (narrowed.scope, narrowed.trust_folder),
            (PermissionGrantScope::Once, false),
            "a card that offered nothing to remember must not remember anything"
        );
        let session_only = effective_answer(&exec, answer(PermissionGrantScope::Persistent));
        assert_eq!(session_only.scope, PermissionGrantScope::Session);
        assert!(
            !session_only.trust_folder,
            "trust_folder follows the effective scope, not the requested one"
        );
        let kept = effective_answer(&folder, answer(PermissionGrantScope::Persistent));
        assert_eq!(
            (kept.scope, kept.trust_folder),
            (PermissionGrantScope::Persistent, true)
        );
        let rejected = effective_answer(
            &folder,
            PermissionAnswer {
                approved: false,
                trust_folder: true,
                scope: PermissionGrantScope::Persistent,
            },
        );
        assert!(!rejected.approved && !rejected.trust_folder);
    }
}
