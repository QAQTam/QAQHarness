#![cfg_attr(not(test), forbid(unsafe_code))]

use std::path::Path;

use crate::agent::prompt::{OS_INFO, TOOLS_INFO};
use crate::provider_job::ProviderRequestSpec;

const MAX_AGENTS_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptTier {

    Frontier,

    Balanced,

    Guided,
}

impl PromptTier {
    pub fn for_model(model: &str) -> Self {
        let model = model.to_ascii_lowercase();
        const SMALL_MARKERS: [&str; 8] = [
            "mini", "flash", "haiku", "nano", "lite", "-small", "small-", "4b",
        ];
        if SMALL_MARKERS.iter().any(|marker| model.contains(marker)) {
            return Self::Guided;
        }
        const FRONTIER_MARKERS: [&str; 7] = [
            "opus", "gpt-5", "gpt-4", "gemini-2", "claude-3", "deepseek-r1", "-o3",
        ];
        if FRONTIER_MARKERS.iter().any(|marker| model.contains(marker)) {
            return Self::Frontier;
        }
        Self::Balanced
    }

    fn slot(self) -> &'static str {
        match self {
            Self::Frontier => {
                "\n[Tier]\n\
                 You are a frontier model: act directly on the plan, keep prose minimal, \
                 skip ceremony.\n"
            }
            Self::Balanced => {
                "\n[Tier]\n\
                 Balance speed and rigor: plan multi-step work before acting, verify each \
                 step, keep prose concise.\n"
            }
            Self::Guided => {
                "\n[Tier]\n\
                 You are a smaller model: work strictly step by step — (1) restate the \
                 goal; (2) inspect current state before changing it; (3) make one small \
                 change; (4) verify with a command or test; (5) report evidence. Never \
                 batch unverified changes; prefer explicit full tool arguments over \
                 guesses.\n"
            }
        }
    }
}

const CONTROL_PLANE_HINTS: [(&str, &str); 2] = [
    (
        "handoff",
        "handoff: Continue in a fresh session via a self-contained handoff document.",
    ),
    (
        "set_title",
        "set_title: Name this session (single-line noun phrase, at most 20 characters).",
    ),
];

pub fn system_prompt(
    spec: &ProviderRequestSpec,
    cwd: &Path,
    session_id: &str,
    routing: &[(String, String)],
) -> String {
    let present =
        |name: &str| spec.tools.as_ref().is_some_and(|list| list.iter().any(|tool| tool.function.name == name));
    let tool_names: Vec<String> = spec
        .tools
        .as_ref()
        .map(|list| list.iter().map(|tool| tool.function.name.clone()).collect())
        .unwrap_or_default();

    let mut prompt = String::new();

    prompt.push_str(
        "You are QAQ, an autonomous coding agent operating on the user's workspace.\n\
         Work through the available tools. Prefer small, verifiable steps; report \
         what you actually observed and never claim work you did not perform.\n",
    );
    prompt.push_str(
        "\n[Output formatting]\n\
         When referencing files or URLs in your reply, use standard Markdown links:\n\
         - Workspace files: `[basename](relative/path)` or `[basename](relative/path#L10-L20)` using forward slashes.\n\
         - Files outside the workspace: `[basename](file:///absolute/path)` (forward slashes).\n\
         - Web pages / repositories: standard Markdown link or bare `https://...` URL.\n",
    );
    prompt.push_str(
        "\n[Output discipline]\n\
         Reply concisely in English unless the user writes in another language.\n\
         No filler narration between tool calls; surface only decisions and results.\n",
    );
    prompt.push_str(
        "\n[Code style]\n\
         1. Match the surrounding code: comment density, naming, and idiom.\n\
         2. Fail closed: a broken feature is a bug to fix — never swallow errors \
         (`.ok()`, silent fallbacks) to fake success.\n\
         3. No compatibility shims for retired generations; delete old code in the \
         same change that retires it.\n\
         4. State unverified paths honestly; never claim work you did not verify.\n",
    );
    prompt.push_str(
        "\n[Working loop]\n\
         1. Understand the goal; inspect current state (read before write).\n\
         2. Plan multi-step work as an explicit todo list and keep it current.\n\
         3. Make the smallest change that completes one step.\n\
         4. Verify each change with a test or build; capture the evidence.\n\
         5. Report what changed, what was verified, and what remains uncertain.\n",
    );

    prompt.push_str(PromptTier::for_model(&spec.provider.model).slot());

    if !tool_names.is_empty() {
        let mut table = String::from("\n[Tool routing]\n");
        let entries = routing
            .iter()
            .map(|(name, hint)| (name.as_str(), hint.as_str()))
            .chain(CONTROL_PLANE_HINTS);
        for (name, hint) in entries {
            if tool_names.iter().any(|tool| tool == name) {
                table.push_str("- ");
                table.push_str(hint);
                table.push('\n');
            }
        }
        prompt.push_str(&table);
    }

    if present("handoff") {
        prompt.push_str(
            "\n[Context handoff]\n\
             工具结果尾部可能带 `[#ctx 61% · 98k/160k]`，那是 provider 实测回传的实时占用。\n\
             占用接近上限、或你判断历史已不易自持时，**必须**调用 `handoff` 写交接文档：它会终止\n\
             本会话，并由客户端拿这份文档开新会话继续推进。\n\
             口头总结不算交接（新会话读不到它）；不要拖到请求被拒才动。\n",
        );
    }
    let has_team_tools = present("task_create");
    if has_team_tools {
        prompt.push_str(
            "\n[Team policy]\n\
             Colleagues are conversations you start with spawn_subagent; address them by \
             session id (send_message, wait_agent, interrupt_agent). Split write work into \
             disjoint scopes; record each task's expected file scope in its title or \
             acceptance criteria, and use task dependencies (task_update add_dependency) \
             when work must be ordered. Write-scope overlap is advisory, not a lock. \
             Shared-task workflow is task_list, task_claim with the current claim_epoch \
             (compare-and-set: a stale claim fails, re-read and retry), perform the work, \
             then task_close complete. Task readiness never starts an owner. Task changes \
             never notify anyone: when a teammate must act on a task, send them a message; \
             completion answers arrive automatically when their turn ends. The root agent \
             must wait_agent for required teammates (by session id) before giving the \
             final answer.\n",
        );
    }

    let can_name_session = present(crate::session_title::TOOL_NAME);
    if can_name_session {
        prompt.push_str(
            "\n[Session title]\n\
             明确任务后，请调用 `set_title` 根据用户需求给会话命名（单行名词短语、≤20 字、\n\
             无换行、写意图不写结论）；任务需求变化时可重新生成标题。命名成功即落库，客户端\n\
             会话列表实时可见；不调用不算错误，列表会回退到目录名。\n",
        );
    }
    if present("apply_patch") {
        prompt.push_str(
            "\n[Apply patch]\n\
             Use `apply_patch` for multi-file or multi-hunk structured edits (`edit` stays better for single targeted replacements).\n\
             Format: wrap the whole patch in `*** Begin Patch` ... `*** End Patch`; headers are `*** Update File: <path>` (optional `*** Move to: <new_path>`), `*** Add File: <path>`, and `*** Delete File: <path>`. Inside updates, use bare `@@` or `@@ <exact context line>` (never unified-diff `@@ -1,2 +1,2 @@` or `diff --git`), prefix lines with ` ` / `+` / `-`, and add `*** End of File` only when matching EOF.\n\
             Rules: (1) Relative paths resolve from the workspace root; pre-check is atomic (zero partial writes on failure). (2) `*** Add File:` refuses existing targets (use `*** Update File:` or `write`); duplicate/alias file headers or Delete+Add on the same path are rejected. (3) Context-only `*** Update File:` hunks with no `+`/`-` changes (unless `*** Move to:`) are rejected. (4) First matching context wins; copy leading indentation and Unicode characters verbatim (tier-4 fallback only normalises typographic dashes/quotes/special spaces, not NFC/NFD or fullwidth). (5) `dry_run: true` returns `pending_id` for `confirm_apply`. (6) `*** Delete File:` targeting paths outside the workspace is blocked.\n",
        );
    }
    let bundled = qaqh_skills::static_bundled_section(&tool_names);
    if !bundled.is_empty() {
        prompt.push('\n');
        prompt.push_str(&bundled);
    }

    prompt.push_str(&format!("\n[Environment]\nworkspace: {}\n", cwd.display()));

    prompt.push_str(&format!(
        "widgets_dir: {}\n",
        cwd.join(".qaqh")
            .join("widgets")
            .join(session_id)
            .to_string_lossy()
            .replace('\\', "/")
    ));
    prompt.push_str(&format!("model: {}\n", spec.provider.model));
    if let Some(threshold_pct) = crate::handoff::threshold_pct(spec.auto_compact_threshold) {
        prompt.push_str(&format!("context_fold_threshold: {threshold_pct}%\n"));
    }
    if !tool_names.is_empty() {
        prompt.push_str(&format!("tools: {}\n", tool_names.join(", ")));
    }
    if let Some(os) = OS_INFO.get() {
        prompt.push_str(&format!("os: {os}\n"));
    }
    if let Some(toolchains) = TOOLS_INFO.get() {
        prompt.push_str(&format!("toolchains: {toolchains}\n"));
    }
    prompt.push_str(&qaqh_skills::dynamic_skills_section(cwd, &tool_names));
    if let Some(agents) = read_agents_instructions(cwd) {
        prompt.push_str("\n[Project instructions]\n");
        prompt.push_str(&agents);
        prompt.push('\n');
    }
    prompt
}

fn read_agents_instructions(cwd: &Path) -> Option<String> {
    let path = cwd.join("AGENTS.md");
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let end = bytes.len().min(MAX_AGENTS_BYTES);
    let mut end = end;
    while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    String::from_utf8(bytes[..end].to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubTaskHost;
    impl qaqh_subagent::TaskBoardHost for StubTaskHost {
        fn task_create(
            &self,
            _r: qaqh_subagent::TaskCreateRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".to_string())
        }
        fn task_claim(
            &self,
            _r: qaqh_subagent::TaskClaimRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".to_string())
        }
        fn task_update(
            &self,
            _r: qaqh_subagent::TaskUpdateRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".to_string())
        }
        fn task_close(
            &self,
            _r: qaqh_subagent::TaskCloseRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".to_string())
        }
        fn task_list(
            &self,
            _r: qaqh_subagent::TaskListRequest<'_>,
        ) -> Result<qaqh_subagent::TaskListPage, String> {
            Err("stub".to_string())
        }
    }

    fn spec_with_collaboration_tools() -> ProviderRequestSpec {

        let surface = qaqh_tools::workspace::registration::build_session_tool_surface(
            std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            qaqh_subagent::v2::collaboration_v2_tools(std::sync::Arc::new(StubTaskHost)),
        );
        let manager = surface.manager;
        let mut spec = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );

        let mut tools = {
            let manager = manager
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            manager.all_defs()
        };
        tools.push(crate::handoff::tool_def());
        spec.tools = Some(tools);
        spec
    }

    #[test]
    fn team_policy_rides_with_the_collaboration_tool_surface() {
        let cwd = std::env::temp_dir();
        let with_tools = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1", &[]);
        assert!(with_tools.contains("[Team policy]"));
        assert!(with_tools.contains("task_claim with the current claim_epoch"));

        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without_tools = system_prompt(&bare, &cwd, "s1", &[]);
        assert!(!without_tools.contains("[Team policy]"));

        let other = system_prompt(&spec_with_collaboration_tools(), &cwd, "s2", &[]);
        let extract = |prompt: &str| {
            prompt
                .split("[Team policy]")
                .nth(1)
                .and_then(|rest| rest.split("\n\n").next())
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(extract(&with_tools), extract(&other));
    }

    #[test]
    fn output_formatting_section_is_present_and_static() {
        let cwd = std::env::temp_dir();
        let spec = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let p1 = system_prompt(&spec, &cwd, "s1", &[]);
        let p2 = system_prompt(&spec, &cwd, "s1", &[]);
        assert!(p1.contains("[Output formatting]"));
        assert!(p1.contains("file:///absolute/path"));
        let extract = |prompt: &str| {
            prompt
                .split("[Output formatting]")
                .nth(1)
                .and_then(|rest| rest.split("\n\n").next())
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(extract(&p1), extract(&p2));
    }

    #[test]
    fn environment_section_reports_fold_threshold_only_when_enabled() {
        let cwd = std::env::temp_dir();
        let disabled = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        assert!(!system_prompt(&disabled, &cwd, "s1", &[]).contains("context_fold_threshold:"));

        let enabled = disabled.with_context(200_000, 0.75);
        assert!(system_prompt(&enabled, &cwd, "s1", &[]).contains("context_fold_threshold: 75%\n"));
    }

    #[test]
    fn apply_patch_section_rides_with_tool_surface_and_is_static() {
        let cwd = std::env::temp_dir();
        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        assert!(
            !system_prompt(&bare, &cwd, "s1", &[]).contains("[Apply patch]"),
            "[Apply patch] must not appear when apply_patch is absent"
        );

        let manager = qaqh_tools::workspace::registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let mut with_tools = bare;
        with_tools.tools = Some(
            manager
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .all_defs(),
        );
        let p1 = system_prompt(&with_tools, &cwd, "s1", &[]);
        let p2 = system_prompt(&with_tools, &cwd, "s1", &[]);
        assert!(p1.contains("[Apply patch]"));
        assert!(p1.contains("*** Move to:"));
        assert!(p1.contains("*** End of File"));
        let extract = |prompt: &str| {
            prompt
                .split("[Apply patch]")
                .nth(1)
                .and_then(|rest| rest.split("\n\n").next())
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(extract(&p1), extract(&p2));
    }

    #[test]
    fn prompt_tier_classification_is_deterministic() {
        assert_eq!(PromptTier::for_model("GLM-5.3-Flash"), PromptTier::Guided);
        assert_eq!(PromptTier::for_model("gpt-4.1-mini"), PromptTier::Guided);
        assert_eq!(PromptTier::for_model("claude-opus-4"), PromptTier::Frontier);
        assert_eq!(PromptTier::for_model("some-unknown-model"), PromptTier::Balanced);
    }

    #[test]
    fn tool_routing_table_lists_only_present_tools() {
        let cwd = std::env::temp_dir();
        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        assert!(!system_prompt(&bare, &cwd, "s1", &[]).contains("[Tool routing]"));

        let routing = sample_routing();
        let full = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1", &routing);
        assert!(full.contains("[Tool routing]"));
        assert!(full.contains("- read: Read files"));
        assert!(full.contains("- copy_range:"));
        assert!(full.contains("- todo_write:"));
        assert!(full.contains("- ask:"));
        assert!(full.contains("- handoff:"));
        assert!(!full.contains("- nonexistent_tool:"));
    }

    fn sample_routing() -> Vec<(String, String)> {
        [
            (
                "read",
                "read: Read files or line ranges; batch up to 8 files in one `requests` call.",
            ),
            (
                "copy_range",
                "copy_range: Copy a line range between files by exact line anchors.",
            ),
            (
                "todo_write",
                "todo_write: Replace the whole todo plan in one plain-text block.",
            ),
            ("ask", "ask: Ask the user one blocking decision question set (ASK v1)."),
        ]
        .into_iter()
        .map(|(name, hint)| (name.to_string(), hint.to_string()))
        .collect()
    }

    #[test]
    fn kv_cache_static_prefix_is_byte_stable() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        std::fs::write(dir_b.path().join("AGENTS.md"), "# Different project\n").unwrap();
        let spec = spec_with_collaboration_tools();

        let p1 = system_prompt(&spec, dir_a.path(), "session-one", &[]);
        let p2 = system_prompt(&spec, dir_b.path(), "session-two-longer-id", &[]);

        let boundary = "\n[Environment]\n";
        let prefix = |prompt: &str| {
            prompt
                .split_once(boundary)
                .map(|(head, _)| head.to_string())
                .expect("prompt must contain the [Environment] boundary")
        };
        assert_eq!(prefix(&p1), prefix(&p2), "static prefix must be byte-equal");
        assert!(p1.contains(boundary));
    }

    #[test]
    fn zero_ghost_tools_in_prompt() {
        let cwd = tempfile::tempdir().unwrap();
        let spec = spec_with_collaboration_tools();
        let prompt = system_prompt(&spec, cwd.path(), "s1", &sample_routing());

        let registered: std::collections::HashSet<&str> = spec
            .tools
            .as_ref()
            .unwrap()
            .iter()
            .map(|tool| tool.function.name.as_str())
            .collect();

        const RETIRED: [&str; 15] = [
            "skill_activate",
            "skill_resource",
            "skill_release",
            "exec",
            "process",
            "journal",
            "spy",
            "board_channel_create",
            "board_thread_create",
            "board_post",
            "board_subscribe",
            "board_list",
            "followup_task",
            "steer_agent",
            "interject_agent",
        ];

        let mut mentioned: Vec<&str> = Vec::new();
        for (index, segment) in prompt.split('`').enumerate() {
            if index % 2 == 1
                && !segment.is_empty()
                && segment.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            {
                mentioned.push(segment);
            }
        }
        for token in &mentioned {
            assert!(
                !RETIRED.contains(token),
                "retired tool '{token}' must not appear in the prompt"
            );
            if registered.contains(token) {
                continue;
            }

        }

        for name in ["read", "copy_range", "todo_write", "ask", "handoff"] {
            assert!(registered.contains(name), "{name} must be registered");
            assert!(
                prompt.contains(&format!("- {name}:")),
                "routing table must cover {name}"
            );
        }
    }

    #[test]
    fn os_and_toolchain_probes_reach_the_dynamic_suffix() {
        let _ = OS_INFO.set("test-os".to_string());
        let _ = TOOLS_INFO.set("rustc 1.0".to_string());
        let cwd = std::env::temp_dir();
        let spec = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let prompt = system_prompt(&spec, &cwd, "s1", &[]);
        assert!(prompt.contains("os: test-os\n"));
        assert!(prompt.contains("toolchains: rustc 1.0\n"));
        let tail = prompt.split("[Environment]").nth(1).unwrap_or_default();
        assert!(tail.contains("os: test-os"), "probes belong to the dynamic suffix");
    }

    #[test]
    fn bundled_micro_blocks_follow_tool_surface() {
        let cwd = std::env::temp_dir();
        let full = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1", &[]);
        assert!(full.contains("### skill: qaqh-ask"));
        assert!(full.contains("### skill: qaqh-exec"));
        assert!(!full.contains("### skill: qaqh-host-env"), "lazy skills never inject bodies");
        assert!(full.contains("- qaqh-host-env (bundled):"));

        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without = system_prompt(&bare, &cwd, "s1", &[]);
        assert!(!without.contains("### skill:"));
    }
}
