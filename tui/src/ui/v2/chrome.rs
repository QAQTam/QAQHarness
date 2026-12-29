//! 现代 `v27.0` TUI 视觉壳层：顶部上下文面包屑栏、A2UI 停靠卡片与品牌首屏组件。

use ratatui::Frame;
use ratatui::crossterm::event::MouseButton;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::session::SessionState;
use crate::app::sidebar_ops::display_title;
use crate::app::{App, anim};
use crate::protocol::{ActivityState, GoalStatus, ToolMode};
use crate::theme::Theme;
use crate::ui::v2::a2ui::{A2uiSurfaceUiState, surface_to_lines};
use crate::ui::v2::button::ButtonVisual;
use crate::ui::v2::fullscreen::{ChromeButton, FullscreenState};
use crate::ui::v2::hit::{
    AgentTarget, HitMapBuilder, PointerTarget, VisualAnchor, anchor_region, z,
};
use crate::ui::v2::sidebar::fit_width;

const A2UI_MAX_BODY_ROWS: usize = 8;

/// 会话顶栏高度（1 行面包屑）。
pub fn session_header_height(area: Rect) -> u16 {
    u16::from(area.height >= 4 && area.width >= 30)
}

fn chrome_btn_visual(pointer: &FullscreenState, btn: ChromeButton, active: bool) -> ButtonVisual {
    ButtonVisual::derive(
        true,
        active,
        pointer.hovered_button == Some(btn),
        pointer.pressed_button == Some(btn),
    )
}

fn mode_badge(mode_label: &str, theme: &Theme) -> (&'static str, ratatui::style::Color) {
    match mode_label {
        "ptc" => ("[PTC]", theme.accent.tool),
        "core" => ("[CORE]", theme.semantic.plan),
        "custom" => ("[CUSTOM]", theme.semantic.warning),
        _ => ("[STD]", theme.text.secondary),
    }
}

pub fn mode_color(mode_label: &str, theme: &Theme) -> ratatui::style::Color {
    mode_badge(mode_label, theme).1
}

pub fn tool_mode_from_label_or_default(label: &str) -> ToolMode {
    match label {
        "core" => ToolMode::Core,
        "custom" => ToolMode::Custom,
        "ptc" => ToolMode::Ptc,
        _ => ToolMode::Standard,
    }
}

/// 绘制会话顶部上下文栏（对齐 Desktop TitleBar 面包屑 + 侧栏/模式胶囊）。
pub fn draw_session_header(
    frame: &mut Frame,
    app: &App,
    session: &SessionState,
    area: Rect,
    theme: &Theme,
    pointer: &FullscreenState,
    hit_map: &mut HitMapBuilder,
) {
    if area.height == 0 || area.width < 12 {
        return;
    }
    let width = usize::from(area.width);
    let toggle_label = if app.sidebar.open { "[◧]" } else { "[▸]" };
    let toggle_vis = chrome_btn_visual(pointer, ChromeButton::ToggleSidebar, app.sidebar.open);
    let toggle_x = area.x.saturating_add(1);
    let toggle_w = u16::try_from(toggle_label.width()).unwrap_or(0);

    let (mode_label, mode_color) = mode_badge(&session.tool_mode, theme);
    let mode_vis = chrome_btn_visual(
        pointer,
        ChromeButton::CycleMode,
        tool_mode_from_label_or_default(&session.tool_mode) == ToolMode::Ptc,
    );
    let mode_w = u16::try_from(mode_label.width()).unwrap_or(0);
    let mode_x = area
        .x
        .saturating_add(area.width)
        .saturating_sub(mode_w + 1);

    if toggle_x.saturating_add(toggle_w).saturating_add(2) < mode_x {
        if let Some(region) = anchor_region(
            Rect::new(toggle_x, area.y, toggle_w, 1),
            area,
            PointerTarget::Agent(AgentTarget::ToggleSidebar),
            MouseButton::Left,
            true,
            z::AGENT_SIDEBAR_ROW,
            VisualAnchor::non_empty(Position::new(toggle_x, area.y)),
        ) {
            hit_map.push(region);
        }
        if let Some(region) = anchor_region(
            Rect::new(mode_x, area.y, mode_w, 1),
            area,
            PointerTarget::Agent(AgentTarget::CycleMode),
            MouseButton::Left,
            true,
            z::AGENT_SIDEBAR_ROW,
            VisualAnchor::non_empty(Position::new(mode_x, area.y)),
        ) {
            hit_map.push(region);
        }
    }

    let (dot, dot_color) = match session.activity {
        Some(ActivityState::Running) => (anim::claude_spinner_glyph(anim::frame_now()), theme.accent.running),
        Some(ActivityState::WaitingUser) => ("◆", theme.semantic.warning),
        Some(ActivityState::Cancelling) => ("✖", theme.accent.error),
        Some(ActivityState::Idle) | None => {
            if session.streaming.is_some() {
                (anim::claude_spinner_glyph(anim::frame_now()), theme.accent.running)
            } else {
                ("●", theme.accent.success)
            }
        }
    };

    let ws_tail = app
        .session_list_cache
        .iter()
        .find(|s| s.session_id.as_str() == session.session_id)
        .and_then(|s| s.workspace_id.as_ref())
        .and_then(|wid| app.workspaces.iter().find(|w| w.id == *wid))
        .map(|w| {
            if w.title.trim().is_empty() {
                w.path.rsplit(['/', '\\']).next().unwrap_or(&w.path).to_owned()
            } else {
                w.title.clone()
            }
        });

    let title = app
        .session_list_cache
        .iter()
        .find(|s| s.session_id.as_str() == session.session_id)
        .map(display_title)
        .or_else(|| session.title.clone())
        .unwrap_or_else(|| session.session_id.clone());

    let tabs_badge = if app.tabs.len() > 1 {
        format!(" {}/{} ", app.active + 1, app.tabs.len())
    } else {
        String::new()
    };

    let goal_text = session.goal.as_ref().map(|g| {
        let icon = match g.status {
            GoalStatus::Complete => "✓",
            GoalStatus::Paused => "⏸",
            GoalStatus::Blocked | GoalStatus::UsageLimited | GoalStatus::BudgetLimited => "!",
            GoalStatus::Active => "◎",
        };
        format!(" {icon} {}", crate::app::truncate_str(&g.objective, 18))
    });

    let mut left_spans = vec![
        Span::styled(" ", Style::new()),
        Span::styled(
            toggle_label,
            toggle_vis
                .surface_style(theme, theme.surface.light)
                .fg(theme.text.secondary),
        ),
        Span::styled(format!(" {dot} "), Style::new().fg(dot_color)),
    ];

    let fixed_right = tabs_badge.width() + mode_label.width() + 1;
    let fixed_left = 1 + toggle_label.width() + 3;
    let mut avail = width.saturating_sub(fixed_left + fixed_right);

    if let Some(ws) = ws_tail
        && avail > 12
    {
        let ws_fit = fit_width(&ws, (avail / 3).max(6));
        avail = avail.saturating_sub(ws_fit.width() + 3);
        left_spans.push(Span::styled(ws_fit, Style::new().fg(theme.text.dim)));
        left_spans.push(Span::styled(" / ", Style::new().fg(theme.text.dim)));
    }

    let goal_reserve = goal_text
        .as_ref()
        .filter(|g| avail > g.width() + 10)
        .map_or(0, |g| g.width() + 1);
    let title_fit = fit_width(&title, avail.saturating_sub(goal_reserve).max(4));
    left_spans.push(Span::styled(
        title_fit,
        Style::new()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD),
    ));

    if let Some(goal) = goal_text
        && goal_reserve > 0
    {
        left_spans.push(Span::styled(
            format!(" ·{goal}"),
            Style::new().fg(theme.accent.assistant),
        ));
    }

    let left_used: usize = left_spans.iter().map(|s| s.content.width()).sum();
    let pad = width.saturating_sub(left_used + fixed_right);
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), Style::new()));
    }
    if !tabs_badge.is_empty() {
        left_spans.push(Span::styled(tabs_badge, Style::new().fg(theme.text.dim)));
    }
    left_spans.push(Span::styled(
        mode_label,
        mode_vis
            .surface_style(theme, theme.surface.light)
            .fg(mode_color)
            .add_modifier(Modifier::BOLD),
    ));
    left_spans.push(Span::styled(" ", Style::new()));

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::new().bg(theme.surface.light)),
        area,
    );
}

/// A2UI 停靠卡片渲染结果及交互命中列位置。
pub struct A2uiDockOutput {
    pub lines: Vec<Line<'static>>,
    /// 相对第 0 行的 `(x_offset, width)`，对应 `[▾ 收起]` / `[▸ 展开]`。
    pub toggle_span: Option<(u16, u16)>,
    /// 相对第 0 行的 `(x_offset, width)`，对应 `[1/N]` 切换胶囊。
    pub cycle_span: Option<(u16, u16)>,
}

/// 把 `session.surfaces` 投影成对话上沿可交互停靠面板。
pub fn compose_a2ui_panel(
    app: &App,
    session: &SessionState,
    width: u16,
    max_rows: usize,
    ui_state: &A2uiSurfaceUiState,
    theme: &Theme,
    pointer: &FullscreenState,
) -> Option<A2uiDockOutput> {
    if session.surfaces.is_empty() || max_rows == 0 || width < 20 {
        return None;
    }
    let count = session.surfaces.len();
    let idx = app.active_a2ui_surface % count;
    let doc = &session.surfaces[idx];
    let w = usize::from(width);

    let toggle_label = if app.a2ui_collapsed {
        "[▸ 展开]"
    } else {
        "[▾ 收起]"
    };
    let toggle_vis = chrome_btn_visual(pointer, ChromeButton::A2uiToggle, false);
    let cycle_label = (count > 1).then(|| format!("[{}/{}]", idx + 1, count));
    let cycle_vis = chrome_btn_visual(pointer, ChromeButton::A2uiCycle, false);

    if app.a2ui_collapsed || max_rows < 3 {
        let head = format!(" ◈ A2UI · {}", fit_width(&doc.surface_id, w.saturating_sub(24).max(6)));
        let cycle_w = cycle_label.as_ref().map_or(0, |s| s.width() + 1);
        let right_w = cycle_w + toggle_label.width() + 1;
        let gap = w.saturating_sub(head.width() + right_w);
        let mut x = head.width() + gap;
        let mut spans = vec![
            Span::styled(head, Style::new().fg(theme.accent.tool).add_modifier(Modifier::BOLD)),
            Span::styled(" ".repeat(gap), Style::new()),
        ];
        let mut cycle_span = None;
        if let Some(lbl) = &cycle_label {
            let cw = u16::try_from(lbl.width()).unwrap_or(0);
            cycle_span = Some((u16::try_from(x).unwrap_or(0), cw));
            x += lbl.width() + 1;
            spans.push(Span::styled(
                lbl.clone(),
                cycle_vis.surface_style(theme, theme.surface.light).fg(theme.text.secondary),
            ));
            spans.push(Span::styled(" ", Style::new()));
        }
        let toggle_span = Some((
            u16::try_from(x).unwrap_or(0),
            u16::try_from(toggle_label.width()).unwrap_or(0),
        ));
        spans.push(Span::styled(
            toggle_label,
            toggle_vis.surface_style(theme, theme.surface.light).fg(theme.text.dim),
        ));
        return Some(A2uiDockOutput {
            lines: vec![Line::from(spans)],
            toggle_span,
            cycle_span,
        });
    }

    let inner_w = w.saturating_sub(4).max(16);
    let mut body_lines = surface_to_lines(doc, ui_state, theme, inner_w);
    let max_body = max_rows.saturating_sub(2).min(A2UI_MAX_BODY_ROWS).max(1);
    let truncated = body_lines.len().saturating_sub(max_body);
    if truncated > 0 {
        body_lines.truncate(max_body.saturating_sub(1));
        body_lines.push(Line::from(Span::styled(
            format!("… 还有 {truncated} 行（点击 [▸] 切换或折叠）"),
            Style::new().fg(theme.text.dim),
        )));
    }

    let border_style = Style::new().fg(theme.chrome.border);
    let title = format!(" ◈ A2UI · {} ", fit_width(&doc.surface_id, w.saturating_sub(26).max(6)));
    let cycle_w = cycle_label.as_ref().map_or(0, |s| s.width() + 1);
    let right_w = cycle_w + toggle_label.width() + 2;
    let fill = w.saturating_sub(2 + title.width() + right_w);
    let mut x = 2 + title.width() + fill;

    let mut header_spans = vec![
        Span::styled("╭─", border_style),
        Span::styled(title, Style::new().fg(theme.accent.tool).add_modifier(Modifier::BOLD)),
        Span::styled("─".repeat(fill), border_style),
    ];
    let mut cycle_span = None;
    if let Some(lbl) = &cycle_label {
        let cw = u16::try_from(lbl.width()).unwrap_or(0);
        cycle_span = Some((u16::try_from(x).unwrap_or(0), cw));
        x += lbl.width() + 1;
        header_spans.push(Span::styled(
            lbl.clone(),
            cycle_vis.surface_style(theme, theme.surface.light).fg(theme.text.secondary),
        ));
        header_spans.push(Span::styled("─", border_style));
    }
    let toggle_span = Some((
        u16::try_from(x).unwrap_or(0),
        u16::try_from(toggle_label.width()).unwrap_or(0),
    ));
    header_spans.push(Span::styled(
        toggle_label,
        toggle_vis.surface_style(theme, theme.surface.light).fg(theme.text.dim),
    ));
    header_spans.push(Span::styled("─╮", border_style));

    let mut out = Vec::with_capacity(body_lines.len() + 2);
    out.push(Line::from(header_spans));
    for line in body_lines {
        let used: usize = line.spans.iter().map(|s| s.content.width()).sum();
        let pad = inner_w.saturating_sub(used);
        let mut row = Vec::with_capacity(line.spans.len() + 3);
        row.push(Span::styled("│ ", border_style));
        row.extend(line.spans);
        if pad > 0 {
            row.push(Span::styled(" ".repeat(pad), Style::new()));
        }
        row.push(Span::styled(" │", border_style));
        out.push(Line::from(row));
    }
    out.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        border_style,
    )));

    Some(A2uiDockOutput {
        lines: out,
        toggle_span,
        cycle_span,
    })
}

/// 登记 A2UI 停靠卡片头部胶囊的命中区。
pub fn register_a2ui_hits(
    hit_map: &mut HitMapBuilder,
    area: Rect,
    y: u16,
    dock: &A2uiDockOutput,
) {
    if y >= area.bottom() {
        return;
    }
    for (span, target) in [
        (dock.toggle_span, AgentTarget::A2uiToggle),
        (dock.cycle_span, AgentTarget::A2uiCycle),
    ] {
        if let Some((x_off, w)) = span
            && w > 0
        {
            let x = area.x.saturating_add(x_off);
            if x.saturating_add(w) <= area.right()
                && let Some(region) = anchor_region(
                    Rect::new(x, y, w, 1),
                    area,
                    PointerTarget::Agent(target),
                    MouseButton::Left,
                    true,
                    z::AGENT_OVERLAY,
                    VisualAnchor::non_empty(Position::new(x, y)),
                )
            {
                hit_map.push(region);
            }
        }
    }
}

/// 品牌首屏信息行（同步 v27.0 快捷键口径，修正旧版 `Ctrl+P` 误导提示）。
pub fn brand_info_lines(app: &App, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let dim = Style::new().fg(theme.text.dim);
    let mut segments: Vec<String> = Vec::new();
    if let Some(cwd) = app.effective_cwd(None) {
        segments.push(crate::app::truncate_str(&cwd, 32));
    }
    segments.push(format!("qaqh-tui v{}", env!("CARGO_PKG_VERSION")));
    if let Some((provider, model)) = app.provider_catalog.default_selection() {
        segments.push(format!("模型 {provider}/{model}"));
    }
    let mut lines = vec![centered_line(&segments.join(" · "), width, dim)];

    if app.provider_catalog_fetched
        && app.provider_catalog.first_enabled_selection().is_none()
    {
        lines.push(centered_line(
            "⚠ 尚未配置任何 provider/模型 —— Ctrl+, 打开设置",
            width,
            Style::new().fg(theme.semantic.warning),
        ));
    }
    lines
}

pub(crate) fn centered_line(text: &str, width: usize, style: Style) -> Line<'static> {
    let padding = width.saturating_sub(text.width()) / 2;
    Line::from(Span::styled(
        format!("{}{}", " ".repeat(padding), text),
        style,
    ))
}

pub(crate) fn relative_time(updated_at_secs: u64) -> String {
    let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return String::new();
    };
    let mins = now.as_secs().saturating_sub(updated_at_secs) / 60;
    match mins {
        0 => "刚刚".to_string(),
        1..=59 => format!("{mins} 分钟前"),
        60..=1439 => format!("{} 小时前", mins / 60),
        1440..=43199 => format!("{} 天前", mins / 1440),
        _ => format!("{} 个月前", (mins / 43200).max(1)),
    }
}

pub(crate) fn shortcuts_hint(app: &App, room: usize) -> Option<&'static str> {
    const FULL_HINT_SLACK: usize = 30;
    let slash_open = app.overlays.is_empty() && !app.slash_candidates().is_empty();
    let waiting = app
        .active_session()
        .is_some_and(|session| session.is_waiting_user());
    let streaming = app
        .active_session()
        .is_some_and(|session| session.streaming.is_some());
    let has_attachment = app
        .active_session()
        .is_some_and(|session| !session.composer.attachments.is_empty());
    let (full, compact) = if app.sidebar.focused {
        (
            "↑↓ 选择 · Space 折叠 · / 筛选 · n 新建 · Esc 回输入框",
            "↑↓ 选择 · Enter 打开 · Esc 退出",
        )
    } else if waiting {
        ("Enter 应答 · Esc 取消 · F1 帮助", "Enter 应答 · Esc 取消")
    } else if slash_open {
        (
            "↑↓ 选择 · Tab/Enter 补全 · Esc 关闭 · F1 帮助",
            "↑↓ 选择 · Enter 补全",
        )
    } else if streaming {
        (
            "Esc 中止 · Ctrl+Y 撤销 · Ctrl+E 压缩 · F1 帮助",
            "Esc 中止 · Ctrl+E 压缩",
        )
    } else if has_attachment {
        (
            "Enter 发送 · Ctrl+A 附件 · Ctrl+Y 撤销 · F1 帮助",
            "Enter 发送 · Ctrl+A 附件",
        )
    } else if app.active_session().is_some() {
        (
            "Enter 发送 · Alt+S 侧栏 · Ctrl+P 模式 · F1 帮助",
            "Enter 发送 · Alt+Enter 换行",
        )
    } else {
        (
            "Ctrl+N 新建 · Alt+S 侧栏 · F1 帮助 · Ctrl+Q 退出",
            "Ctrl+N 新建 · Alt+S 侧栏",
        )
    };
    if room >= full.width() + FULL_HINT_SLACK {
        Some(full)
    } else if room > compact.width() {
        Some(compact)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::a2ui::{
        A2uiComponent, A2uiComponentKind, A2uiSurfaceOp, A2uiTextVariant, BoundString,
        DEFAULT_CATALOG_ID,
    };
    use crate::theme::{ColorSupport, ThemeKind};
    use crate::ui::v2::a2ui::apply_surface_op;
    use crate::ui::v2::hit::{FrameId, HitMapBuilder};
    use crate::ui::v2::route::ScreenRoute;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn session_header_renders_ptc_badge_and_passes_strict_probe() {
        let (app, _rx) = App::new_for_test();
        let mut session = SessionState::new("s-hdr".into());
        session.title = Some("重构终端界面".into());
        session.tool_mode = "ptc".into();
        let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
        let area = Rect::new(0, 0, 80, 1);
        let mut hit_map = HitMapBuilder::new(
            FrameId::new(1),
            ScreenRoute::Agent,
            ratatui::layout::Size::new(80, 1),
            0,
        );
        let pointer = FullscreenState::default();
        let mut terminal = Terminal::new(TestBackend::new(80, 1)).expect("terminal");

        terminal
            .draw(|f| draw_session_header(f, &app, &session, area, &theme, &pointer, &mut hit_map))
            .unwrap();

        let buf = terminal.backend().buffer();
        let compact_text: String = (0..80)
            .map(|x| buf[(x, 0)].symbol())
            .filter(|s| *s != " ")
            .collect();
        assert!(compact_text.contains("重构终端界面"), "{compact_text}");
        assert!(compact_text.contains("[PTC]"), "{compact_text}");
        hit_map
            .finish()
            .probe(buf, FrameId::new(1), &ScreenRoute::Agent)
            .expect("header hits must pass strict probe");
    }

    #[test]
    fn a2ui_dock_projects_surface_and_collapses() {
        let (mut app, _rx) = App::new_for_test();
        let mut session = SessionState::new("s-a2ui".into());
        apply_surface_op(
            &mut session.surfaces,
            A2uiSurfaceOp::CreateSurface {
                surface_id: "status-card".into(),
                catalog_id: DEFAULT_CATALOG_ID.into(),
                root_id: "root".into(),
                components: vec![A2uiComponent {
                    id: "root".into(),
                    kind: A2uiComponentKind::Text {
                        text: BoundString::literal("Build OK"),
                        variant: A2uiTextVariant::Heading,
                    },
                }],
                data_model: Default::default(),
                functions: Default::default(),
            },
        );
        let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
        let ui = A2uiSurfaceUiState::new();
        let pointer = FullscreenState::default();

        let expanded = compose_a2ui_panel(&app, &session, 60, 8, &ui, &theme, &pointer)
            .expect("a2ui panel should render");
        let joined: String = expanded
            .lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("status-card"), "{joined}");
        assert!(joined.contains("Build OK"), "{joined}");

        app.a2ui_collapsed = true;
        let collapsed = compose_a2ui_panel(&app, &session, 60, 8, &ui, &theme, &pointer)
            .expect("collapsed bar should render");
        assert_eq!(collapsed.lines.len(), 1);
    }

    #[test]
    fn full_shell_renders_sidebar_header_a2ui_and_welcome_with_strict_probe() {
        use crate::protocol::{ActivityState, MemberBackend, SessionId, SessionSummary, ToolMode, WorkspaceEntry, WorkspaceId};
        use crate::terminal::agent::fullscreen::{FullscreenView, draw_fullscreen_agent};

        let (mut app, _rx) = App::new_for_test();
        let ws_id = WorkspaceId::new("ws-core").expect("ws id");
        app.workspaces.push(WorkspaceEntry {
            id: ws_id.clone(),
            title: "Core".into(),
            path: "/tmp/core".into(),
            session_ids: Vec::new(),
            missing_dir: false,
            order: 0,
        });
        app.session_list_cache.push(SessionSummary {
            session_id: SessionId::new("s-1").expect("session id"),
            title: Some("UI Refactor".into()),
            workspace_id: Some(ws_id),
            cwd: Some("/tmp/core".into()),
            archived: false,
            model_selection: None,
            tool_mode: ToolMode::Ptc,
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from: None,
            backend: MemberBackend::NativeSession,
            activity: ActivityState::Idle,
            created_at_ms: 0,
            updated_at_ms: 0,
            roster: None,
        });
        let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
        let mut view = FullscreenView::default();
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).expect("terminal");

        // 1. 欢迎页（无 active session）也渲染左侧工作区树，且严苛探针全绿
        let mut welcome_hits = HitMapBuilder::new(
            FrameId::new(1),
            ScreenRoute::Agent,
            ratatui::layout::Size::new(120, 32),
            0,
        );
        terminal
            .draw(|f| draw_fullscreen_agent(f, &app, &theme, &mut view, &mut welcome_hits))
            .unwrap();
        let welcome_buf = terminal.backend().buffer();
        assert_eq!(welcome_buf[(1, 0)].symbol(), "Q");
        welcome_hits
            .finish()
            .probe(welcome_buf, FrameId::new(1), &ScreenRoute::Agent)
            .expect("welcome shell with sidebar must pass strict probe");

        // 2. 会话页（左侧栏 + 顶部面包屑 + A2UI 停靠卡 + 输入框）全绿
        let mut session = SessionState::new("s-1".into());
        session.tool_mode = "ptc".into();
        apply_surface_op(
            &mut session.surfaces,
            A2uiSurfaceOp::CreateSurface {
                surface_id: "deploy".into(),
                catalog_id: DEFAULT_CATALOG_ID.into(),
                root_id: "root".into(),
                components: vec![A2uiComponent {
                    id: "root".into(),
                    kind: A2uiComponentKind::Text {
                        text: BoundString::literal("All systems nominal"),
                        variant: A2uiTextVariant::Plain,
                    },
                }],
                data_model: Default::default(),
                functions: Default::default(),
            },
        );
        app.tabs.push("s-1".into());
        app.sessions.insert("s-1".into(), session);
        let mut agent_hits = HitMapBuilder::new(
            FrameId::new(2),
            ScreenRoute::Agent,
            ratatui::layout::Size::new(120, 32),
            0,
        );
        terminal
            .draw(|f| draw_fullscreen_agent(f, &app, &theme, &mut view, &mut agent_hits))
            .unwrap();
        let agent_buf = terminal.backend().buffer();
        let header_compact: String = (26..120)
            .map(|x| agent_buf[(x, 0)].symbol())
            .filter(|s| *s != " ")
            .collect();
        assert!(header_compact.contains("[PTC]"), "{header_compact}");
        agent_hits
            .finish()
            .probe(agent_buf, FrameId::new(2), &ScreenRoute::Agent)
            .expect("full agent shell with sidebar + header + a2ui must pass strict probe");
    }
}
