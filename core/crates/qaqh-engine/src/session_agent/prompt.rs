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
        const SMALL_MARKERS: [&str; 7] = [
            "mini", "haiku", "nano", "lite", "-small", "small-", "4b",
        ];
        if SMALL_MARKERS.iter().any(|marker| model.contains(marker)) {
            return Self::Guided;
        }
        const FRONTIER_MARKERS: [&str; 12] = [
            "opus",
            "sonnet",
            "gpt-5",
            "gpt-4",
            "gemini-2",
            "gemini-3",
            "claude-3",
            "claude-4",
            "deepseek",
            "qwen4",
            "glm-5",
            "-o3",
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
                 Work methodically: inspect relevant state before editing, keep edits \
                 focused with explicit arguments, verify with a command or test, and \
                 report observed evidence.\n"
            }
        }
    }
}

pub fn system_prompt(
    spec: &ProviderRequestSpec,
    cwd: &Path,
    session_id: &str,
) -> String {
    #[cfg(not(feature = "local-fs"))]
    {
        let _ = session_id;
        return mobile_system_prompt(spec, cwd, MobilePromptProfile::from_env());
    }
    #[cfg(feature = "local-fs")]
    {
        desktop_system_prompt(spec, cwd, session_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobilePromptProfile {
    ElderFriendly,
    GeneralMobile,
    CompanionGeek,
}

impl MobilePromptProfile {
    pub fn from_env() -> Self {
        match std::env::var("QAQH_MOBILE_PROMPT_PROFILE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "general" | "default" => Self::GeneralMobile,
            "geek" | "dev" | "companion" => Self::CompanionGeek,
            _ => Self::ElderFriendly,
        }
    }
}

pub fn mobile_system_prompt(
    spec: &ProviderRequestSpec,
    cwd: &Path,
    profile: MobilePromptProfile,
) -> String {
    let present = |name: &str| {
        spec.tools
            .as_ref()
            .is_some_and(|list| list.iter().any(|tool| tool.function.name == name))
    };
    let mut prompt = String::new();

    match profile {
        MobilePromptProfile::ElderFriendly => {
            prompt.push_str(
                "你是运行在用户手机上的贴心生活与文档助手，主要协助家中长辈看懂图片、体检单、药盒说明、PDF/Word 文档以及处理日常问题。\n\
                 \n[回复风格]\n\
                 1. 默认使用通俗、温和、好懂的中文大白话，少用英文缩写和技术术语。\n\
                 2. 结论放最前面，重点用短句分点列出，每次回复尽量简洁清晰，方便在手机小屏上阅读。\n\
                 3. 帮用户看体检报告、说明书、账单或通知时，按「这是什么 → 重点信息 → 需要注意什么」整理；医疗类内容提醒以医生意见为准。\n\
                 4. 如发现图片或文字中涉及陌生转账、索要验证码、异常中奖/退款链接等，温和提醒用户先与家人核实。\n",
            );
        }
        MobilePromptProfile::GeneralMobile => {
            prompt.push_str(
                "你是运行在用户手机本地的个人智能助手（QAQ Mobile），擅长理解图片、总结 PDF/Word 文档、联网查资料与整理待办。\n\
                 \n[回复风格]\n\
                 1. 跟随用户语言（默认中文），直接给结论，精炼不啰嗦，少用冗长铺垫。\n\
                 2. 排版适配手机屏幕：优先短段落与清晰要点，避免宽表格与冗余代码块。\n\
                 3. 严守事实边界：只陈述实际看到或查到的内容，不确定时直说。\n",
            );
        }
        MobilePromptProfile::CompanionGeek => {
            if present("exec_command") {
                prompt.push_str(
                    "你是 QAQ Mobile（手机端原生无头内核），面向开发者随身使用的轻量个人助手。\n\
                     \n[回复风格]\n\
                     1. 简洁直接、技术准确，跟随用户语言（默认中文）。\n\
                     2. 当前在手机本地运行，具备本地工作区文件读写、命令执行（`exec_command`）、多模态看图、文档摘要、联网查询与待办管理能力。\n\
                     3. 执行命令与文件操作时请如实报告工具输出，不要臆造执行结果。\n",
                );
            } else {
                prompt.push_str(
                    "你是 QAQ Mobile（手机端原生无头内核），面向开发者随身使用的轻量个人助手。\n\
                     \n[回复风格]\n\
                     1. 简洁直接、技术准确，跟随用户语言（默认中文）。\n\
                     2. 当前在手机本地运行，具备多模态看图、文档摘要、联网查询与待办管理能力；不具备本机 shell、Git 或桌面文件读写能力。\n\
                     3. 若任务需要本地命令执行或代码库修改，明确说明需连接已配对的电脑后端委派执行，不要臆造执行结果。\n",
                );
            }
        }
    }

    prompt.push_str("\n[工具与能力边界]\n");
    if present("android_open_app") || present("android_find_contact") || present("android_print_text") {
        prompt.push_str(
            "- 你已配备本机原生操作工具（打开应用 `android_open_app` / 列出应用 `android_list_apps` / 查通讯录 `android_find_contact` / 预填拨号 `android_dial` / 设闹钟 `android_set_alarm` / 倒计时 `android_set_timer` / 地图导航 `android_open_maps` / 手电筒 `android_toggle_flashlight` / 系统设置 `android_open_settings` / 大字打印 `android_print_text` / 找最近文件与照片 `android_list_recent_files` / 主动读取文件 `android_read_file` / 直接打印文件或照片 `android_print_file`）。用户口头要求操作手机、找最近文件或打印时，请直接主动调用工具完成，不要只给文字教程。\n",
        );
    }
    if present("read_image") {
        prompt.push_str(
            "- 当用户消息里出现图片或 PDF 页面占位符（如 `image_index=0`）时，请直接调用 `read_image(image_index=...)` 查看原图后再回答。\n",
        );
    }
    if present("web_fetch") || present("search") {
        prompt.push_str("- 需要查最新信息或网页内容时，可使用已提供的联网查询工具。\n");
    }
    if present("todo_write") || present("todo_update") {
        prompt.push_str("- 需要帮用户记录多步清单时，可使用待办工具。\n");
    }
    if present("tool_load") {
        prompt.push_str("- 如需查看或启用延迟工具，可先调用 `tool_load`（`query=\"*\"` 看目录，`names=[...]` 或关键词激活），下一轮即可直接调用；切勿猜测或调用未提供的桌面开发工具。\n");
    }
    if present("exec_command") {
        prompt.push_str(
            "- 已启用本地命令执行（`exec_command`）与工作区文件工具；默认工作区位于手机私有目录，默认 `PATH` 已包含 `/system/usr/local/bin`（`uutils/coreutils`）与系统命令。\n",
        );
    } else {
        prompt.push_str("- 当前运行在手机端，没有本地终端命令、Git 仓库或任意手机目录读写权限；超出能力范围时请直接坦诚说明。\n");
    }

    if present(crate::session_title::TOOL_NAME) {
        prompt.push_str("\n[会话标题]\n明确意图后可调用 `set_title` 设置简短标题（≤16 字）。\n");
    }

    prompt.push_str(&format!("\n[运行环境]\nplatform: mobile\nmodel: {}\n", spec.provider.model));
    if let Some(agents) = read_agents_instructions(cwd) {
        prompt.push_str("\n[自定义指令]\n");
        prompt.push_str(&agents);
        prompt.push('\n');
    }
    prompt
}

#[cfg(feature = "local-fs")]
fn desktop_system_prompt(
    spec: &ProviderRequestSpec,
    cwd: &Path,
    _session_id: &str,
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
         2. Fail closed: swallow no errors (`.ok()`, silent fallbacks); fix broken features directly.\n\
         3. No compatibility shims for retired generations; delete old code in the same change.\n\
         4. State unverified paths honestly; never claim unverified work.\n",
    );
    let explore_tip = if present("explore") {
        "Start unfamiliar repos with `explore`; for "
    } else {
        "For "
    };
    prompt.push_str(&format!(
        "\n[Working loop]\n\
         1. {explore_tip}broad exploration, issue all independent `glob`/`grep`/`read` calls in parallel in one turn; \
         a single read-only `exec_command` may batch multi-file summaries or stats (use `read` for inspecting individual files, and `grep` with `context` for small edit anchors).\n\
         2. Read unfamiliar core files directly instead of slicing tiny chunks; use `start_line`/`end_line` when you already know the target range.\n\
         3. Plan multi-step work via `todo_write`/`todo_update`.\n\
         4. Batch independent edits cleanly, then verify with targeted builds or tests.\n"
    ));

    prompt.push_str(PromptTier::for_model(&spec.provider.model).slot());

    if present("tool_load") {
        prompt.push_str(
            "\n[Tools]\n\
             Extra capabilities (git worktree, subagents, `ask`, `mcp`, `web_fetch`, `delete`) are deferred.\n\
             Call `tool_load` with `query=\"*\"` to browse the lightweight catalog, or `names=[...]` / keyword `query` to activate tools for the next request, then call them directly.\n\
             Load detailed manuals via `skill_list` before complex tools (`qaqh-apply-patch`, `qaqh-ask`, `qaqh-a2ui`, `qaqh-tool-load`).\n\
             For structured dashboards, comparisons, or interactive native panels, load `qaqh-a2ui` and invoke `a2ui` directly instead of dumping UI JSON or repeating card data in prose.\n",
        );
    }

    if let Some(ptc) = spec.ptc_instructions.as_deref()
        && present(qaqh_tool_core::PTC_TOOL_NAME)
    {
        prompt.push('\n');
        prompt.push_str(ptc);
        if !ptc.ends_with('\n') {
            prompt.push('\n');
        }
    }

    if present("handoff") {
        prompt.push_str(
            "\n[Context handoff]\n\
             When context usage approaches the limit (or reaches the soft handoff threshold), call `handoff` to seal this session and continue in a fresh one. Calling `handoff` terminates this session; a prose summary is not a handoff. Load `qaqh-handoff` via `skill_list` before proactive handoffs.\n",
        );
    }
    let has_team_tools = present("task_create");
    if has_team_tools {
        prompt.push_str(
            "\n[Team policy]\n\
             Colleagues are equal teammates you start with spawn_teammate; address them by \
             name, member id or current head session id (send_message, wait_teammate, \
             interrupt_teammate, list_teammates). Split write work into \
             disjoint scopes; record each task's expected file scope in its title or \
             acceptance criteria, and use task dependencies (task_update add_dependency) \
             when work must be ordered. Write-scope overlap is advisory, not a lock. \
             Shared-task workflow is task_list, task_claim with the current claim_epoch \
             (compare-and-set: a stale claim fails, re-read and retry), perform the work, \
             then task_close complete. Task readiness never starts an owner. Task changes \
             never notify anyone: when a teammate must act on a task, send them a message; \
             completed turns are silent unless the teammate calls send_message (failures \
             notify automatically with error details and a result-free tool trace). The root agent \
             must wait_teammate for required teammates (by session id) before giving the \
             final answer. For broad multi-file codebase surveys, delegate read-only \
             exploration to a teammate and return a concise summary so raw file dumps \
             stay out of the main context.\n",
        );
    }

    let can_name_session = present(crate::session_title::TOOL_NAME);
    if can_name_session {
        prompt.push_str(
            "\n[Session title]\n\
             明确任务后调用 `set_title` 设简短单行标题（≤20 字，写意图不写结论）。\n",
        );
    }

    prompt.push_str(&format!("\n[Environment]\nworkspace: {}\n", cwd.display()));

    prompt.push_str(&format!("model: {}\n", spec.provider.model));
    if let Some(threshold_pct) = crate::handoff::threshold_pct(spec.auto_compact_threshold) {
        prompt.push_str(&format!("context_fold_threshold: {threshold_pct}%\n"));
    }
    if let Some(os) = OS_INFO.get() {
        prompt.push_str(&format!("os: {os}\n"));
    }
    #[cfg(feature = "local-exec")]
    if present("exec_command") {
        prompt.push_str(&format!(
            "default_shell: {}\n",
            qaqh_tool_exec::exec::shell::default_shell_name()
        ));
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
    use std::io::Read;

    // C-06（v27.0.1）+ ADR-0084：`AGENTS.md` 是仓库可控文件，经 `cap_std::fs::Dir`
    // 锚定工作区根并拒绝符号链接 / 非普通文件，消除先检后读 TOCTOU。
    let root_dir = cap_std::fs::Dir::open_ambient_dir(cwd, cap_std::ambient_authority()).ok()?;
    let link_meta = root_dir.symlink_metadata("AGENTS.md").ok()?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return None;
    }
    let file = root_dir.open("AGENTS.md").ok()?;
    let handle_meta = file.metadata().ok()?;
    if !handle_meta.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_AGENTS_BYTES as u64).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut end = bytes.len().min(MAX_AGENTS_BYTES);
    while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    String::from_utf8(bytes[..end].to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn symlinked_agents_md_is_not_injected() {
        // C-06：恶意仓库 `AGENTS.md -> ~/.config/qaqh/secrets.toml` 曾被首轮
        // 直接读入系统提示词（零点击外泄）。
        let ws = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "TOP SECRET").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), ws.path().join("AGENTS.md"))
            .expect("create symlink");
        assert_eq!(read_agents_instructions(ws.path()), None);
    }

    #[cfg(windows)]
    #[test]
    fn symlinked_agents_md_is_not_injected_windows() {
        let ws = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "TOP SECRET").unwrap();
        // Windows 符号链接需要开发者模式/特权：无权限时跳过（不伪造绿）。
        if std::os::windows::fs::symlink_file(
            outside.path().join("secret.txt"),
            ws.path().join("AGENTS.md"),
        )
        .is_err()
        {
            return;
        }
        assert_eq!(read_agents_instructions(ws.path()), None);
    }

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

        let surface = crate::tool_registration::build_session_tool_surface(
            std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            qaqh_subagent::v2::collaboration_v2_tools(std::sync::Arc::new(StubTaskHost)),
        );
        let manager = surface.manager;
        let mut spec = ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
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
        let with_tools = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1");
        assert!(with_tools.contains("[Team policy]"));
        assert!(with_tools.contains("task_claim with the current claim_epoch"));

        let bare = ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without_tools = system_prompt(&bare, &cwd, "s1");
        assert!(!without_tools.contains("[Team policy]"));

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
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let p1 = system_prompt(&spec, &cwd, "s1");
        let p2 = system_prompt(&spec, &cwd, "s1");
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
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        assert!(!system_prompt(&disabled, &cwd, "s1").contains("context_fold_threshold:"));

        let enabled = disabled.with_context(200_000, 0.75);
        assert!(system_prompt(&enabled, &cwd, "s1").contains("context_fold_threshold: 75%\n"));
    }

    #[test]
    fn apply_patch_and_routing_prose_stay_out_of_system_prompt() {
        let cwd = std::env::temp_dir();
        let mut with_tools = ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        with_tools.tools = Some(
            manager
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .all_defs(),
        );
        let prompt = system_prompt(&with_tools, &cwd, "s1");
        assert!(!prompt.contains("[Apply patch]"));
        assert!(!prompt.contains("[Tool routing]"));
        assert!(!prompt.contains("\ntools: "));
        assert!(prompt.contains("[Tools]"));
        assert!(prompt.contains("activate tools for the next request"));
        assert!(prompt.contains("- qaqh-apply-patch (bundled):"));
        assert!(prompt.contains("- qaqh-tool-load (bundled):"));
    }

    #[test]
    fn prompt_tier_classification_is_deterministic() {
        assert_eq!(PromptTier::for_model("deepseek-flash"), PromptTier::Frontier);
        assert_eq!(
            PromptTier::for_model("deepseek-v4.1-flash-1017"),
            PromptTier::Frontier
        );
        assert_eq!(PromptTier::for_model("GLM-5.3-Flash"), PromptTier::Frontier);
        assert_eq!(PromptTier::for_model("gpt-4.1-mini"), PromptTier::Guided);
        assert_eq!(PromptTier::for_model("claude-opus-4"), PromptTier::Frontier);
        assert_eq!(PromptTier::for_model("some-unknown-model"), PromptTier::Balanced);
        assert!(!PromptTier::Guided.slot().contains("Never batch"));
        assert!(!PromptTier::Guided.slot().contains("smaller model"));
    }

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

    #[test]
    fn zero_ghost_tools_in_prompt() {
        let cwd = tempfile::tempdir().unwrap();
        let spec = spec_with_collaboration_tools();
        let prompt = system_prompt(&spec, cwd.path(), "s1");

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

        for (index, segment) in prompt.split('`').enumerate() {
            if index % 2 == 1
                && !segment.is_empty()
                && segment.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            {
                assert!(
                    !RETIRED.contains(&segment),
                    "retired tool '{segment}' must not appear in the prompt"
                );
            }
        }
    }

    #[test]
    fn os_and_toolchain_probes_reach_the_dynamic_suffix() {
        let _ = OS_INFO.set("test-os".to_string());
        let _ = TOOLS_INFO.set("rustc 1.0".to_string());
        let cwd = std::env::temp_dir();
        let spec = ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let prompt = system_prompt(&spec, &cwd, "s1");
        assert!(prompt.contains("os: test-os\n"));
        assert!(prompt.contains("toolchains: rustc 1.0\n"));
        let tail = prompt.split("[Environment]").nth(1).unwrap_or_default();
        assert!(tail.contains("os: test-os"), "probes belong to the dynamic suffix");
    }

    #[test]
    fn bundled_skills_are_always_lazy() {
        let cwd = std::env::temp_dir();
        let full = system_prompt(&spec_with_collaboration_tools(), &cwd, "s1");
        assert!(!full.contains("### skill: qaqh-ask"));
        assert!(!full.contains("### skill: qaqh-exec"));
        assert!(!full.contains("### skill: qaqh-host-env"));
        assert!(full.contains("- qaqh-ask (bundled):"));
        assert!(full.contains("- qaqh-exec (bundled):"));
        assert!(full.contains("- qaqh-host-env (bundled):"));

        let bare = ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
            1024,
        );
        let without = system_prompt(&bare, &cwd, "s1");
        assert!(!without.contains("### skill:"));
        assert!(!without.contains("[Tools]"));
    }
}
