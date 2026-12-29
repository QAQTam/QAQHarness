//! V2 Transcript block 模型与主题化渲染。
//!
//! 直接输出 ratatui `Line`，颜色只从 [`Theme`] token 取。
//! adapter 负责把 `Turn/Block/ToolCard` 投影到 view model，避免在渲染层混入
//! 后端契约。

use std::fmt;
use std::time::Duration;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::render_line::wrap_text;
use crate::app::timeline_model::{LineStats, strip_ansi_escapes};
use crate::theme::Theme;

use super::display_tool_name;

mod tool_card;

pub use tool_card::{compose_todo_panel, lookup_group_len, render_lookup_group};
pub(crate) use tool_card::lookup_group_key;
#[cfg(test)]
use tool_card::{home_dir, shorten_header_paths_with_home};

/// Path 头部的操作语义（动词事实源）。直接吃权威 wire 类型，本仓不手抄镜像
/// ——纪律同 protocol/mod.rs。
/// 文件类工具的动词（渲染词汇，不是线缆类型）。
///
/// RingingV3 用 `ToolArtifactView::FileMutation.op: ToolFileOp` 表达权威语义，
/// 本枚举是它在卡片头部那一行里的渲染投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathOp {
    Read,
    Write,
    Edit,
    Patch,
    Delete,
}
/// 思考类别（摘要 / 完整 / 加密 / 已抹除）：显示规则的单一真源在 `qaqh_client`。
const MIN_WIDTH: usize = 20;

/// 工具正文的预览行数（终态）。与三家一致取 3——再多就不是「扫一眼」了。
const TOOL_BODY_PREVIEW: usize = 3;

/// 正文首行与续行的缩进。`└` 把输出明确挂到上面那次调用下面；续行对齐到
/// 同一列，于是整张卡只有**两档**左边缘（头 0 列 / 正文 2 列）。
const TOOL_BODY_FIRST: &str = "  └ ";
const TOOL_BODY_CONT: &str = "    ";

/// 时长短于这个阈值不上屏：每个快工具都挂一个 `0.3s` 是纯噪声。
const TOOL_DURATION_MIN: Duration = Duration::from_secs(1);

/// 稳定块身份。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(String);

impl BlockId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for BlockId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BlockId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

/// 块的渲染生命周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockState {
    Live,
    Sealed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolState {
    Prepared,
    Running,
    Success,
    Failed,
    Cancelled,
    Backgrounded,
}

impl ToolState {
    const fn is_running(self) -> bool {
        matches!(self, Self::Prepared | Self::Running | Self::Backgrounded)
    }
}

/// 类型化工具头部（09-18 展示契约 §3.3 的 view 侧镜像）。
///
/// adapter 从 `ToolCard.display` 投影而来；`None` → 走 legacy summary 兜底。
/// 头部正文（命令/路径/查询）由后端声明为「真相字段」，渲染层不再从
/// 模型向 JSON 里考古。
///
/// Path 的 `op` 是动词的**事实源**（§3.3 wire 契约）：edit→Edited、
/// write→Wrote、patch→Patched、delete→Deleted。没有它，头部只剩
/// 「改过某个文件」一种说法——改一行、整文件覆盖和删除读起来一样。
///
/// op 用权威 wire 类型 `crate::app::transcript_view::TimelinePathOp`（Copy），本仓不手抄镜像
/// ——纪律同 protocol/mod.rs。它没实现 `Hash`，所以这里的 `Hash` derive 全部
/// 撤除：这些 view 类型从未被哈希过（全仓零使用点），derive 是历史遗留的死
/// 面——而且 wire 类型缺哪个 trait 都不该倒逼本仓改后端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolHeader {
    Shell {
        command: String,
    },
    Path {
        path: String,
        op: PathOp,
    },
    Query {
        query: String,
        scope: Option<String>,
    },
    Other {
        label: String,
    },
}

/// stdout / stderr 分离的流正文（`ToolBody::Streams` 的 view 侧镜像）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ToolStreams {
    pub stdout: String,
    pub stderr: String,
}

/// `todo_write` 的线名。专用渲染靠它分流，不走通用工具卡。
pub(super) const TODO_TOOL_NAME: &str = "todo_write";

/// todo 工具家族谓词（对齐后端 `qaqh-runtime::dashboard::is_todo_tool`）。
///
/// 渲染侧曾只认 `todo_write` 精确名（B1）：模型工作时的状态推进全部走
/// `todo_update`，在名字门就被丢弃，置顶面板冻结在最后一次整表写。
/// 所有「这是不是 todo 工具」的判定一律走本函数，禁止再各自手写。
pub fn is_todo_tool(name: &str) -> bool {
    matches!(name, "todo_write" | "todo_update" | "todo_list")
}

/// 折叠态最多画几行清单（超出的交给「点击展开」）。
const TODO_PREVIEW_ROWS: usize = 3;

/// 一条待办的状态。真实契约只有这三态，服务端会拒绝其它取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// `todo_write` 的单条待办。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TodoItem {
    /// 服务端分配的稳定 id；模型新建条目时会省略。
    pub id: Option<String>,
    pub title: String,
    pub status: TodoStatus,
    /// 完成证据（单个字符串，不是数组）。
    pub evidence: Option<String>,
}

/// `todo_write` 的清单视图模型。
///
/// 契约来自实测会话日志（`~/.qaqh/sessions/*/messages.jsonl`）：
/// 入参是 `{"items":[{"id"?,"title","status","description"?,"evidence"?}]}`。
/// 字段名是 **`items`** —— 既不是 Claude Code 的 `todos`，也不是 Codex 的
/// `plan`，三个参考实现的解析器一个都不能直接抄。
///
/// 服务端语义：整表替换（回参带 `replaced`/`total`/`assigned`）；`title` 每次
/// 必填，漏填整次调用被拒；`id` 不能凭空引用，省略即新建。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TodoBlock {
    pub items: Vec<TodoItem>,
}

impl TodoBlock {
    /// 解析 `todo_write` 的 `args_json`。
    ///
    /// **任一条目畸形就整体返回 `None`**（调用方回退普通工具卡），不做部分渲染：
    /// 半个计划比没有计划更误导人。`title` 缺失正是模型最常犯的错——服务端会整次
    /// 拒绝（`invalid arguments: missing field 'title'`）。
    pub fn parse(args_json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(args_json).ok()?;
        let items = value.get("items")?.as_array()?;
        if items.is_empty() {
            return None;
        }
        let items = items.iter().map(todo_item).collect::<Option<Vec<_>>>()?;
        Some(Self { items })
    }

    /// 解析 `todo_update` 的入参 delta（单一形态 `{id, status, evidence?}`，
    /// 一次一条——后端 `split.rs::handle_update` 的 `reject_fields` 明确拒绝
    /// `items`/批量字段）。
    ///
    /// 返回 `(目标 id, 新状态, 新证据)`；evidence 缺省 = 不动原值（与后端
    /// `exec_todo_set` 语义一致）。id 缺失或 status 非法时返回 `None`，调用方
    /// 忽略这条 delta（面板维持上一次已知状态，不整体作废）。
    pub fn parse_update(args_json: &str) -> Option<(String, TodoStatus, Option<Option<String>>)> {
        let value: serde_json::Value = serde_json::from_str(args_json).ok()?;
        let id = value.get("id").and_then(serde_json::Value::as_str)?.trim();
        if id.is_empty() {
            return None;
        }
        let status = match value.get("status").and_then(serde_json::Value::as_str)? {
            "pending" => TodoStatus::Pending,
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            _ => return None,
        };
        let evidence = match value.get("evidence") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => v
                .as_str()
                .map(|text| Some(text.trim().to_owned()))
                .or(Some(None)),
        };
        Some((id.to_owned(), status, evidence))
    }

    /// 把一条 `todo_update` delta 按 id 折叠进清单（就地修改）。
    ///
    /// id 找不到就忽略——delta 可能先于 write 到达（乱序回放）或指向已删除
    /// 条目，宁可少改也不错改。
    pub fn apply_update(&mut self, id: &str, status: TodoStatus, evidence: Option<Option<String>>) {
        let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.id.as_deref() == Some(id))
        else {
            return;
        };
        item.status = status;
        if let Some(evidence) = evidence {
            item.evidence = evidence;
        }
    }

    /// `(待办, 进行中, 已完成)`。
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for item in &self.items {
            match item.status {
                TodoStatus::Pending => counts.0 += 1,
                TodoStatus::InProgress => counts.1 += 1,
                TodoStatus::Completed => counts.2 += 1,
            }
        }
        counts
    }

    /// 渲染顺序：进行中 → 待办 → 已完成（沿用 Codex plan cell 的优先级）。
    ///
    /// 稳定排序，所以同状态内保持模型给的原始顺序。
    fn ordered(&self) -> Vec<&TodoItem> {
        let rank = |status: TodoStatus| match status {
            TodoStatus::InProgress => 0u8,
            TodoStatus::Pending => 1,
            TodoStatus::Completed => 2,
        };
        let mut items: Vec<&TodoItem> = self.items.iter().collect();
        items.sort_by_key(|item| rank(item.status));
        items
    }
}

fn todo_item(value: &serde_json::Value) -> Option<TodoItem> {
    let id = todo_id(value.get("id"));
    // `title` 省略是**合法入参**：带既有 id 时后端沿用该条目的原标题（2026-10-04
    // 起）。卡片只有本次入参、看不到上一版清单，所以这里存空串、渲染时退回显示
    // id；常驻面板走 `adapter::current_todo`，那边会沿历史把真标题补回来。
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if title.is_empty() && id.is_none() {
        // 既没标题又没 id：这条指代不了任何东西，按畸形整体回退。
        return None;
    }
    let status = match value.get("status")?.as_str()? {
        "pending" => TodoStatus::Pending,
        "in_progress" => TodoStatus::InProgress,
        "completed" => TodoStatus::Completed,
        _ => return None,
    };
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|field| field.as_str())
            .map(str::trim)
            .filter(|field| !field.is_empty())
            .map(str::to_owned)
    };
    Some(TodoItem {
        id,
        title,
        status,
        evidence: text("evidence"),
    })
}

/// `id` 归一化：后端接受 `"T1"` / `"1"` / `1` 三种写法，这里逐字对齐它的
/// 归一化规则（`parse_todo_id`）。
///
/// 面板要靠 id 去上一版清单里继承标题，两边必须落到同一个键上——各自保留
/// 原样会让 `1` 和 `T1` 变成两个身份，继承随之落空。
fn todo_id(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return None;
            }
            match raw.strip_prefix('T') {
                Some(rest) if rest.parse::<u32>().is_ok() => Some(raw.to_owned()),
                _ => raw.parse::<u32>().ok().map(|number| format!("T{number}")),
            }
        }
        serde_json::Value::Number(number) => number.as_u64().map(|number| format!("T{number}")),
        _ => None,
    }
}

/// ToolBlock 的 V2 view model。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBlock {
    pub name: String,
    pub summary: Option<String>,
    /// `todo_write` 的清单；其余工具恒为 `None`。有值时走专用渲染。
    pub todo: Option<TodoBlock>,
    pub state: ToolState,
    pub output: Option<String>,
    pub diff: Option<String>,
    pub progress: Option<String>,
    pub failure: Option<String>,
    pub duration: Option<Duration>,
    pub bytes: Option<u64>,
    /// 用户显式展开后显示完整正文；默认仍保持终态卡的前后文折叠。
    pub expanded: bool,
    /// 类型化头部；有值时头部正文以它为准，summary 仅作 legacy 兜底。
    pub header: Option<ToolHeader>,
    /// 分离流正文；有值时优先于 `output`（exec 的 stdout/stderr 不再混排）。
    pub streams: Option<ToolStreams>,
    /// 终态退出码（display body/outcome）。`0` 不上屏（成功无需报数）。
    pub exit_code: Option<i32>,
    /// 后端明确告知正文被截断。
    pub truncated: bool,
    /// 行差数字（渲染唯一出口）：终态权威值，或运行中的流式估算。
    pub line_stats: Option<LineStats>,
    /// 结论徽标（后端结构化产出的权威投影）：read 行数 / search 命中数等。
    /// 与正文分离——折叠态先扫「产出了什么」，正文只承载证据预览，不再把
    /// 计数拼进正文首/末行（那会被 3 行预览截掉，还要逐字去重特殊处理）。
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    Thinking {
        text: String,
        duration: Option<Duration>,
        expanded: bool,
    },
    Tool(Box<ToolBlock>),
    System {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptBlock {
    pub id: BlockId,
    pub turn_id: String,
    pub revision: u64,
    pub state: BlockState,
    pub kind: BlockKind,
    /// 权威源 fact 墙钟（epoch ms，v2 信封 `ts_ms`）。`None` = 时间不可知。
    ///
    /// 只有用户回合头会渲染它；其余块保留该字段是为了让上层（消息菜单 / 导出）
    /// 拿到同一个权威值，而不是各自去猜。
    pub at_ms: Option<u64>,
}

impl TranscriptBlock {
    #[cfg(test)]
    pub fn new(id: impl Into<BlockId>, kind: BlockKind) -> Self {
        Self {
            id: id.into(),
            turn_id: String::new(),
            revision: 1,
            state: BlockState::Live,
            kind,
            at_ms: None,
        }
    }

    #[cfg(test)]
    pub fn with_state(mut self, state: BlockState) -> Self {
        self.state = state;
        self
    }

    #[cfg(test)]
    pub fn seal(&mut self) -> bool {
        if self.state != BlockState::Live {
            return false;
        }
        self.state = BlockState::Sealed;
        true
    }

    /// 替换纯文本块内容；工具块不走此入口。
    ///
    /// 封口后拒绝修改，防止 `Sealed` 内容在重放时发生静默变化。
    #[cfg(test)]
    pub fn replace_text(&mut self, value: impl Into<String>) -> bool {
        if self.state != BlockState::Live {
            return false;
        }
        let value = value.into();
        match &mut self.kind {
            BlockKind::User { text }
            | BlockKind::Assistant { text }
            | BlockKind::Thinking { text, .. }
            | BlockKind::System { text } => {
                if *text == value {
                    return false;
                }
                *text = value;
                self.revision = self.revision.saturating_add(1);
                true
            }
            BlockKind::Tool(_) => false,
        }
    }
}

/// 渲染整个 transcript。
pub fn render_transcript(
    blocks: &[TranscriptBlock],
    width: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = usize::from(width.max(MIN_WIDTH as u16));
    let mut lines = Vec::new();
    let mut index = 0;
    while index < blocks.len() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        let group = lookup_group_len(&blocks[index..]);
        if group >= 2 {
            lines.extend(render_lookup_group(
                &blocks[index..index + group],
                width,
                theme,
            ));
            index += group;
        } else {
            lines.extend(render_block(&blocks[index], width, theme));
            index += 1;
        }
    }
    lines
}

/// 渲染单个 block。
pub fn render_block(block: &TranscriptBlock, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let width = width.max(MIN_WIDTH);
    let mut lines = match &block.kind {
        BlockKind::User { text } => render_user(block.at_ms, text, width, theme),
        BlockKind::Assistant { text } => render_assistant(text, width, theme),
        BlockKind::Thinking {
            text,
            duration,
            expanded,
        } => render_thinking(
            text,
            *duration,
            block.state == BlockState::Live,
            *expanded,
            width,
            theme,
        ),
        BlockKind::Tool(tool) => tool_card::render_tool(tool, width, theme),
        BlockKind::System { text } => render_system(text, width, theme),
    };
    if block.state == BlockState::Live && matches!(block.kind, BlockKind::Assistant { .. }) {
        use unicode_width::UnicodeWidthStr;
        let cursor = Span::styled(theme.glyph.cursor.to_string(), fg(theme.accent.assistant));
        let cursor_width = theme.glyph.cursor.width();
        // 流式光标不能突破宽度预算：最后一行已满宽时（表格边框/代码围栏
        // 恰好收敛）另起一行，否则会被 Paragraph 截断成不可见。
        match lines.last_mut() {
            Some(line) if line.width() + cursor_width <= width => line.spans.push(cursor),
            Some(_) => lines.push(Line::from(vec![cursor])),
            None => {}
        }
    }
    lines
}

fn render_user(at_ms: Option<u64>, text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let text = sanitize_text(text);
    let outer = " ".repeat(usize::from(theme.spacing.outer_pad));
    // 时间戳直接来自权威源 fact 墙钟；缺席时**什么都不画**，不用本地时钟兜底
    // （那会让「服务端时间」与「猜的时间」长得一模一样）。
    let stamp = at_ms
        .and_then(format_wall_clock)
        .map(|stamp| format!("{stamp} "))
        .unwrap_or_default();
    let first_prefix = format!("{outer}{stamp}{} ", theme.glyph.user);
    let continuation = " ".repeat(first_prefix.width());
    let mut lines = render_prefixed_text(
        &text,
        width,
        &first_prefix,
        &continuation,
        fg(theme.accent.user),
        fg(theme.text.primary),
    );
    // 发出的文字延续输入带的底色，包括换行后的缩进和行尾空白。
    for line in &mut lines {
        let padding = width.saturating_sub(line.width());
        for span in &mut line.spans {
            span.style = span.style.bg(theme.chrome.composer_bg);
        }
        // Paragraph 不会用 Line 的背景填满行尾，必须显式铺到内容区边界。
        line.spans.push(Span::styled(
            " ".repeat(padding),
            Style::new().bg(theme.chrome.composer_bg),
        ));
        line.style = line.style.bg(theme.chrome.composer_bg);
    }
    lines
}

/// 权威墙钟（epoch ms）→ 本地 `MM-DD HH:MM`。
///
/// **纯函数**：只依赖入参、不含 `now()`，所以渲染缓存键与快照测试都稳定。
pub(crate) fn format_wall_clock(ts_ms: u64) -> Option<String> {
    let utc = chrono::DateTime::from_timestamp_millis(i64::try_from(ts_ms).ok()?)?;
    Some(
        utc.with_timezone(&chrono::Local)
            .format("%m-%d %H:%M")
            .to_string(),
    )
}

fn render_assistant(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let text = sanitize_text(text);
    let prefix = format!("{} ", theme.glyph.assistant);
    let continuation = " ".repeat(prefix.width());
    let body_width = width.saturating_sub(prefix.width()).max(1);
    let body = super::markdown::render(&text, body_width, theme);
    prefix_lines(body, &prefix, &continuation, fg(theme.accent.assistant))
}

fn render_thinking(
    text: &str,
    duration: Option<Duration>,
    live: bool,
    expanded: bool,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let text = sanitize_text(text);
    let prefix = format!("{} ", theme.glyph.thinking);
    let continuation = " ".repeat(prefix.width());
    let mut lines = Vec::new();
    // RingingV3 的块事件不再携带「思考类别」（摘要/加密/抹除）：协议里没有这个
    // 事实，渲染层就不再给思考打任何可信度标签——不知道就不说。
    let tag = "";

    if live {
        lines.push(Line::from(vec![
            Span::styled(prefix.clone(), fg(theme.accent.thinking)),
            Span::styled(format!("Thinking…{tag}"), fg(theme.accent.thinking)),
        ]));
        if let Some(latest) = text.lines().rev().find(|line| !line.trim().is_empty()) {
            let body_width = width.saturating_sub(continuation.width() + 2).max(1);
            for seg in wrap_text(latest, body_width) {
                lines.push(Line::from(vec![
                    Span::styled(continuation.clone(), fg(theme.text.dim)),
                    Span::styled(format!("{} ", theme.glyph.quote), fg(theme.accent.thinking)),
                    Span::styled(seg, fg(theme.text.muted)),
                ]));
            }
        }
    } else {
        let label = duration.map_or_else(
            || "Thought".to_string(),
            |duration| format!("Thought for {}", format_duration(duration)),
        );
        let hint = if text.is_empty() {
            ""
        } else if expanded {
            "（点击收起）"
        } else {
            "（点击展开）"
        };
        lines.push(Line::from(vec![
            Span::styled(prefix, fg(theme.accent.thinking)),
            Span::styled(format!("{label}{tag}{hint}"), fg(theme.text.muted)),
        ]));
        if expanded {
            let body_width = width.saturating_sub(continuation.width() + 2).max(1);
            if text.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled(continuation.clone(), fg(theme.text.dim)),
                    Span::styled("正文不可用", fg(theme.text.dim)),
                ]));
            } else {
                for line in text.lines() {
                    for seg in wrap_text(line, body_width) {
                        lines.push(Line::from(vec![
                            Span::styled(continuation.clone(), fg(theme.text.dim)),
                            Span::styled(
                                format!("{} ", theme.glyph.quote),
                                fg(theme.accent.thinking),
                            ),
                            Span::styled(seg, fg(theme.text.muted)),
                        ]));
                    }
                }
            }
        }
    }
    lines
}


fn render_system(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let text = sanitize_text(text);
    let glyph = theme.glyph.system;
    let style = fg(theme.text.dim);
    let prefix = format!("{glyph} ");
    let continuation = " ".repeat(prefix.width());
    render_prefixed_text(&text, width, &prefix, &continuation, style, style)
}

fn prefix_lines(
    lines: Vec<Line<'static>>,
    first_prefix: &str,
    continuation: &str,
    prefix_style: Style,
) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .enumerate()
        .map(|(idx, line)| {
            let prefix = if idx == 0 { first_prefix } else { continuation };
            let mut spans = Vec::with_capacity(line.spans.len() + 1);
            spans.push(Span::styled(prefix.to_string(), prefix_style));
            spans.extend(line.spans);
            Line::from(spans)
        })
        .collect()
}

fn render_prefixed_text(
    text: &str,
    width: usize,
    first_prefix: &str,
    continuation: &str,
    prefix_style: Style,
    text_style: Style,
) -> Vec<Line<'static>> {
    let prefix_width = first_prefix.width().max(continuation.width());
    let body_width = width.saturating_sub(prefix_width).max(1);
    let segments = wrap_text(text, body_width);
    segments
        .into_iter()
        .enumerate()
        .map(|(idx, seg)| {
            let prefix = if idx == 0 { first_prefix } else { continuation };
            let mut spans = vec![Span::styled(prefix.to_string(), prefix_style)];
            if !seg.is_empty() {
                spans.push(Span::styled(seg, text_style));
            }
            Line::from(spans)
        })
        .collect()
}

fn fg(color: ratatui::style::Color) -> Style {
    Style::new().fg(color)
}

fn sanitize_text(input: &str) -> String {
    strip_ansi_escapes(input)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs_f32();
    if seconds < 10.0 {
        format!("{seconds:.1}s")
    } else if seconds < 60.0 {
        format!("{seconds:.0}s")
    } else {
        let minutes = (duration.as_secs() / 60).max(1);
        let seconds = duration.as_secs() % 60;
        format!("{minutes}m{seconds:02}s")
    }
}


#[cfg(test)]
mod tests;
