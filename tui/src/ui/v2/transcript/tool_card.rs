//! 工具卡、检索分组与待办面板渲染（自 `transcript.rs` 拆出，行为不变）。

use super::*;

pub(super) fn render_tool(tool: &ToolBlock, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    // todo 家族有专属形状：没有「命令/路径」正文，服务端输出是
    // `{replaced,total,assigned,current_id,...}` 记账 JSON——那串东西对人没有
    // 信息量，照通用工具卡透出就是"屏幕上一条 JSON"。update 的入参 delta
    // 同样不该走通用卡（B1 家族谓词）。
    if is_todo_tool(&tool.name) {
        return render_todo_tool(tool, width, theme);
    }
    let name = display_tool_name(&tool.name);
    let summary = tool_summary(tool);

    // 头统一成 `{标记} {动词} {正文}`。正文两级来源：
    // ① 类型化头部（display 契约）——命令/路径是后端声明的真相字段；
    // ② legacy summary——display 缺席的兜底。
    let rest = tool_head_rest(tool, summary.as_deref());
    // 缩短的预算要扣掉前面已经占掉的列，否则头部仍会被裁掉尾部。
    let budget = width
        .saturating_sub(theme.glyph.tool.width() + name.width() + 3)
        .max(24);
    let rest = shorten_header_paths(&rest, budget);
    // 终态失败时头部只剩 `Failed (exit 101)`：不写清是谁失败就没法定位，
    // 用工具名兜底。成功/运行中不必——动词本身已经说明是哪个家族。
    let rest = if rest.is_empty()
        && matches!(
            tool.state,
            ToolState::Failed | ToolState::Cancelled | ToolState::Backgrounded
        ) {
        name
    } else {
        rest
    };

    let mut lines = vec![tool_header(tool, &rest, width, theme)];
    // 失败态的正文去重键置空：legacy summary（已从头部抑制）与失败理由常是
    // 同一行，逐字去重会把**证据**从正文里吃掉——头部只放分类 code，正文
    // 必须完整承载理由。成功态的摘要去重照旧。
    let body_dedup_key = if tool.state == ToolState::Failed {
        None
    } else {
        summary.as_deref()
    };
    lines.extend(render_tool_body(tool, width, theme, body_dedup_key));
    lines
}

/// 清洗过的 legacy 摘要（display 契约缺席时的兜底）。
pub(super) fn tool_summary(tool: &ToolBlock) -> Option<String> {
    tool.summary
        .as_deref()
        .map(sanitize_text)
        .filter(|summary| !summary.is_empty())
}

/// 头部正文（动词后面那段）：typed header 优先，legacy summary 兜底。
pub(super) fn tool_head_rest(tool: &ToolBlock, summary: Option<&str>) -> String {
    let rest = match tool.header.as_ref() {
        Some(header) => typed_header_rest(header),
        None => summary.unwrap_or_default().to_owned(),
    };
    // 失败态的 legacy 摘要首行就是失败理由（`project_tool_summary` 取 output
    // 首行的投影），正文已承载同一条理由——头里再放一遍即双重显示。
    // typed header 是命令/路径等「做了什么」的真相字段，不在此列。
    if tool.state == ToolState::Failed && tool.header.is_none() && tool.failure.is_some() {
        String::new()
    } else {
        rest
    }
}

pub(super) fn tool_of(block: &TranscriptBlock) -> Option<&ToolBlock> {
    match &block.kind {
        BlockKind::Tool(tool) => Some(tool),
        _ => None,
    }
}

/// 查询族：只读、无副作用，正文是「看过哪些地方」而不是「发生了什么」。
pub(super) fn is_lookup_tool(name: &str) -> bool {
    matches!(
        name,
        "read" | "read_file" | "grep" | "search" | "glob" | "list"
    )
}

/// 借用源与已物化视图共用分组资格，避免缓存热路径复制工具正文才能判组。
pub(crate) fn lookup_group_key<'a>(
    turn_id: &'a str,
    name: &'a str,
    state: ToolState,
    expanded: bool,
    truncated: bool,
) -> Option<(&'a str, &'a str)> {
    (is_lookup_tool(name) && state == ToolState::Success && !expanded && !truncated)
        .then_some((turn_id, name))
}

/// 连续查询族的合并长度；`<2` 表示不合并。
///
/// 只合并**同回合、同工具、全部成功、都未展开、都没被截断**的连续块：这正是
/// 「一口气读了 N 个文件」的形状。混进失败/运行中/展开/截断就不再合并——那几种
/// 状态各自的卡片形状本身就是有用的信息，不该被一张汇总卡盖掉。
pub fn lookup_group_len(blocks: &[TranscriptBlock]) -> usize {
    let Some(first) = blocks.first() else {
        return 0;
    };
    let Some(head) = tool_of(first) else {
        return 0;
    };
    let key = lookup_group_key(
        &first.turn_id,
        &head.name,
        head.state,
        head.expanded,
        head.truncated,
    );
    if key.is_none() {
        return 0;
    }
    let mut len = 1;
    for block in &blocks[1..] {
        let Some(tool) = tool_of(block) else { break };
        if lookup_group_key(
            &block.turn_id,
            &tool.name,
            tool.state,
            tool.expanded,
            tool.truncated,
        ) != key
        {
            break;
        }
        len += 1;
    }
    if len < 2 { 0 } else { len }
}

/// 连续查询族合并成一张卡。
///
/// 模型读 6 个文件会画出 6 张几乎一样的卡（6 行头 + 最多 18 行正文 + 5 个空行），
/// 而它们回答的是同一个问题——「看了哪些地方」。合并后是一行结论加一份清单，
/// 读起来是「读了 6 个文件」而不是 6 次噪音。
///
/// 展开即**拆组**（`lookup_group_len` 遇到展开态就不再合并）：展开的意图本来
/// 就是「给我看每一次调用」。
///
/// 清单用 `text.secondary` 而不是正文那档 `text.muted`：这里列出的是这张卡的
/// **主体内容**（看了哪些地方），不是需要退到背景里的输出证据。
pub fn render_lookup_group(
    blocks: &[TranscriptBlock],
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let Some(head) = blocks.first().and_then(tool_of) else {
        return Vec::new();
    };
    let (marker, marker_style) = tool_marker(ToolState::Success, theme);
    let verb = tool_verb(head, &head.name, ToolState::Success)
        .map(str::to_owned)
        .unwrap_or_else(|| display_tool_name(&head.name));
    let noun = match head.name.as_str() {
        "read" | "read_file" => "files",
        "grep" | "search" => "queries",
        "glob" | "list" => "patterns",
        _ => "calls",
    };
    let mut lines = vec![clip_line(
        vec![
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(verb, fg(theme.text.primary).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {} {noun}", blocks.len()),
                fg(theme.text.secondary),
            ),
            Span::styled("（点击展开）", fg(theme.text.dim)),
        ],
        width,
    )];
    let body_width = width.saturating_sub(TOOL_BODY_CONT.width()).max(1);
    for block in blocks {
        let Some(tool) = tool_of(block) else { continue };
        let summary = tool_summary(tool);
        let target = tool_head_rest(tool, summary.as_deref());
        let target = if target.is_empty() {
            display_tool_name(&tool.name)
        } else {
            shorten_header_paths(&target, body_width)
        };
        for (row, seg) in wrap_text(&target, body_width).into_iter().enumerate() {
            let prefix = if lines.len() == 1 && row == 0 {
                TOOL_BODY_FIRST
            } else {
                TOOL_BODY_CONT
            };
            lines.push(Line::from(vec![
                Span::styled(prefix.to_string(), fg(theme.text.dim)),
                Span::styled(seg, fg(theme.text.secondary)),
            ]));
        }
    }
    lines
}

/// 工具卡头部：`{标记} {动词} {正文} {徽标} · {时长}`。
///
/// 状态（成功/失败/运行中）由**标记颜色 + 动词**承载，不再另起一行——参考三家
/// （Codex `• Ran …`、Claude `⏺ Bash(…)`、bugent `⏺ Bash …`）都是这个形状，
/// 而"另起一行写 ✓ done"在成功态是零信息量的一行。
pub(super) fn tool_header(tool: &ToolBlock, rest: &str, width: usize, theme: &Theme) -> Line<'static> {
    let (marker, marker_style) = tool_marker(tool.state, theme);
    let mut spans = vec![
        Span::styled(format!("{marker} "), marker_style),
        Span::styled(
            tool_head_word(tool),
            fg(theme.text.primary).add_modifier(Modifier::BOLD),
        ),
    ];
    if !rest.is_empty() {
        spans.push(Span::styled(format!(" {rest}"), fg(theme.text.secondary)));
    }
    // 行差是**文件改动的徽标**，跟在路径后面（Codex `• Edited path (+2 -1)`），
    // 不再和时长/字节混成一条 `·` 分隔的指标带。
    if let Some(stats) = tool.line_stats {
        spans.push(Span::styled(" (", fg(theme.text.dim)));
        spans.push(Span::styled(
            format!("+{}", stats.add),
            fg(theme.diff.add_fg),
        ));
        spans.push(Span::styled(" ", fg(theme.text.dim)));
        spans.push(Span::styled(
            format!("−{}", stats.del),
            fg(theme.diff.del_fg),
        ));
        spans.push(Span::styled(")", fg(theme.text.dim)));
        if stats.estimating {
            spans.push(Span::styled(" 估算", fg(theme.text.dim)));
        }
    }
    // 结论徽标（read 行数 / search 命中数）：折叠态先扫结论，跟在真相字段后。
    if let Some(outcome) = tool.outcome.as_deref().filter(|outcome| !outcome.is_empty()) {
        spans.push(Span::styled(format!(" · {outcome}"), fg(theme.text.dim)));
    }
    if let Some(duration) = tool.duration.filter(|d| *d >= TOOL_DURATION_MIN) {
        spans.push(Span::styled(
            format!(" · {}", format_duration(duration)),
            fg(theme.text.dim),
        ));
    }
    clip_line(spans, width)
}

/// 状态标记与配色（状态的唯一出口）。
pub(super) fn tool_marker(state: ToolState, theme: &Theme) -> (&'static str, Style) {
    match state {
        ToolState::Prepared | ToolState::Running => (theme.glyph.running, fg(theme.accent.running)),
        ToolState::Success => (theme.glyph.success, fg(theme.accent.success)),
        ToolState::Failed => (theme.glyph.failure, fg(theme.accent.error)),
        ToolState::Cancelled => (theme.glyph.failure, fg(theme.semantic.warning)),
        ToolState::Backgrounded => (theme.glyph.running, fg(theme.text.muted)),
    }
}

/// 头部的动词。
///
/// 头一行要读成一句人话（`Ran cargo test`），不是协议名（`Exec cargo test`
/// ——命令本身已经说明了它在执行）。只覆盖能一眼看懂的家族，其余回退到标题化
/// 的工具名（至少不是 `todo_write` 这种 wire 标识符）。
///
/// 语义源是**类型化事实**而不是工具名折并：
/// - exec/read/grep/web/todo 各家族共享一条 wire 名臂——这些名字在不同
///   harness 间同义（Codex `Ran`、Claude `Bash`、Grok `Run Command` 都不区分
///   同族别名），折并是安全的；
/// - 文件改动族**只认 Path 头的 `op`**（edit/write/apply_patch/copy_range/
///   delete 在 wire 上各发各的 op，语义差异恰好是用户关心的：改一行 vs 整
///   文件覆盖 vs 多文件补丁 vs 删除），名字臂不再折并它们；
/// - 运行中的文件卡给**中性现在时**（`Edit`，非 `Editing`）：此刻没有任何
///   编辑证据可显示（diff 在执行完才存在），过去式的进行时版是伪形态；
///   exec 族不同——它有流式输出 tail 作证据，`Running` 站得住。
pub(super) fn tool_verb(tool: &ToolBlock, name: &str, state: ToolState) -> Option<&'static str> {
    let running = state.is_running();
    // 文件改动族：op 在手则 op 是唯一动词源；无 op（legacy/Other 头）回退
    // 名字臂与 exec 同等待遇——比编一个家族词诚实。
    if let Some(ToolHeader::Path { op, .. }) = tool.header.as_ref() {
        return path_op_verb(*op, running);
    }
    Some(match (name, running) {
        ("exec" | "shell" | "bash" | "run", true) => "Running",
        ("exec" | "shell" | "bash" | "run", false) => "Ran",
        ("read" | "read_file", true) => "Reading",
        ("read" | "read_file", false) => "Read",
        ("edit" | "write" | "apply_patch" | "delete", true) => "Editing",
        ("edit" | "write" | "apply_patch" | "delete", false) => "Edited",
        ("grep" | "search", true) => "Searching",
        ("grep" | "search", false) => "Searched",
        ("glob" | "list", true) => "Listing",
        ("glob" | "list", false) => "Listed",
        ("web_fetch" | "web_search", true) => "Fetching",
        ("web_fetch" | "web_search", false) => "Fetched",
        ("todo_write", true) => "Updating Plan",
        ("todo_write", false) => "Updated Plan",
        ("todo_update", true) => "Updating Plan",
        ("todo_update", false) => "Updated Plan",
        ("todo_list", true) => "Reading Plan",
        ("todo_list", false) => "Read Plan",
        _ => return None,
    })
}

/// Path op → 动词（运行中 = 中性现在时，终态 = 过去式）。
pub(super) fn path_op_verb(op: PathOp, running: bool) -> Option<&'static str> {
    let (past, present) = match op {
        PathOp::Edit => ("Edited", "Edit"),
        PathOp::Write => ("Wrote", "Write"),
        PathOp::Patch => ("Patched", "Patch"),
        PathOp::Delete => ("Deleted", "Delete"),
        PathOp::Read => ("Read", "Reading"),
    };
    Some(if running { present } else { past })
}

/// 头部动词：终态失败/取消用状态词（理由进括号），其余走 [`tool_verb`]。
pub(super) fn tool_head_word(tool: &ToolBlock) -> String {
    match tool.state {
        ToolState::Failed => match (tool.exit_code, tool.failure.as_deref()) {
            (Some(code), _) => format!("Failed (exit {code})"),
            (None, Some(code)) if !code.is_empty() => format!("Failed ({code})"),
            _ => "Failed".to_string(),
        },
        ToolState::Cancelled => "Cancelled".to_string(),
        ToolState::Backgrounded => "Backgrounded".to_string(),
        _ => tool_verb(tool, &tool.name, tool.state)
            .map(str::to_owned)
            .unwrap_or_else(|| display_tool_name(&tool.name)),
    }
}

/// 头部**裁剪**而不是折行。
///
/// 折成两行、第二行还不对齐的头部比截断更难看；而且命令的后半段（重定向、
/// 管道）在窄屏上本来就该靠展开看，不该撑破版面。
pub(super) fn clip_line(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        if used >= width {
            break;
        }
        let budget = width - used;
        let text = span.content.as_ref();
        if text.width() <= budget {
            used += text.width();
            out.push(span);
            continue;
        }
        let clipped = truncate_width(text, budget);
        out.push(Span::styled(clipped, span.style));
        break;
    }
    Line::from(out)
}

/// `todo_write` 的专用渲染。
///
/// - **成功**：画清单（进行中 → 待办 → 已完成），绝不画 `model.text` 里那串
///   `{"replaced":0,"total":5,"assigned":[...],"status":"ok"}` 记账 JSON；
/// - **失败/取消**：错误正文是证据，照常显示。实测 4 次调用挂了 2 次
///   （`items[0] references unknown id T1`、`invalid arguments: missing field
///   'title'`），把失败理由吞掉会让用户以为计划更新成功了；
/// - **运行中**：进度照常显示（参数可能还没到齐）。
pub(super) fn render_todo_tool(tool: &ToolBlock, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let failed = matches!(tool.state, ToolState::Failed | ToolState::Cancelled);
    let (marker, marker_style) = tool_marker(tool.state, theme);
    let mut spans = vec![
        Span::styled(format!("{marker} "), marker_style),
        Span::styled(
            tool_head_word(tool),
            fg(theme.text.primary).add_modifier(Modifier::BOLD),
        ),
    ];
    if failed {
        // 失败态头部只剩 `Failed (…)`：补上工具名，否则不知道是哪次调用挂了。
        spans.push(Span::styled(
            format!(" {}", display_tool_name(&tool.name)),
            fg(theme.text.secondary),
        ));
    } else if let Some(todo) = tool.todo.as_ref().filter(|todo| !todo.items.is_empty()) {
        // 头部只报进度：进行中的那项由 `[>]` 标记 + 置顶位置表达，不再把
        // `N 项 · N 进行中 · N 待办` 全堆上去。失败态不报——清单根本没画出来，
        // 报一个进度数字只会误导。
        let (_, _, completed) = todo.counts();
        spans.push(Span::styled(
            format!(" · {completed}/{} 完成", todo.items.len()),
            fg(theme.text.dim),
        ));
    }
    let mut lines = vec![clip_line(spans, width)];
    if failed || tool.state.is_running() {
        lines.extend(render_tool_body(tool, width, theme, None));
    } else if let Some(todo) = tool.todo.as_ref() {
        lines.extend(render_todo_items(todo, width, theme, tool.expanded));
    } else {
        // 成功但参数解析不出来（契约漂移）：退回通用正文。宁可露出原始返回，
        // 也不静默吞掉一次计划更新。
        lines.extend(render_tool_body(tool, width, theme, None));
    }
    lines
}

/// 清单正文。
///
/// 标记一律用**纯 ASCII 且等宽三格**（`[ ] [>] [x] `）：`☐ ◐ ☑` 属于 East
/// Asian Ambiguous，宽度随终端 locale 变（bugent 实测用户的终端把 `☐` 显示成了
/// 连字符），而 `✳`/`▶` 这类还会被彩色 emoji 字体抢走——本仓刚在这上面栽过。
pub(super) fn render_todo_items(
    todo: &TodoBlock,
    width: usize,
    theme: &Theme,
    expanded: bool,
) -> Vec<Line<'static>> {
    const MARKER_WIDTH: usize = 4;
    let ordered = todo.ordered();
    let hidden = ordered.len().saturating_sub(TODO_PREVIEW_ROWS);
    let shown: &[&TodoItem] = if expanded || hidden == 0 {
        &ordered
    } else {
        &ordered[..TODO_PREVIEW_ROWS]
    };
    let body_width = width
        .saturating_sub(TOOL_BODY_CONT.width() + MARKER_WIDTH)
        .max(1);
    let mut out = Vec::new();
    for (index, item) in shown.iter().enumerate() {
        let (marker, style) = todo_marker(item.status, theme);
        let text = todo_item_text(item);
        for (row, seg) in wrap_text(&text, body_width).into_iter().enumerate() {
            // 首行挂 `└` 明示这是头部行下面的子列表；续行对齐到同一列。
            let prefix = if index == 0 && row == 0 {
                TOOL_BODY_FIRST
            } else {
                TOOL_BODY_CONT
            };
            let marker = if row == 0 {
                marker.to_string()
            } else {
                " ".repeat(MARKER_WIDTH)
            };
            out.push(Line::from(vec![
                Span::styled(prefix.to_string(), fg(theme.text.dim)),
                Span::styled(marker, style),
                Span::styled(seg, style),
            ]));
        }
    }
    if hidden > 0 && !expanded {
        out.push(Line::from(vec![
            Span::styled(TOOL_BODY_CONT.to_string(), fg(theme.text.dim)),
            Span::styled(fold_hint(hidden), fg(theme.text.dim)),
        ]));
    }
    out
}

/// 折叠提示：短到一眼扫过（`… +12 行（点击展开）`）。
pub(super) fn fold_hint(hidden: usize) -> String {
    format!("… +{hidden} 行（点击展开）")
}

pub(super) fn todo_marker(status: TodoStatus, theme: &Theme) -> (&'static str, Style) {
    match status {
        TodoStatus::Pending => ("[ ] ", fg(theme.text.secondary)),
        TodoStatus::InProgress => (
            "[>] ",
            fg(theme.accent.running).add_modifier(Modifier::BOLD),
        ),
        TodoStatus::Completed => (
            "[x] ",
            fg(theme.text.dim).add_modifier(Modifier::CROSSED_OUT),
        ),
    }
}

pub(super) fn todo_item_text(item: &TodoItem) -> String {
    let title = if item.title.is_empty() {
        // 入参省略 title（后端语义：沿用同 id 的旧标题）。卡片只有本次入参，
        // 拿不到旧标题，退回显示 id —— 常驻面板会补上真标题。
        item.id.clone().unwrap_or_else(|| "未命名任务".to_string())
    } else {
        item.title.clone()
    };
    match (item.status, item.evidence.as_deref()) {
        (TodoStatus::Completed, Some(evidence)) => format!("{title} — {evidence}"),
        _ => title,
    }
}

/// sticky 面板里清单行的缩进与标记宽度（与卡片内清单同一套 ASCII 标记）。
const TODO_PANEL_INDENT: &str = "  ";
const TODO_MARKER_WIDTH: usize = 4;

/// sticky 待办面板（贴在 composer 输入带上方的那块常驻区）。
///
/// 与 [`render_todo_tool`] 的分工：卡片回答「这次更新改了什么」（带状态、耗时、
/// 失败正文），面板回答「现在整体是什么状态」——所以面板画**全量**清单、不带
/// 时间戳，且进行中的那项被 [`TodoBlock::ordered`] 排在第一行：面板看不到
/// 「现在在干什么」就白占了屏幕。
///
/// 定高摘要：行数由 `max_rows` 封顶，放不下只报数不折行（完整清单在 F4 的
/// Workspace Todo 面板）。**全部完成时返回空**——计划已经落地，常驻区该让位
/// 给转录区了；那条「全部打勾」的记录仍然留在 transcript 的卡片里。
pub fn compose_todo_panel(
    todo: &TodoBlock,
    width: usize,
    max_rows: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if todo.items.is_empty() || max_rows < 2 {
        return Vec::new();
    }
    let (_, _, completed) = todo.counts();
    if completed == todo.items.len() {
        return Vec::new();
    }
    let ordered = todo.ordered();
    // 头部只报进度：进行中的那项由 `[>]` 标记 + 置顶位置表达，再写一遍是冗余，
    // 而且窄屏下「· 进行中」会先把头部撑爆。
    let header = format!("待办 · {completed}/{} 完成", todo.items.len());
    let mut out = vec![Line::from(Span::styled(
        truncate_width(&header, width),
        fg(theme.text.primary).add_modifier(Modifier::BOLD),
    ))];

    // 标题占一行；真要截断时，溢出提示再占一行。
    let room = max_rows - 1;
    let (shown, hidden) = if ordered.len() <= room {
        (ordered.as_slice(), 0)
    } else {
        let keep = room.saturating_sub(1);
        (&ordered[..keep], ordered.len() - keep)
    };
    let body_width = width
        .saturating_sub(TODO_PANEL_INDENT.width() + TODO_MARKER_WIDTH)
        .max(1);
    for item in shown {
        let (marker, style) = todo_marker(item.status, theme);
        out.push(Line::from(vec![
            Span::styled(TODO_PANEL_INDENT.to_string(), fg(theme.text.dim)),
            Span::styled(marker.to_string(), style),
            Span::styled(truncate_width(&todo_item_text(item), body_width), style),
        ]));
    }
    if hidden > 0 {
        out.push(Line::from(vec![
            Span::styled(TODO_PANEL_INDENT.to_string(), fg(theme.text.dim)),
            Span::styled(
                format!("{} 还有 {hidden} 项", theme.glyph.fold),
                fg(theme.text.dim),
            ),
        ]));
    }
    out
}

/// 按显示宽度截断并补省略号（面板是定高摘要，不折行；CJK 按两格算）。
pub(super) fn truncate_width(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width + 1 > max {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('…');
    out
}

/// 类型化头部 → 头部正文。
///
/// 命令/路径本身不拆标记、不去重名（它们不含工具名，也不含终态结论）。命令不再
/// 带 `$` 前缀：动词已经是 `Ran`，「执行」这件事不需要第三个符号再说一遍。
pub(super) fn typed_header_rest(header: &ToolHeader) -> String {
    match header {
        ToolHeader::Shell { command } => sanitize_text(command),
        ToolHeader::Path { path, .. } => sanitize_text(path),
        ToolHeader::Query { query, scope } => {
            let query = sanitize_text(query);
            match scope.as_deref().filter(|scope| !scope.is_empty()) {
                Some(scope) => format!("{query} · {}", sanitize_text(scope)),
                None => query,
            }
        }
        ToolHeader::Other { label } => sanitize_text(label),
    }
}

/// 用户 home 目录：`HOME`（Unix）→ `USERPROFILE`（Windows）。
///
/// 少了 Windows 分支的后果不是"少个优化"：Windows 上 `HOME` 通常未设，头部路径
/// 永远换不成 `~`，长路径白吃宽度预算；同一条差异还会让测试随环境红绿
/// （`tool_header_shortens_paths_but_body_keeps_them` 本机就是红的）。
pub(super) fn home_dir() -> Option<String> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
}

/// 头部里的长路径缩短：home 前缀换 `~`，仍然过长的路径中段省略。
///
/// **只作用于头部摘要**，不动正文——正文是工具的真实输出，改了就不再是证据。
pub(super) fn shorten_header_paths(text: &str, budget: usize) -> String {
    shorten_header_paths_with_home(text, budget, home_dir().as_deref())
}

/// 缩短逻辑本体：`home` **显式传入**，渲染路径与测试走同一段代码。
///
/// 环境变量只在上面的薄壳里读一次——测试可以钉住 `~` 语义而不必改进程环境
/// （`set_var` 在 2024 edition 是 unsafe，且与并行测试天然冲突）。
pub(super) fn shorten_header_paths_with_home(text: &str, budget: usize, home: Option<&str>) -> String {
    let mut out = String::new();
    for (idx, token) in text.split(' ').enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut token = token.to_owned();
        if let Some(home) = home
            && let Some(rest) = token.strip_prefix(home)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            token = format!("~{rest}");
        }
        if token.width() > budget && token.contains('/') {
            token = elide_middle(&token, budget);
        }
        out.push_str(&token);
    }
    out
}

/// 中段省略：保留开头（能看出是哪棵树）与结尾（文件名/行号），中间换 `…`。
pub(super) fn elide_middle(text: &str, max: usize) -> String {
    if text.width() <= max || max < 6 {
        return text.to_owned();
    }
    let head_budget = max / 3;
    let tail_budget = max.saturating_sub(head_budget).saturating_sub(1);
    let mut head = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width > head_budget {
            break;
        }
        head.push(ch);
        used += width;
    }
    let mut tail_chars: Vec<char> = Vec::new();
    let mut tail_used = 0usize;
    for ch in text.chars().rev() {
        let width = ch.width().unwrap_or(0);
        if tail_used + width > tail_budget {
            break;
        }
        tail_chars.push(ch);
        tail_used += width;
    }
    tail_chars.reverse();
    format!("{head}…{}", tail_chars.into_iter().collect::<String>())
}

/// 工具正文：`  └ ` 起头、整体降一档亮度。
///
/// 预览只取**一边** 3 行，不再头尾各取 3：头尾同时出现时，读者分不清哪几行是
/// 连续的。取哪一边按内容的读法定——流式输出是时序的，**结论在最后**（取尾）；
/// diff 是按文件顺序排的，**改动从前往后读**（取头）。运行中只取尾部且不画
/// 折叠提示（那行会跟着输出一直跳）。
pub(super) fn render_tool_body(
    tool: &ToolBlock,
    width: usize,
    theme: &Theme,
    summary: Option<&str>,
) -> Vec<Line<'static>> {
    // 正文行统一成 `(文本, 是否 stderr)`：diff 优先（edit/write），其次分离流
    // （exec 的 stdout/stderr 不混排），最后 legacy 文本。
    let mut source: Vec<(String, bool)> = Vec::new();
    let mut is_diff = false;
    if let Some(diff) = tool.diff.as_deref().filter(|diff| !diff.is_empty()) {
        is_diff = true;
        source.extend(
            sanitize_text(diff)
                .lines()
                .map(|line| (line.to_owned(), false)),
        );
    } else if let Some(streams) = tool.streams.as_ref() {
        let stdout = sanitize_text(&streams.stdout);
        let stderr = sanitize_text(&streams.stderr);
        source.extend(stdout.lines().map(|line| (line.to_owned(), false)));
        source.extend(stderr.lines().map(|line| (line.to_owned(), true)));
    } else if let Some(text) = tool
        .output
        .as_deref()
        .filter(|text| !text.is_empty())
        .or_else(|| tool.progress.as_deref().filter(|text| !text.is_empty()))
    {
        source.extend(
            sanitize_text(text)
                .lines()
                .map(|line| (line.to_owned(), false)),
        );
    }
    if source.is_empty() {
        return Vec::new();
    }
    // 正文开头与 summary 逐字相同时不再重复：实测 `read` 的头部摘要与正文首行
    // 是同一句（`L1: timeout = 30`），上下各印一遍纯属噪声。
    let skip = summary
        .map(|summary| {
            source
                .iter()
                .take_while(|(line, _)| line.trim() == summary.trim())
                .count()
        })
        .unwrap_or(0);
    if skip > 0 {
        source.drain(..skip);
        if source.is_empty() {
            return Vec::new();
        }
    }

    let running = tool.state.is_running();
    let (selected, hidden, hint_first) = if tool.expanded || source.len() <= TOOL_BODY_PREVIEW {
        (source.clone(), 0, false)
    } else if running {
        let start = source.len() - TOOL_BODY_PREVIEW;
        (source[start..].to_vec(), 0, false)
    } else if is_diff {
        (
            source[..TOOL_BODY_PREVIEW].to_vec(),
            source.len() - TOOL_BODY_PREVIEW,
            false,
        )
    } else {
        let start = source.len() - TOOL_BODY_PREVIEW;
        (
            source[start..].to_vec(),
            source.len() - TOOL_BODY_PREVIEW,
            true,
        )
    };

    let body_width = width.saturating_sub(TOOL_BODY_CONT.width()).max(1);
    let mut out = Vec::new();
    if hidden > 0 && hint_first {
        out.push(Line::from(vec![
            Span::styled(TOOL_BODY_FIRST.to_string(), fg(theme.text.dim)),
            Span::styled(fold_hint(hidden), fg(theme.text.dim)),
        ]));
    }
    for (line, is_stderr) in selected {
        // stderr 不再单独占一行打标签：颜色本身就是区分（参考三家都只换色）。
        let style = if is_stderr {
            fg(theme.semantic.warning)
        } else {
            tool_body_style(&line, is_diff, theme)
        };
        for seg in wrap_text(&line, body_width) {
            out.push(Line::from(vec![
                Span::styled(body_prefix(&out), fg(theme.text.dim)),
                Span::styled(seg, style),
            ]));
        }
    }
    if hidden > 0 && !hint_first {
        out.push(Line::from(vec![
            Span::styled(TOOL_BODY_CONT.to_string(), fg(theme.text.dim)),
            Span::styled(fold_hint(hidden), fg(theme.text.dim)),
        ]));
    }
    if tool.truncated {
        out.push(Line::from(vec![
            Span::styled(TOOL_BODY_CONT.to_string(), fg(theme.text.dim)),
            Span::styled("… 已截断", fg(theme.text.dim)),
        ]));
    }
    out
}

/// 正文前缀：整块的第一行挂 `└`，其余对齐到同一列。
pub(super) fn body_prefix(out: &[Line<'static>]) -> &'static str {
    if out.is_empty() {
        TOOL_BODY_FIRST
    } else {
        TOOL_BODY_CONT
    }
}

pub(super) fn tool_body_style(line: &str, diff: bool, theme: &Theme) -> Style {
    if diff {
        if line.starts_with("@@") {
            // 段头是**元数据**不是内容：用 gutter 色（比正文更暗）让它退到背景里，
            // 而不是拿 `semantic.command`（命令黄）喊出来。
            fg(theme.diff.gutter_fg)
        } else if line.starts_with('+') && !line.starts_with("+++") {
            // 增删行加背景色带（GitHub 式）：token 在两套主题里各有一版，
            // terminal 主题降级为 Reset（无底色），16 色走最近的 ANSI 色号。
            fg(theme.diff.add_fg).bg(theme.diff.add_bg)
        } else if line.starts_with('-') && !line.starts_with("---") {
            fg(theme.diff.del_fg).bg(theme.diff.del_bg)
        } else {
            fg(theme.diff.equal_fg)
        }
    } else {
        fg(theme.text.muted)
    }
}
