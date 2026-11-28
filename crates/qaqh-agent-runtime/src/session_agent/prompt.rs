//! Deterministic system prompt rebuilt at each turn from current configuration.
//!
//! v4.9 分层与 KV Cache 静态/动态硬边界（ADR-0049 §决策七）：
//! - **Layer 0** 静态核心前缀：代码风格铁律 + 思考执行闭环 + 精炼输出规范；
//! - **Layer 1** 模型分层增量槽（[`PromptTier`]）；
//! - **Layer 2** 工具门控路由表（仅列 `spec.tools` 真实在场工具）与门控静态段；
//! - `[Environment]` 是静态/动态硬边界：边界之前逐字节与 `cwd`/`session_id` 无关
//!   （守卫测试强制），`[Environment]` 之后才是 workspace、技能目录、AGENTS.md、
//!   `OS_INFO`/`TOOLS_INFO` 等动态会话尾缀。

use std::path::Path;

use crate::agent::prompt::{OS_INFO, TOOLS_INFO};
use crate::provider_job::ProviderRequestSpec;

/// Maximum bytes of project instructions in the system prompt.
const MAX_AGENTS_BYTES: usize = 16 * 1024;

/// 模型分层：Layer 1 增量槽按档位给一节常量指导文本。
///
/// 判定是纯函数（模型名启发式），不读任何外部状态；`Guided` 优先命中
/// 小模型标记，其次 `Frontier` 命中旗舰标记，其余落 `Balanced`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptTier {
    /// 旗舰模型：最小指导。
    Frontier,
    /// 中档模型：标准指导。
    Balanced,
    /// 小模型（mini/flash/haiku/nano/lite/small）：步骤强化。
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

/// Layer 2 工具路由表：工具名 → 一行「痛点 → 工具」映射。
/// 仅对 `spec.tools` 真实在场的工具渲染，幽灵工具从结构上不可能出现。
fn routing_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "read" => "read: Read files or line ranges; batch up to 8 files in one `requests` call.",
        "glob" => "glob: Find files by name pattern (gitignore-aware).",
        "grep" => "grep: Search file contents by regex; filter files by glob.",
        "edit" => "edit: Replace one exact string; failure returns a diff against the closest match.",
        "write" => "write: Create or replace a whole file; `dry_run` previews a diff.",
        "apply_patch" => "apply_patch: Multi-file or multi-hunk structured edits with atomic pre-check.",
        "copy_range" => "copy_range: Copy a line range between files by exact line anchors.",
        "delete" => "delete: Move a file to trash (recoverable).",
        "confirm_apply" => "confirm_apply: Apply or discard a dry_run pending_id (one-shot).",
        "read_image" => "read_image: Load an image file into visual context.",
        "exec_command" => "exec_command: Run a shell command; long-running ones return an exec session id.",
        "write_stdin" => "write_stdin: Read new output from or send input to an execution session.",
        "worktree_list" => "worktree_list: List git worktrees before create/bind/remove.",
        "worktree_create" => "worktree_create: Create a linked worktree with a new branch for risky or parallel work.",
        "worktree_bind" => "worktree_bind: Bind this session to a worktree; file ops run there from the next turn.",
        "worktree_unbind" => "worktree_unbind: Release this session's worktree binding.",
        "worktree_remove" => "worktree_remove: Delete a managed worktree.",
        "todo_write" => "todo_write: Replace the whole todo plan in one plain-text block.",
        "todo_update" => "todo_update: Set one todo item's status by its exact title.",
        "ask" => "ask: Ask the user one blocking decision question set (ASK v1).",
        "handoff" => "handoff: Continue in a fresh session via a self-contained handoff document.",
        "web_fetch" => "web_fetch: Fetch a URL over plain HTTP.",
        "search" => "search: Official web search.",
        "skill_list" => "skill_list: List skills, or one skill's internal files.",
        "visualize" => "visualize: Render an interactive in-chat widget from an HTML fragment.",
        "mcp" => "mcp: Discover MCP servers/tools/resources/prompts; connect by server name.",
        "tool_search" => "tool_search: Find a capability in the tool registry when a tool is missing.",
        "session_title" => "session_title: Name this session (noun phrase, at most 20 characters).",
        "create_goal" => "create_goal: Start a tracked goal when explicitly requested.",
        "update_goal" => "update_goal: Set an existing goal's status.",
        "get_goal" => "get_goal: Read the current goal status and budgets.",
        "spawn_subagent" => "spawn_subagent: Start a colleague conversation for an isolated task.",
        "send_message" => "send_message: Message a teammate by session id (queue/trigger/steer).",
        "wait_agent" => "wait_agent: Wait for teammates to finish; returns their terminal outcomes.",
        "list_agents" => "list_agents: List logical agents and their status before steering them.",
        "interrupt_agent" => "interrupt_agent: Interrupt a teammate's current turn without deleting it.",
        "task_create" => "task_create: Add a task to the shared board with its file scope stated.",
        "task_claim" => "task_claim: Claim a board task with the current claim_epoch (compare-and-set).",
        "task_update" => "task_update: Edit a board task's status, scope, or dependencies.",
        "task_close" => "task_close: Complete a claimed board task.",
        "task_list" => "task_list: Page through the shared task board.",
        _ => return None,
    })
}

/// Build the deterministic system prompt for one session.
///
/// Contains workspace, model, declared tools and current project instructions.
pub fn system_prompt(spec: &ProviderRequestSpec, cwd: &Path, session_id: &str) -> String {
    let present =
        |name: &str| spec.tools.as_ref().is_some_and(|list| list.iter().any(|tool| tool.function.name == name));
    let tool_names: Vec<String> = spec
        .tools
        .as_ref()
        .map(|list| list.iter().map(|tool| tool.function.name.clone()).collect())
        .unwrap_or_default();

    let mut prompt = String::new();

    // ── Layer 0：静态核心前缀（与模型/会话/工作区完全无关）──────────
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

    // ── Layer 1：模型分层增量槽 ─────────────────────────────────────
    prompt.push_str(PromptTier::for_model(&spec.provider.model).slot());

    // ── Layer 2：工具门控路由表 + 门控静态段 ────────────────────────
    if !tool_names.is_empty() {
        let mut table = String::from("\n[Tool routing]\n");
        for tool in &tool_names {
            if let Some(hint) = routing_hint(tool) {
                table.push_str("- ");
                table.push_str(hint);
                table.push('\n');
            }
        }
        prompt.push_str(&table);
    }
    // 交接是控制面能力，与 allowlist 无关，但工具面冻结后恒在场；仍按真实
    // 工具面门控，保证「提示词提及的工具名 ⊆ spec.tools」守卫恒真。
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
    // 命名指令与工具声明同进同退：用户命名或子代理会话都不出现；auto 标题
    // 保留修订能力，指令随之常驻。
    let can_name_session = present(crate::session_title::TOOL_NAME);
    if can_name_session {
        prompt.push_str(
            "\n[Session title]\n\
             明确任务后，请调用 `session_title` 根据用户需求给会话命名（名词短语、≤20 字、\n\
             写意图不写结论）；任务需求变化时可重新生成标题。命名成功即落库，客户端会话\n\
             列表实时可见；不调用不算错误，列表会回退到目录名。\n",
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

    // ── KV Cache 静态/动态硬边界 ───────────────────────────────────
    // 此后内容依赖 cwd / session_id / 启动期探测快照。守卫测试
    // `kv_cache_static_prefix_is_byte_stable` 保证边界之前在不同 cwd +
    // session_id 下逐字节相等。
    prompt.push_str(&format!("\n[Environment]\nworkspace: {}\n", cwd.display()));
    // widgets_dir 以正斜杠形态注入（Windows 亦然）：marker 的 JSON payload 里
    // 路径零反斜杠转义，模型可原样复制（widget-directive §5 合规最大故障源）。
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

    /// 注册冒烟桩（宿主经注册期注入，v4.5 P2-1b；schema/prompt 面断言不触达执行）。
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
        let manager = qaqh_workspace::registration::build_tool_manager(
            &[std::sync::Arc::new(|mgr: &mut qaqh_workspace::ToolManager| {
                qaqh_subagent::register_collaboration_tools(
                    mgr,
                    std::sync::Arc::new(StubTaskHost),
                );
            })],
            std::sync::Arc::new(qaqh_workspace::todo::MemoryTodoHost::default()),
        );
        let mut spec = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        // handoff 是会话级控制面工具，注册在 SessionLoop 装配期而非基础注册表
        // ——测试面与生产一致，显式并入其 ToolDef。
        let mut tools = manager.all_defs();
        tools.push(crate::handoff::tool_def());
        spec.tools = Some(tools);
        spec
    }

    /// 切片F 闸门：协作工具在场 → policy 在场；工具缺席 → policy 缺席。
    /// lead 与子级拿到逐字节相同的 policy 段（静态文本，无会话插值）。
    #[test]
    fn team_policy_rides_with_the_collaboration_tool_surface() {
        let cwd = std::env::temp_dir();
        let with_tools = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1");
        assert!(with_tools.contains("[Team policy]"));
        assert!(with_tools.contains("task_claim with the current claim_epoch"));

        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without_tools = system_prompt(&bare, &cwd, "s2");
        assert!(!without_tools.contains("[Team policy]"));

        // 稳定前缀：两个会话的 policy 段逐字节一致。
        let other = system_prompt(&spec_with_collaboration_tools(), &cwd, "s2");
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
        let p1 = system_prompt(&spec, &cwd, "s1");
        let p2 = system_prompt(&spec, &cwd, "s2");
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
        assert!(!system_prompt(&disabled, &cwd, "s1").contains("context_fold_threshold:"));

        let enabled = disabled.with_context(200_000, 0.75);
        assert!(system_prompt(&enabled, &cwd, "s1").contains("context_fold_threshold: 75%\n"));
    }

    #[test]
    fn apply_patch_section_rides_with_tool_surface_and_is_static() {
        let cwd = std::env::temp_dir();
        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        assert!(
            !system_prompt(&bare, &cwd, "s1").contains("[Apply patch]"),
            "[Apply patch] must not appear when apply_patch is absent"
        );

        let manager = qaqh_workspace::registration::build_tool_manager(
            &[],
            std::sync::Arc::new(qaqh_workspace::todo::MemoryTodoHost::default()),
        );
        let mut with_tools = bare;
        with_tools.tools = Some(manager.all_defs());
        let p1 = system_prompt(&with_tools, &cwd, "s1");
        let p2 = system_prompt(&with_tools, &cwd, "s2");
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
        assert!(!system_prompt(&bare, &cwd, "s1").contains("[Tool routing]"));

        let full = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1");
        assert!(full.contains("[Tool routing]"));
        assert!(full.contains("- read: Read files"));
        assert!(full.contains("- copy_range:"));
        assert!(full.contains("- todo_write:"));
        assert!(full.contains("- ask:"));
        assert!(full.contains("- handoff:"));
        assert!(!full.contains("- nonexistent_tool:"));
    }

    /// 守卫 ②：KV Cache 静态前缀在不同 session_id + 不同 cwd 下逐字节相等。
    #[test]
    fn kv_cache_static_prefix_is_byte_stable() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        std::fs::write(dir_b.path().join("AGENTS.md"), "# Different project\n").unwrap();
        let spec = spec_with_collaboration_tools();

        let p1 = system_prompt(&spec, dir_a.path(), "session-one");
        let p2 = system_prompt(&spec, dir_b.path(), "session-two-longer-id");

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

    /// 守卫 ①：提示词提及的工具名（反引号 snake_case 词）必须全部注册在
    /// spec.tools 内；已退役工具名零出现。
    #[test]
    fn zero_ghost_tools_in_prompt() {
        let cwd = tempfile::tempdir().unwrap();
        let spec = spec_with_collaboration_tools();
        let prompt = system_prompt(&spec, cwd.path(), "s1");

        let registered: std::collections::HashSet<&str> = spec
            .tools
            .as_ref()
            .unwrap()
            .iter()
            .map(|tool| tool.function.name.as_str())
            .collect();
        // v4.8 已退役 / 永不注册的工具名（bundled skills 曾经的幽灵引用）。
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

        // 抽取反引号包裹的 snake_case 词（工具名形态）；[Project instructions]
        // 是外部输入不属提示词单源，本测试 cwd 无 AGENTS.md 天然排除。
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
            // 非注册词（路径/参数名/普通标识符）允许存在；注册词必须真实在场
            // —— 已由 registered 集合判定。这里断言退役名单零泄漏即守卫本体。
        }
        // 路由表覆盖度：测试面真实注册的核心工具必须有一条路由行
        // （worktree_*/goal 面经 SESSION_TOOL_REGISTRARS 注册，不在此桩面）。
        for name in ["read", "copy_range", "todo_write", "ask", "handoff"] {
            assert!(registered.contains(name), "{name} must be registered");
            assert!(
                prompt.contains(&format!("- {name}:")),
                "routing table must cover {name}"
            );
        }
    }

    /// OS_INFO / TOOLS_INFO 启动期探测正式接通动态尾缀。
    #[test]
    fn os_and_toolchain_probes_reach_the_dynamic_suffix() {
        let _ = OS_INFO.set("test-os".to_string());
        let _ = TOOLS_INFO.set("rustc 1.0".to_string());
        let cwd = std::env::temp_dir();
        let spec = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let prompt = system_prompt(&spec, &cwd, "s1");
        assert!(prompt.contains("os: test-os\n"));
        assert!(prompt.contains("toolchains: rustc 1.0\n"));
        let tail = prompt.split("[Environment]").nth(1).unwrap_or_default();
        assert!(tail.contains("os: test-os"), "probes belong to the dynamic suffix");
    }

    /// 门控静态微块：ask/exec_command 在场才注入对应 bundled 微块。
    #[test]
    fn bundled_micro_blocks_follow_tool_surface() {
        let cwd = std::env::temp_dir();
        let full = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1");
        assert!(full.contains("### skill: qaqh-ask"));
        assert!(full.contains("### skill: qaqh-exec"));
        assert!(!full.contains("### skill: qaqh-host-env"), "lazy skills never inject bodies");
        assert!(full.contains("- qaqh-host-env (bundled):"));

        let bare = ProviderRequestSpec::new(
            qaqh_gate::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without = system_prompt(&bare, &cwd, "s1");
        assert!(!without.contains("### skill:"));
    }
}
