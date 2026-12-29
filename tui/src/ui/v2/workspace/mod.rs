//! V2 alternate-screen Workspace。
//!
//! Workspace 只负责管理面与只读观测；正文历史由 V2 fullscreen Agent View
//! 自己持有，因此这里不维护终端 scrollback。

#[cfg(test)]
use crate::protocol::MemberBackend;
use ratatui::Frame;
use ratatui::crossterm::event::MouseButton;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::remote::{RemoteField, RemoteState};
use crate::app::render_line::edit_window;
use crate::app::settings::{FieldKind, ROWS, SettingsState};
use crate::app::transcript_view::TimelineTurnState;
use crate::app::{App, ManagerRow, Overlay, WorkspaceHit, WorkspacePick, WorkspacePickAction};
use crate::protocol::ConfigDto;
use crate::theme::Theme;
use crate::ui::v2::adapter;
use crate::ui::v2::button::{ButtonState, ButtonVisual};
use crate::ui::v2::hit::{HitMapBuilder, PointerTarget, line_region, z};
use crate::ui::v2::route::WorkspaceRoute;
use crate::ui::v2::transcript::render_transcript;

mod account;
mod help;
mod history;
mod remote;
mod roster;
mod sessions;
mod settings;

pub use account::draw_account_card;
pub use settings::draw_settings_card;
#[cfg(test)]
use settings::settings_lines;

pub fn draw(
    f: &mut Frame,
    app: &App,
    route: &WorkspaceRoute,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let area = f.area();
    f.render_widget(Clear, area);
    f.render_widget(
        Block::default().style(Style::new().bg(theme.surface.base).fg(theme.text.primary)),
        area,
    );

    let [header, body, footer] = workspace_areas(area);

    f.render_widget(Paragraph::new(header_line(route, app, theme)), header);
    match route {
        WorkspaceRoute::Sessions {
            selected,
            show_archived,
            pick,
        } => sessions::draw_sessions(
            f,
            app,
            body,
            sessions::SessionsView {
                selected: *selected,
                show_archived: *show_archived,
                pick: *pick,
            },
            theme,
            hit_map,
        ),
        // 设置不再走全屏 Workspace：Overlay::Settings 在 terminal::agent::draw
        // 里被拦截成居中卡片（draw_settings_card），不会进入这里。
        WorkspaceRoute::Settings => {}
        // 账号面板同款：居中卡片（draw_account_card），不是全屏页。
        WorkspaceRoute::Account => {}
        WorkspaceRoute::Remote => remote::draw_remote(f, app, body, theme),
        WorkspaceRoute::Help => help::draw_help(f, body, theme),
        WorkspaceRoute::History {
            selected,
            detail,
            scroll,
        } => history::draw_history(
            f,
            app,
            body,
            history::HistoryView {
                selected: *selected,
                detail: *detail,
                scroll: *scroll,
            },
            theme,
            hit_map,
        ),
        WorkspaceRoute::Todo => roster::draw_todo(f, app, body, theme, hit_map),
        WorkspaceRoute::Subagents { selected, filter } => {
            roster::draw_subagents(f, app, body, *selected, filter, theme, hit_map)
        }
        WorkspaceRoute::Subagent { session_id } => roster::draw_subagent(f, app, body, session_id, theme),
    }
    let back = workspace_visual(app, WorkspaceHit::Back, false);
    let line = footer_line(route, theme, back);
    register_workspace_region(
        hit_map,
        footer_back_area(footer),
        footer,
        WorkspaceHit::Back,
        z::WORKSPACE_FOOTER,
        &line,
    );
    f.render_widget(Paragraph::new(line), footer);
}

/// 把一个 Workspace 语义目标登记进当前帧的 HitMap。
///
/// `rect` / `clip` 必须来自绘制阶段正在使用的布局；`line` 是真正渲染的那一行，
/// 锚点由 [`line_region`] 从它推导。
fn register_workspace_region(
    hit_map: &mut HitMapBuilder,
    rect: Rect,
    clip: Rect,
    target: WorkspaceHit,
    z: u16,
    line: &Line<'_>,
) {
    if let Some(region) = line_region(
        rect,
        clip,
        PointerTarget::Workspace(target),
        MouseButton::Left,
        true,
        z,
        line,
    ) {
        hit_map.push(region);
    }
}

/// body 内第 `offset` 行的整宽矩形。
fn row_rect(area: Rect, offset: usize) -> Rect {
    Rect {
        x: area.x,
        y: area.y.saturating_add(offset as u16),
        width: area.width,
        height: 1,
    }
}

fn header_line(route: &WorkspaceRoute, app: &App, theme: &Theme) -> Line<'static> {
    let (title, meta) = match route {
        WorkspaceRoute::Sessions { show_archived, .. } => (
            "Sessions",
            if let Some(cwd) = app.session_cwd_filter.as_deref() {
                format!(
                    "当前工作区 · {} (按 c 显示全部)",
                    crate::app::truncate_str(cwd, 36)
                )
            } else if *show_archived {
                "全部工作区 · 含归档 (按 c 仅看当前)".to_owned()
            } else {
                "全部工作区 · 活动会话 (按 c 仅看当前)".to_owned()
            },
        ),
        WorkspaceRoute::Settings => ("Settings", "daemon 配置".to_owned()),
        WorkspaceRoute::Account => ("Account", "账号登录与用量".to_owned()),
        WorkspaceRoute::Remote => ("Remote", "远端 daemon 与设备配对".to_owned()),
        WorkspaceRoute::Help => ("Help", "按键与斜杠命令".to_owned()),
        WorkspaceRoute::History {
            selected, detail, ..
        } => (
            "History",
            if *detail {
                format!("第 {} 回合详情", selected + 1)
            } else {
                let total = app
                    .active_session()
                    .map(|s| s.timeline.turns.len())
                    .unwrap_or(0);
                format!("{} 个回合（当前窗口）", total)
            },
        ),
        WorkspaceRoute::Todo => (
            "Workspace",
            app.active_session()
                .and_then(|s| s.display_model())
                .unwrap_or_else(|| "no model".to_owned()),
        ),
        WorkspaceRoute::Subagents { filter, .. } => {
            let (agents, unread, revision, fact_seq) = app
                .active_team_state()
                .map(|team| {
                    (
                        team.roster(Some(filter)).len(),
                        team.inbox().len(),
                        team.revision(),
                        team.last_fact_seq(),
                    )
                })
                .unwrap_or((0, 0, 0, 0));
            let filter = if filter.is_empty() {
                String::new()
            } else {
                format!(" · filter {filter}")
            };
            (
                "Subagents",
                format!("{agents} agents · {unread} unread · r{revision}/f{fact_seq}{filter}"),
            )
        }
        WorkspaceRoute::Subagent { session_id } => ("Subagent", session_id.clone()),
    };
    Line::from(vec![
        Span::styled(
            " QAQH ",
            Style::new()
                .fg(theme.accent.assistant)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("/ ", Style::new().fg(theme.text.dim)),
        Span::styled(
            title,
            Style::new()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  · {meta}"), Style::new().fg(theme.text.dim)),
    ])
}

fn footer_line(route: &WorkspaceRoute, theme: &Theme, back: ButtonVisual) -> Line<'static> {
    let hint = match route {
        WorkspaceRoute::Sessions { .. } => {
            "↑↓ 选择 · Enter 打开 · n 新建 · m 移动归属 · M 迁运行目录 · C 注册工作区 · x 归档 · u 恢复 · D 删除 · a 归档显示 · c 工作区过滤 · r 刷新"
        }
        WorkspaceRoute::Settings => "↑↓ 选择 · Enter 编辑/应用 · ←→ 切换 · s 保存 · r 刷新",
        WorkspaceRoute::Account => "l 登录 · c 取消 · x 登出 · r 刷新 · u 用量 · Esc 关闭",
        WorkspaceRoute::Remote => {
            "Tab 切字段 · Enter 编辑/执行 · 1 连接 2 配对 · r 刷新设备 · x 吊销 · Esc 关闭"
        }
        WorkspaceRoute::Help => "返回 Agent View",
        WorkspaceRoute::History { detail, .. } => {
            if *detail {
                "PgUp/PgDn 滚动 · e 导出此回合"
            } else {
                "↑↓ 选择回合 · Enter 查看 · PgUp/PgDn 翻页"
            }
        }
        WorkspaceRoute::Todo => "PgUp/PgDn 滚动 · F6 详情",
        WorkspaceRoute::Subagents { .. } => {
            "↑↓/j/k 选择 · Enter 直聊 · o 观测 · 输入 name 过滤 · r 刷新"
        }
        WorkspaceRoute::Subagent { .. } => {
            "Ctrl+↓ 返回父会话 · PgUp/PgDn 滚动 · Ctrl+Home/End 顶部/底部"
        }
    };
    Line::from(vec![
        Span::styled(BACK_LABEL, back.surface_style(theme, Color::Reset)),
        Span::styled(format!(" {hint}"), Style::new().fg(theme.text.dim)),
    ])
}

const BACK_LABEL: &str = " [ ← 返回 ] ";

fn workspace_areas(area: Rect) -> [Rect; 3] {
    Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area)
}

fn footer_back_area(footer: Rect) -> Rect {
    Rect {
        width: (BACK_LABEL.width() as u16).min(footer.width),
        ..footer
    }
}

/// 一行 / 一个按钮在这一帧的视觉。
///
/// 颜色与优先级规则统一在 `ui::v2::button`（spec §5），这里只把"指针语义状态"
/// 翻成 `ButtonVisual`。`focused` 是调用方的选中/焦点语义（列表行是 selected）。
/// 会话标题（未命名时用 id 尾段兜底，与首页/侧栏同口径）。
fn session_title(summary: &crate::protocol::SessionSummary) -> String {
    summary
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| summary.session_id.as_str().to_owned())
}

fn workspace_visual(app: &App, target: WorkspaceHit, focused: bool) -> ButtonVisual {
    ButtonVisual::derive(
        true,
        focused,
        app.workspace_hover == Some(target),
        app.workspace_pressed == Some(target),
    )
}

fn list_window(count: usize, height: u16, selected: usize) -> (usize, usize) {
    let height = usize::from(height).max(1);
    if count == 0 {
        return (0, 0);
    }
    let selected = selected.min(count.saturating_sub(1));
    let start = selected
        .saturating_sub(height.saturating_sub(1) / 2)
        .min(count.saturating_sub(height));
    (start, selected)
}

/// 居中卡片的几何（宽高已定）。
fn centered_card_rect(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

fn visible_lines(
    lines: &[Line<'static>],
    height: u16,
    follow: bool,
    offset: usize,
) -> Vec<Line<'static>> {
    let top = viewport_top(lines.len(), height, follow, offset);
    lines
        .iter()
        .skip(top)
        .take(usize::from(height).max(1))
        .cloned()
        .collect()
}

fn viewport_top(total: usize, height: u16, follow: bool, offset: usize) -> usize {
    let height = usize::from(height).max(1);
    if follow {
        total.saturating_sub(height)
    } else {
        total
            .saturating_sub(height)
            .saturating_sub(offset.min(total))
    }
}

fn push_wrapped(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    text: &str,
    width: usize,
    style: Style,
) {
    let prefix_width = prefix.width();
    for (index, segment) in
        crate::app::render_line::wrap_text(text, width.saturating_sub(prefix_width).max(1))
            .into_iter()
            .enumerate()
    {
        let prefix = if index == 0 {
            prefix.to_owned()
        } else {
            " ".repeat(prefix_width)
        };
        out.push(Line::from(vec![
            Span::styled(prefix, Style::new()),
            Span::styled(segment, style),
        ]));
    }
}

fn fit_width(value: &str, max_width: usize) -> String {
    if value.width() <= max_width {
        return value.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0usize;
    for ch in value.chars() {
        let width = ch.width().unwrap_or(0);
        if used.saturating_add(width) > max_width.saturating_sub(1) {
            break;
        }
        result.push(ch);
        used = used.saturating_add(width);
    }
    result.push('…');
    result
}

fn pad_width(value: &str, width: usize) -> String {
    let current = value.width();
    if current >= width {
        value.to_owned()
    } else {
        format!("{value}{}", " ".repeat(width - current))
    }
}

#[cfg(test)]
mod tests;
