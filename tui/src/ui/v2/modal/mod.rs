//! V2 blocking modal 渲染。
//!
//! permission / ask / plan 与确认、路径输入、思考回放统一走 alternate-screen
//! Modal。ask 采用 Grok 式单题分页：一页一个问题，左右切题，上下选选项，
//! Enter 选择并前进，Space 只选择不前进。

use ratatui::Frame;
use ratatui::crossterm::event::MouseButton;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use ask::{ask_rows, draw_ask};

use crate::app::session::{AskPanel, PermissionPanel, option_shortcut_label};
use crate::app::{App, ConfirmAction, ModalHit, Overlay};
use crate::theme::Theme;
use crate::ui::v2::button::{ButtonState, ButtonVisual};
use crate::ui::v2::hit::{
    HitMapBuilder, PointerTarget, VisualAnchor, anchor_region, line_region, z,
};
use crate::ui::v2::route::ModalRoute;

// ───────────────────────── 按钮：状态 → 样式 ─────────────────────────
//
// 鼠标交互的**视觉**只有两档：悬停（底色抬一档）与按下（底色再压一档 + 加粗）。
// 刻意不做动画：终端一帧就是一格一色，做不出平滑过渡，硬做只会闪。
//
// 降级：`terminal` 主题里 `surface.*` 全是 `Color::Reset`（没有底色），只靠背景
// 色会完全看不出反馈，所以**按下额外加 BOLD**——那是该主题下仍可见的最小信号。
// 键盘焦点另走 `▶` 前缀（一直都有），不依赖颜色。

/// 一个按钮的视觉状态由全仓统一的 [`ButtonVisual`] 推导（spec §5.1）。
///
/// 这里只保留弹窗自己的**指针语义状态**；颜色/优先级规则一律在
/// `ui::v2::button` 里，不允许本模块再定义一套。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseState {
    pub hover: Option<ModalHit>,
    pub pressed: Option<ModalHit>,
}

impl MouseState {
    pub fn from_app(app: &App) -> Self {
        Self {
            hover: app.modal_hover,
            pressed: app.modal_pressed,
        }
    }

    /// 某个目标在这一帧的视觉。Modal 的键盘焦点由 `▶` 前缀表达，不靠底色，
    /// 所以 `focused = false`。
    pub fn visual(self, target: ModalHit) -> ButtonVisual {
        ButtonVisual::derive(
            true,
            false,
            self.hover == Some(target),
            self.pressed == Some(target),
        )
    }
}

/// 弹窗按钮的底色：`▶` 前缀已经表达焦点，不需要额外的焦点底色。
fn button_style(visual: ButtonVisual, theme: &Theme) -> Style {
    visual.surface_style(theme, Color::Reset)
}

/// 把整行刷上按钮底色并补空格铺满 `width`。
///
/// 按钮的"块感"来自**整行同底色**；只给文字上色会变成高亮字，不是按钮。
fn button_line(
    spans: Vec<Span<'static>>,
    width: usize,
    visual: ButtonVisual,
    theme: &Theme,
) -> Line<'static> {
    let base = button_style(visual, theme);
    let mut spans: Vec<Span<'static>> = spans
        .into_iter()
        .map(|span| span.patch_style(base))
        .collect();
    let used: usize = spans.iter().map(|span| span.width()).sum();
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), base));
    }
    Line::from(spans)
}

/// 横排按钮的布局：`(矩形, 目标)`。**渲染与命中测试共用**，避免两边各算一次
/// 导致"看着在这里、点着在那里"。
///
/// 每个按钮宽度按 `" {label} "` 算（左右各一格 padding），按钮之间空一格。
fn button_row_rects(specs: &[(&str, ModalHit)], area: Rect) -> Vec<(Rect, ModalHit)> {
    let mut x = area.x;
    let mut out = Vec::with_capacity(specs.len());
    for (label, target) in specs {
        let width = (label.width() as u16).saturating_add(2);
        if x.saturating_add(width) > area.x.saturating_add(area.width) {
            break;
        }
        out.push((
            Rect {
                x,
                y: area.y,
                width,
                height: 1,
            },
            *target,
        ));
        x = x.saturating_add(width).saturating_add(1);
    }
    out
}

/// 画一排按钮，并**同时**把每个按钮登记进当前帧的 HitMap。
///
/// 按下态把文字整体右移一格（右侧被裁掉一格），用**字形位移**模拟下沉——这是
/// 终端里最接近"按下去"的做法。按钮矩形来自 `button_row_rects`，登记用的也是
/// 同一份返回结果，所以"画在哪里"和"能点哪里"不可能各算一套。
fn draw_button_row(
    f: &mut Frame,
    specs: &[(&str, ModalHit)],
    area: Rect,
    clip: Rect,
    theme: &Theme,
    mouse: MouseState,
    hit_map: &mut HitMapBuilder,
) {
    for ((label, target), (rect, _)) in specs.iter().zip(button_row_rects(specs, area)) {
        let visual = mouse.visual(*target);
        // 按下态把文字整体右移一格（右侧被裁掉一格），用字形位移模拟下沉。
        let text = if visual.state() == ButtonState::Pressed {
            format!("  {label} ")
        } else {
            format!(" {label} ")
        };
        let line = button_line(
            vec![Span::styled(text, Style::new().fg(theme.text.primary))],
            usize::from(rect.width),
            visual,
            theme,
        );
        register_modal_region(hit_map, rect, clip, *target, z::MODAL_BUTTON, &line);
        f.render_widget(Paragraph::new(line), rect);
    }
}

/// 登记整屏 Modal 阻断层：点在弹窗外命中 `ModalRoot`，不得穿透到底层。
///
/// `dialog` 是弹窗外框矩形，锚点取它的左上角——`Block` 一定在那里画边框字形，
/// P0-C 的 strict probe 可以在真实 buffer 上验证这个锚点非空。
fn register_modal_root(hit_map: &mut HitMapBuilder, area: Rect, dialog: Rect) {
    if let Some(region) = anchor_region(
        area,
        area,
        PointerTarget::ModalRoot,
        MouseButton::Left,
        true,
        z::MODAL_ROOT,
        VisualAnchor::non_empty(Position::new(dialog.x, dialog.y)),
    ) {
        hit_map.push(region);
    }
}

/// 把一个弹窗语义目标登记进当前帧的 HitMap。
///
/// `rect` / `clip` 必须是绘制阶段正在使用的屏幕绝对坐标；`line` 是这一行真正
/// 渲染的内容，锚点由 [`line_region`] 从它推导。
fn register_modal_region(
    hit_map: &mut HitMapBuilder,
    rect: Rect,
    clip: Rect,
    target: ModalHit,
    z: u16,
    line: &Line<'_>,
) {
    if let Some(region) = line_region(
        rect,
        clip,
        PointerTarget::Modal(target),
        MouseButton::Left,
        true,
        z,
        line,
    ) {
        hit_map.push(region);
    }
}

/// 弹窗里一行的内容 + 它对应的可点目标（`None` = 纯文本）。
struct ModalRow {
    line: Line<'static>,
    target: Option<ModalHit>,
}

// 三个弹窗的外框。**draw 与 hit_test 共用**——各算一次就迟早错位。
//
// 尺寸策略：宽度取「内容舒适宽」与终端可用宽的较小者；高度不再拍一个硬顶
// （旧 ask 的 30 行 / permission 的 22 行会让长内容在 tall 终端上也看不全），
// 而是 min(内容需要, 终端留边后的全部)。内容滚动兜底，超视口必有警示。
const ASK_WIDTH: u16 = 88;
const PERMISSION_WIDTH: u16 = 76;
const CONFIRM_WIDTH: u16 = 64;
const INPUT_WIDTH: u16 = 76;
const THINKING_WIDTH: u16 = 88;

fn ask_rect(area: Rect) -> Rect {
    let width = ASK_WIDTH.min(area.width.saturating_sub(4));
    let height = area.height.saturating_sub(4);
    centered_rect(width, height, area)
}

fn permission_rect(area: Rect) -> Rect {
    let width = PERMISSION_WIDTH.min(area.width.saturating_sub(4));
    let height = area.height.saturating_sub(4);
    centered_rect(width, height, area)
}

/// Modal 的命中不再有独立入口：`draw` 在真实 render 位置把按钮/选项登记进
/// `HitMapBuilder`（P0-B-4 删掉了旧的 `modal::hit_test`），事件只查已发布的
/// `FrameHitMap`。
pub fn draw(
    f: &mut Frame,
    app: &App,
    area: Rect,
    theme: &Theme,
    route: ModalRoute,
    hit_map: &mut HitMapBuilder,
) -> bool {
    match route {
        ModalRoute::Permission => {
            let Some(permission) = app
                .active_session()
                .and_then(|session| session.active_permission())
            else {
                return false;
            };
            draw_permission(
                f,
                permission,
                area,
                theme,
                MouseState::from_app(app),
                hit_map,
            );
        }
        ModalRoute::Ask => {
            let Some(ask) = app
                .active_session()
                .and_then(|session| session.pending_ask.as_ref())
            else {
                return false;
            };
            draw_ask(f, ask, area, theme, MouseState::from_app(app), hit_map);
        }
        ModalRoute::Confirm => {
            let Some(Overlay::Confirm { action }) = app.overlays.last() else {
                return false;
            };
            draw_confirm(f, action, area, theme, hit_map);
        }
        ModalRoute::AttachPath => {
            let Some(Overlay::AttachPath { input, cursor, .. }) = app.overlays.last() else {
                return false;
            };
            draw_input(
                f,
                input,
                *cursor,
                area,
                theme,
                InputSpec {
                    title: "附件路径",
                    prefix: "路径> ",
                    keys: &[("Enter", "上传"), ("Esc", "取消")],
                },
                hit_map,
            );
        }
        ModalRoute::CwdInput => {
            let Some(Overlay::CwdInput { input, cursor }) = app.overlays.last() else {
                return false;
            };
            draw_input(
                f,
                input,
                *cursor,
                area,
                theme,
                InputSpec {
                    title: "新建会话工作区",
                    prefix: "工作区> ",
                    keys: &[("Enter", "确认"), ("Esc", "取消")],
                },
                hit_map,
            );
        }
        ModalRoute::Thinking => {
            let Some(Overlay::Thinking { scroll, body, .. }) = app.overlays.last() else {
                return false;
            };
            draw_thinking(f, *scroll, body, area, theme, hit_map);
        }
    }
    true
}

/// `text` 按 `width` 折行后的行数（与 `wrap_text` 同源，供高度估算）。
fn wrap_count(text: &str, width: usize, prefix: usize) -> usize {
    crate::app::render_line::wrap_text(text, width.saturating_sub(prefix).max(1)).len()
}

/// permission 面板的行布局（渲染与命中测试共用，同 `ask_rows`）。
fn permission_rows(
    panel: &PermissionPanel,
    inner_width: usize,
    theme: &Theme,
    mouse: MouseState,
) -> Vec<ModalRow> {
    let mut rows: Vec<ModalRow> = Vec::new();
    let push = |rows: &mut Vec<ModalRow>, prefix: &str, text: &str, style: Style| {
        let mut lines = Vec::new();
        push_wrapped(&mut lines, prefix, text, inner_width, style);
        rows.extend(
            lines
                .into_iter()
                .map(|line| ModalRow { line, target: None }),
        );
    };
    push(
        &mut rows,
        "工具: ",
        &super::display_tool_name(&panel.tool_name),
        Style::new().fg(theme.accent.tool),
    );
    if let Some(action) = panel.action_summary.as_deref() {
        push(
            &mut rows,
            "执行: ",
            action,
            Style::new().fg(theme.semantic.command),
        );
    }
    if !panel.reason.is_empty() {
        push(
            &mut rows,
            "原因: ",
            &panel.reason,
            Style::new().fg(theme.text.secondary),
        );
    }
    push(
        &mut rows,
        "类别: ",
        &format!("{:?}（影响等级 {}）", panel.category, panel.level),
        Style::new().fg(theme.text.secondary),
    );
    if !panel.consequence.is_empty() {
        push(
            &mut rows,
            "后果: ",
            &panel.consequence,
            Style::new().fg(theme.text.secondary),
        );
    }
    // 路径全量展示：滚动（审计 F1）出现前这里 `take(6)`，第 7 条起的路径
    // 永不显示——用户在信息不完整时按 `a` 盲批。现在超出视口的行由
    // `draw_permission` 的滚动 + 「还有 N 行未显示」提示兜底。
    for path in &panel.paths {
        push(
            &mut rows,
            "路径: ",
            path,
            Style::new().fg(theme.semantic.path),
        );
    }
    rows.push(ModalRow {
        line: Line::default(),
        target: None,
    });
    // 「信任此目录」做成可点行：它本来就是二态开关，鼠标点它比记 `t` 自然。
    let target = ModalHit::PermissionTrust;
    let trust = if panel.trust_folder { "[x]" } else { "[ ]" };
    let spans = vec![
        Span::styled(
            format!(" {trust} 信任此目录"),
            Style::new().fg(if panel.trust_folder {
                theme.accent.success
            } else {
                theme.text.dim
            }),
        ),
        Span::styled(" · t 切换", Style::new().fg(theme.text.dim)),
    ];
    rows.push(ModalRow {
        line: button_line(spans, inner_width, mouse.visual(target), theme),
        target: Some(target),
    });
    rows
}

/// 内容需要的行数（估算）：路径按 1 行、其他字段按折行后的保守值。
/// 估算只用于决定卡片高度，实际渲染仍按真实行向量滚动。
fn permission_content_height(panel: &PermissionPanel, inner_width: usize) -> usize {
    let mut total = 1; // 工具行
    if panel.action_summary.is_some() {
        total += wrap_count(
            &panel.action_summary.clone().unwrap_or_default(),
            inner_width,
            4,
        );
    }
    if !panel.reason.is_empty() {
        total += wrap_count(&panel.reason, inner_width, 4);
    }
    total += 1; // 类别行
    if !panel.consequence.is_empty() {
        total += wrap_count(&panel.consequence, inner_width, 4);
    }
    total += panel.paths.len();
    total += 1; // 空行
    total += 1; // 信任开关
    total
}

fn draw_permission(
    f: &mut Frame,
    panel: &PermissionPanel,
    area: Rect,
    theme: &Theme,
    mouse: MouseState,
    hit_map: &mut HitMapBuilder,
) {
    let max_rect = permission_rect(area);
    if max_rect.width < 8 || max_rect.height < 5 {
        return;
    }
    let inner_width = usize::from(max_rect.width.saturating_sub(2));
    let content_needed = permission_content_height(panel, inner_width);
    let footer_rows = 1usize;
    // 卡片高度 = 边框 2 + 内容 + footer，向终端可用高度收口。
    let card_height = (content_needed + footer_rows + 2)
        .min(usize::from(max_rect.height))
        .max(5) as u16;
    let rect = centered_rect(max_rect.width, card_height, area);
    register_modal_root(hit_map, area, rect);
    f.render_widget(Clear, rect);
    f.render_widget(
        card(
            &format!("⚠ 工具权限 · {:?} · level {}", panel.risk, panel.level),
            Style::new().fg(theme.semantic.warning),
        ),
        rect,
    );
    let inner = inner_rect(rect);
    let [content_area, footer_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let rows = permission_rows(panel, usize::from(content_area.width), theme, mouse);
    // 滚动（审计 F1）：permission 面板的内容（命令摘要、路径、后果说明）全部
    // 来自模型侧，**看到的不等于批准的**，所以超出视口的行不许静默裁剪——
    // 键盘可滚（j/k/↑↓/PgUp/PgDn/滚轮），footer 常驻「还有 N 行未显示」警示。
    let total = rows.len();
    let visible = usize::from(content_area.height);
    let max_scroll = total.saturating_sub(visible);
    let scroll = panel.scroll.min(max_scroll);
    let hidden_below = total.saturating_sub(scroll + visible);
    for (offset, row) in rows.iter().skip(scroll).take(visible).enumerate() {
        let Some(target) = row.target else {
            continue;
        };
        let row_rect = Rect {
            x: content_area.x,
            y: content_area.y.saturating_add(offset as u16),
            width: content_area.width,
            height: 1,
        };
        register_modal_region(
            hit_map,
            row_rect,
            content_area,
            target,
            z::MODAL_CONTENT,
            &row.line,
        );
    }
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .skip(scroll)
        .take(visible)
        .map(|row| row.line)
        .collect();
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        content_area,
    );
    draw_scroll_edge(f, content_area, scroll, visible, total);
    // 三个作用域都必须可点：只给「批准」一个按钮，等于让鼠标用户永远只能拿到
    // 最小授权（键盘 1/2/3 却有三档），两套输入会走向不同策略。
    let specs = [
        ("1 仅本次", ModalHit::PermissionApprove),
        ("2 本会话", ModalHit::PermissionApproveSession),
        ("3 持久", ModalHit::PermissionApprovePersistent),
        ("d/Esc 拒绝", ModalHit::PermissionDeny),
    ];
    let rects = button_row_rects(&specs, footer_area);
    draw_button_row(f, &specs, footer_area, inner, theme, mouse, hit_map);
    // 滚动提示留在按钮右边（不可点）。有内容被裁掉时用警示色 + 加粗——
    // 这是「别急着批」的信号；滚到底后降级为普通滚动提示。
    let used_end = rects
        .last()
        .map(|(rect, _)| rect.x.saturating_add(rect.width).saturating_add(1))
        .unwrap_or(footer_area.x);
    let right = footer_area.x.saturating_add(footer_area.width);
    if used_end < right {
        let hint_area = Rect {
            x: used_end,
            y: footer_area.y,
            width: right.saturating_sub(used_end),
            height: 1,
        };
        let hint = if hidden_below > 0 {
            Line::from(Span::styled(
                format!(" ⚠ 还有 {hidden_below} 行未显示 · ↑↓/PgDn 滚动"),
                Style::new()
                    .fg(theme.semantic.warning)
                    .add_modifier(Modifier::BOLD),
            ))
        } else if max_scroll > 0 {
            footer(&[("↑↓/PgUp/PgDn", "滚动")], theme)
        } else {
            return;
        };
        f.render_widget(Paragraph::new(hint), hint_area);
    }
}

fn draw_confirm(
    f: &mut Frame,
    action: &ConfirmAction,
    area: Rect,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let (title, body) = match action {
        ConfirmAction::DeleteSession(session_id) => (
            "确认删除",
            format!("彻底删除会话 {session_id}？磁盘数据不可恢复。"),
        ),
        ConfirmAction::ArchiveSession(session_id) => {
            ("确认归档", format!("归档会话 {session_id}？"))
        }
        ConfirmAction::CloseTab(session_id) => (
            "确认关闭",
            format!("关闭标签 {session_id}？会话仍保留在列表中。"),
        ),
        ConfirmAction::UndoTurn { turn_id, .. } => (
            "确认撤销",
            format!("撤销回合 {turn_id} 及其后的全部对话？工具副作用不会回滚。"),
        ),
        ConfirmAction::ExportOverwrite { path, .. } => (
            "确认导出",
            format!(
                "写入 {}？目标已存在或位于隐藏路径，且导出内容包含模型输出（模型可能正引导你写到这里）。覆盖不可恢复。",
                path.display()
            ),
        ),
    };
    let rect = centered_rect(CONFIRM_WIDTH.min(area.width.saturating_sub(4)), 8, area);
    if rect.width < 8 || rect.height < 5 {
        return;
    }
    register_modal_root(hit_map, area, rect);
    f.render_widget(Clear, rect);
    f.render_widget(card(title, Style::new().fg(theme.semantic.warning)), rect);
    let inner = inner_rect(rect);
    // 正文折行：长路径（ExportOverwrite）在 64 列卡里不折行会被 Paragraph
    // 横向裁掉，用户确认的是半句话。
    let mut lines = Vec::new();
    push_wrapped(
        &mut lines,
        "",
        &body,
        usize::from(inner.width),
        Style::new().fg(theme.text.primary),
    );
    lines.push(Line::default());
    lines.push(footer(&[("y", "确认"), ("n/Esc", "取消")], theme));
    f.render_widget(Paragraph::new(lines), inner);
}

struct InputSpec<'a> {
    title: &'a str,
    prefix: &'a str,
    keys: &'a [(&'a str, &'a str)],
}

fn draw_input(
    f: &mut Frame,
    input: &[char],
    cursor: usize,
    area: Rect,
    theme: &Theme,
    spec: InputSpec<'_>,
    hit_map: &mut HitMapBuilder,
) {
    let rect = centered_rect(INPUT_WIDTH.min(area.width.saturating_sub(4)), 7, area);
    if rect.width < 8 || rect.height < 5 {
        return;
    }
    register_modal_root(hit_map, area, rect);
    f.render_widget(Clear, rect);
    f.render_widget(
        card(spec.title, Style::new().fg(theme.chrome.border_active)),
        rect,
    );
    let inner = inner_rect(rect);
    let cursor = cursor.min(input.len());
    let before: String = input[..cursor].iter().collect();
    let before_width = before.width();
    let at = input
        .get(cursor)
        .map(|ch| ch.to_string())
        .unwrap_or_else(|| " ".into());
    let line = Line::from(vec![
        Span::styled(spec.prefix, Style::new().fg(theme.accent.user)),
        Span::styled(before, Style::new().fg(theme.text.primary)),
        Span::styled(
            at,
            Style::new()
                .fg(theme.text.primary)
                .add_modifier(Modifier::REVERSED),
        ),
    ]);
    let footer_line = footer(spec.keys, theme);
    f.render_widget(
        Paragraph::new(vec![line, Line::default(), footer_line]),
        inner,
    );
    let x = inner
        .x
        .saturating_add(spec.prefix.width() as u16)
        .saturating_add(before_width as u16);
    if x < inner.x.saturating_add(inner.width) {
        f.set_cursor_position((x, inner.y));
    }
}

fn draw_thinking(
    f: &mut Frame,
    scroll: usize,
    body: &str,
    area: Rect,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let rect = centered_rect(
        THINKING_WIDTH.min(area.width.saturating_sub(4)),
        area.height.saturating_sub(6),
        area,
    );
    if rect.width < 8 || rect.height < 5 {
        return;
    }
    register_modal_root(hit_map, area, rect);
    f.render_widget(Clear, rect);
    f.render_widget(
        card(
            "思考回放 · 当前回合",
            Style::new().fg(theme.accent.thinking),
        ),
        rect,
    );
    let inner = inner_rect(rect);
    let raw_lines: Vec<&str> = body.lines().collect();
    let start = scroll.min(raw_lines.len().saturating_sub(1));
    let mut lines = Vec::new();
    'outer: for raw in raw_lines.iter().skip(start) {
        for segment in crate::app::render_line::wrap_text(raw, usize::from(inner.width)) {
            if lines.len() >= usize::from(inner.height) {
                break 'outer;
            }
            lines.push(Line::from(Span::styled(
                segment,
                Style::new().fg(theme.text.secondary),
            )));
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "（无内容）",
            Style::new().fg(theme.text.dim),
        )));
    }
    lines.push(footer(
        &[("↑↓/PgUp/PgDn", "滚动"), ("e", "$PAGER"), ("Esc", "关闭")],
        theme,
    ));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn inner_rect(rect: Rect) -> Rect {
    Rect {
        x: rect.x.saturating_add(1),
        y: rect.y.saturating_add(1),
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    }
}

/// 统一卡片外观：圆角边框 + 标题（借鉴 Codex 的单层 surface 卡 + Grok 的
/// modal chrome，去掉全屏感）。`border` 按语义选：授权=警示色、提问=激活色。
///
/// 四角字形来自 `theme.border.rounded`（主题纪律：所有符号出自 Theme）——
/// ConHost/CP437 等老终端没有 `╭╮╰╯`，主题层负责退回 `┌┐└┘`。
/// 设置卡片复用 [`settings_card_block`]，本函数只负责加标题空格。
fn card(title: &str, border: Style) -> Block<'static> {
    settings_card_block(format!(" {title} "), border)
}

/// 卡片 Block：字形出自 `Theme::border.rounded`，颜色由调用方按语义给。
pub fn settings_card_block(title: impl Into<String>, border: Style) -> Block<'static> {
    let glyphs: &'static str = Theme::current().border.rounded;
    // token 契约：七段「╭─╮│╰─╯」= 左上/顶/右上/竖/左下/底/右下；段数不对
    // 时整体退回 ratatui 的 plain 集（老终端安全字形）。
    let offsets: Vec<usize> = glyphs
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(glyphs.len()))
        .collect();
    let segments: [&'static str; 7] = if offsets.len() == 8 {
        let mut iter = offsets.windows(2).map(|w| &glyphs[w[0]..w[1]]);
        [
            iter.next().unwrap_or("┌"),
            iter.next().unwrap_or("─"),
            iter.next().unwrap_or("┐"),
            iter.next().unwrap_or("│"),
            iter.next().unwrap_or("└"),
            iter.next().unwrap_or("─"),
            iter.next().unwrap_or("┘"),
        ]
    } else {
        ["┌", "─", "┐", "│", "└", "─", "┘"]
    };
    let [tl, top, tr, v, bl, bottom, br] = segments;
    Block::new()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::Set {
            top_left: tl,
            top_right: tr,
            bottom_left: bl,
            bottom_right: br,
            vertical_left: v,
            vertical_right: v,
            horizontal_top: top,
            horizontal_bottom: bottom,
        })
        .border_style(border)
        .title(title.into())
}

/// 卡片右上角的溢出徽标（如 `▼12`）：画在顶边框上，与左侧标题同排。
/// 徽标不是命中目标，只做视觉。
fn draw_badge(f: &mut Frame, rect: Rect, text: &str, style: Style) {
    let width = text.width() as u16;
    // 顶边框两端是圆角字形 + 左侧标题，中间不够宽就放弃。
    if rect.width < width + 8 {
        return;
    }
    let x = rect.right().saturating_sub(1).saturating_sub(width);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(text.to_owned(), style))),
        Rect::new(x, rect.y, width, 1),
    );
}

/// 内容区右缘的滚动位置指示：`▲` = 上方还有，`▼N` = 下面还有 N 行。
/// Codex 审批卡的 header elision、Grok 卡片的滚动条都是同一个意图——
/// 「看不见 ≠ 没了」必须可见。这里用最省宽度的方式贴在右缘。
fn draw_scroll_edge(f: &mut Frame, content: Rect, scroll: usize, visible: usize, total: usize) {
    if content.width == 0 || content.height == 0 || total <= visible {
        return;
    }
    let col = content.right().saturating_sub(1);
    let buf = f.buffer_mut();
    if scroll > 0 {
        buf[(col, content.y)].set_symbol("▲");
    }
    if scroll + visible < total {
        buf[(col, content.bottom().saturating_sub(1))].set_symbol("▼");
    }
}

mod ask;

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

fn push_wrapped(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    text: &str,
    width: usize,
    style: Style,
) {
    let wrapped = crate::app::render_line::wrap_text(text, width.saturating_sub(prefix.width()));
    for (index, segment) in wrapped.into_iter().enumerate() {
        let prefix = if index == 0 {
            prefix.to_owned()
        } else {
            " ".repeat(prefix.width())
        };
        out.push(Line::from(vec![
            Span::styled(prefix, Style::new()),
            Span::styled(segment, style),
        ]));
    }
}

fn footer(keys: &[(&str, &str)], theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (key, description)) in keys.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", Style::new().fg(theme.text.dim)));
        }
        spans.push(Span::styled(
            (*key).to_owned(),
            Style::new()
                .fg(theme.accent.user)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {description}"),
            Style::new().fg(theme.text.dim),
        ));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests;
