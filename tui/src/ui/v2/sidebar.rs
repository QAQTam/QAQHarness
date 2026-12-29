//! 左侧常驻工作区会话栏（欢迎页 + Agent 视图共用）。
//!
//! 数据源是 [`App::sidebar_items`]（按工作区分组、支持过滤与归档开关）；
//! 渲染遵循鼠标优先的按钮规范（spec §5）：hover / pressed / 选中用整行底色
//! 表达，左缘以 `▎` 标记当前会话或键盘焦点。整列铺 `surface.light` 面板底色，
//! 最右列画竖向分割线 `│` 与右侧工作区形成清晰分界。

use ratatui::Frame;
use ratatui::crossterm::event::MouseButton;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;
use crate::app::anim;
use crate::app::sidebar_ops::SidebarItem;
use crate::protocol::ActivityState as DomainActivityState;
use crate::theme::Theme;
use crate::ui::v2::button::ButtonVisual;
use crate::ui::v2::fullscreen::{ChromeButton, FullscreenState};
use crate::ui::v2::hit::{
    AgentTarget, HitMapBuilder, PointerTarget, VisualAnchor, anchor_region, z,
};

/// 侧栏默认宽度（测试与窄基准共用）。
#[cfg(test)]
pub const RAIL_WIDTH: u16 = 28;

/// 终端总宽低于该值时侧栏自动隐藏，给正文让路。
pub const RAIL_MIN_TOTAL_WIDTH: u16 = 90;

const HEADER_ROWS: u16 = 2;

/// 本帧侧栏宽度；0 = 不显示。根据开关与终端总宽度自适应：
/// - 关闭或 < 90: 隐藏 (0 列)
/// - 90..120: 紧凑档 (26 列)
/// - 120..160: 标准舒适档 (30 列)
/// - >= 160: 宽屏扩展档 (34 列)
#[must_use]
pub fn rail_width(total_width: u16) -> u16 {
    if total_width < RAIL_MIN_TOTAL_WIDTH {
        0
    } else if total_width < 120 {
        26
    } else if total_width < 160 {
        30
    } else {
        34
    }
}

/// 会话行的状态 glyph 与前景色。
fn status_glyph(
    state: Option<DomainActivityState>,
    loaded: bool,
    frame: u64,
    theme: &Theme,
) -> (&'static str, Style) {
    let running_style = Style::new().fg(theme.accent.running);
    match (state, loaded) {
        (Some(DomainActivityState::Running), _) => {
            (anim::claude_spinner_glyph(frame), running_style)
        }
        (Some(DomainActivityState::WaitingUser), _) => {
            ("◆", Style::new().fg(theme.semantic.warning))
        }
        (Some(DomainActivityState::Cancelling), _) => ("✖", Style::new().fg(theme.accent.error)),
        (Some(DomainActivityState::Idle), _) => ("●", Style::new().fg(theme.accent.success)),
        (None, true) => ("○", Style::new().fg(theme.text.dim)),
        (None, false) => ("·", Style::new().fg(theme.text.dim)),
    }
}

fn button_visual(pointer: &FullscreenState, btn: ChromeButton, active: bool) -> ButtonVisual {
    ButtonVisual::derive(
        true,
        active,
        pointer.hovered_button == Some(btn),
        pointer.pressed_button == Some(btn),
    )
}

/// 绘制工作区会话树侧栏并登记标题栏按钮与行命中区。
pub fn draw(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    theme: &Theme,
    pointer: &FullscreenState,
    hit_map: &mut HitMapBuilder,
) {
    if area.width < 8 || area.height < 3 {
        return;
    }

    let content_width = area.width.saturating_sub(1);
    let inner_w = usize::from(content_width);
    let border_color = if app.sidebar.focused {
        theme.chrome.border_active
    } else {
        theme.chrome.border
    };
    let border_span = Span::styled("│", Style::new().fg(border_color));
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(usize::from(area.height));

    // ── Row 0: 顶部标题 + [+ 新建] [归档] [/ 过滤] ──
    lines.push(draw_header_row(
        app,
        area,
        inner_w,
        theme,
        pointer,
        hit_map,
        border_span.clone(),
    ));

    // ── Row 1: 过滤输入或细分割线 ──
    lines.push(draw_sub_header_row(app, inner_w, theme, border_span.clone()));

    let footer_rows: u16 = u16::from(area.height >= 8);
    let list_height = usize::from(area.height.saturating_sub(HEADER_ROWS + footer_rows));
    let items = app.sidebar_items();
    let frame_no = anim::frame_now();

    let selected = if items.is_empty() {
        0
    } else {
        app.sidebar.selected.min(items.len() - 1)
    };
    let start = if list_height == 0 || items.len() <= list_height {
        0
    } else if app.sidebar.focused {
        let max_start = items.len().saturating_sub(list_height);
        if selected < app.sidebar.scroll {
            selected
        } else if selected >= app.sidebar.scroll + list_height {
            selected + 1 - list_height
        } else {
            app.sidebar.scroll.min(max_start)
        }
    } else {
        app.sidebar.scroll.min(items.len().saturating_sub(list_height))
    };

    if items.is_empty() && list_height > 0 {
        let empty_msg = if app.sidebar.filter.is_empty() {
            " 暂无会话 · 点 [+] 新建"
        } else {
            " 无匹配会话 · Esc 清除"
        };
        let text = fit_width(empty_msg, inner_w);
        let pad = inner_w.saturating_sub(text.width());
        lines.push(Line::from(vec![
            Span::styled(text, Style::new().fg(theme.text.dim)),
            Span::styled(" ".repeat(pad), Style::new()),
            border_span.clone(),
        ]));
    } else {
        for (idx, item) in items.iter().enumerate().skip(start).take(list_height) {
            let row_offset = u16::try_from(idx - start).unwrap_or(0);
            let y = area.y.saturating_add(HEADER_ROWS).saturating_add(row_offset);
            let is_kb_selected = app.sidebar.focused && idx == selected;
            let visual = ButtonVisual::derive(
                true,
                match item {
                    SidebarItem::Session { is_active, .. } => *is_active || is_kb_selected,
                    SidebarItem::Group { .. } => is_kb_selected,
                },
                pointer.sidebar_hover == Some(idx),
                pointer.sidebar_pressed == Some(idx),
            );
            let line = render_item_line(
                app,
                item,
                inner_w,
                frame_no,
                is_kb_selected,
                visual,
                theme,
                border_span.clone(),
            );
            let anchor_x = match item {
                SidebarItem::Group { .. } => area.x.saturating_add(1),
                SidebarItem::Session { .. } => area.x.saturating_add(2),
            };
            if let Some(region) = anchor_region(
                Rect::new(area.x, y, content_width, 1),
                area,
                PointerTarget::Agent(AgentTarget::SidebarRow(idx)),
                MouseButton::Left,
                true,
                z::AGENT_SIDEBAR_ROW,
                VisualAnchor::non_empty(Position::new(anchor_x, y)),
            ) {
                hit_map.push(region);
            }
            lines.push(line);
        }
    }

    while lines.len() < usize::from(area.height.saturating_sub(footer_rows)) {
        lines.push(Line::from(vec![
            Span::styled(" ".repeat(inner_w), Style::new()),
            border_span.clone(),
        ]));
    }

    if footer_rows > 0 {
        let hint = if app.sidebar.filtering {
            " 输入筛选 · Enter 确认 · Esc 清除"
        } else if app.sidebar.focused {
            " ↑↓选 Space折 /搜 n新 a归档 Esc"
        } else {
            " Alt+S 聚焦 · Alt+B 收折"
        };
        let label = fit_width(hint, inner_w);
        let pad = inner_w.saturating_sub(label.width());
        lines.push(Line::from(vec![
            Span::styled(label, Style::new().fg(theme.text.dim)),
            Span::styled(" ".repeat(pad), Style::new()),
            border_span,
        ]));
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(theme.surface.light)),
        area,
    );
}

fn draw_header_row(
    app: &App,
    area: Rect,
    inner_w: usize,
    theme: &Theme,
    pointer: &FullscreenState,
    hit_map: &mut HitMapBuilder,
    border_span: Span<'static>,
) -> Line<'static> {
    let lead = if app.sidebar.focused { "▎" } else { " " };
    let title_style = Style::new()
        .fg(if app.sidebar.focused {
            theme.accent.running
        } else {
            theme.accent.assistant
        })
        .add_modifier(Modifier::BOLD);
    let title_text = format!("{lead}QAQH");

    let archive_label = if app.sidebar.show_archived {
        "[全]"
    } else {
        "[活]"
    };
    let filter_label = "[/]";
    let new_label = "[+]";
    let buttons_w = new_label.width() + 1 + archive_label.width() + 1 + filter_label.width() + 1;
    let gap = inner_w.saturating_sub(title_text.width() + buttons_w);

    let new_vis = button_visual(pointer, ChromeButton::SidebarNew, false);
    let arch_vis = button_visual(pointer, ChromeButton::SidebarArchive, app.sidebar.show_archived);
    let filt_vis = button_visual(
        pointer,
        ChromeButton::SidebarFilter,
        app.sidebar.filtering || !app.sidebar.filter.is_empty(),
    );

    let new_x = area.x + u16::try_from(title_text.width() + gap).unwrap_or(0);
    let arch_x = new_x + u16::try_from(new_label.width() + 1).unwrap_or(0);
    let filt_x = arch_x + u16::try_from(archive_label.width() + 1).unwrap_or(0);

    for (x, label, target) in [
        (new_x, new_label, AgentTarget::SidebarNew),
        (arch_x, archive_label, AgentTarget::SidebarArchive),
        (filt_x, filter_label, AgentTarget::SidebarFilter),
    ] {
        let w = u16::try_from(label.width()).unwrap_or(0);
        if x.saturating_add(w) <= area.x + inner_w as u16
            && let Some(region) = anchor_region(
                Rect::new(x, area.y, w, 1),
                area,
                PointerTarget::Agent(target),
                MouseButton::Left,
                true,
                z::AGENT_SIDEBAR_ROW,
                VisualAnchor::non_empty(Position::new(x, area.y)),
            )
        {
            hit_map.push(region);
        }
    }

    Line::from(vec![
        Span::styled(title_text, title_style),
        Span::styled(" ".repeat(gap), Style::new()),
        Span::styled(
            new_label,
            new_vis
                .surface_style(theme, theme.surface.light)
                .fg(theme.accent.success),
        ),
        Span::styled(" ", Style::new()),
        Span::styled(
            archive_label,
            arch_vis
                .surface_style(theme, theme.chrome.selection)
                .fg(if app.sidebar.show_archived {
                    theme.semantic.warning
                } else {
                    theme.text.dim
                }),
        ),
        Span::styled(" ", Style::new()),
        Span::styled(
            filter_label,
            filt_vis
                .surface_style(theme, theme.chrome.selection)
                .fg(if app.sidebar.filtering || !app.sidebar.filter.is_empty() {
                    theme.accent.tool
                } else {
                    theme.text.dim
                }),
        ),
        Span::styled(" ", Style::new()),
        border_span,
    ])
}

fn draw_sub_header_row(
    app: &App,
    inner_w: usize,
    theme: &Theme,
    border_span: Span<'static>,
) -> Line<'static> {
    if app.sidebar.filtering || !app.sidebar.filter.is_empty() {
        let cursor = if app.sidebar.filtering { "▏" } else { "" };
        let raw = format!(" / {}{}", app.sidebar.filter, cursor);
        let text = fit_width(&raw, inner_w);
        let pad = inner_w.saturating_sub(text.width());
        return Line::from(vec![
            Span::styled(
                text,
                Style::new().fg(if app.sidebar.filtering {
                    theme.accent.tool
                } else {
                    theme.text.secondary
                }),
            ),
            Span::styled(" ".repeat(pad), Style::new()),
            border_span,
        ]);
    }
    let rule = if inner_w >= 2 {
        format!(" {} ", "─".repeat(inner_w - 2))
    } else {
        "─".repeat(inner_w)
    };
    Line::from(vec![
        Span::styled(rule, Style::new().fg(theme.chrome.border)),
        border_span,
    ])
}

#[allow(clippy::too_many_arguments)]
fn render_item_line(
    app: &App,
    item: &SidebarItem,
    inner_w: usize,
    frame_no: u64,
    is_kb_selected: bool,
    visual: ButtonVisual,
    theme: &Theme,
    border_span: Span<'static>,
) -> Line<'static> {
    let focus_bg = if is_kb_selected {
        theme.surface.highlight
    } else {
        theme.chrome.selection
    };
    let mut row_style = visual.surface_style(theme, focus_bg);

    let mut spans = match item {
        SidebarItem::Group {
            label,
            count,
            missing_dir,
            collapsed,
            ..
        } => {
            let arrow = if *collapsed { "▸" } else { "▾" };
            let warn = if *missing_dir { "!" } else { "" };
            let suffix = format!(" ({count}){warn}");
            let title_budget = inner_w.saturating_sub(3 + suffix.width());
            let name = fit_width(label, title_budget);
            let fg = if *missing_dir {
                theme.semantic.warning
            } else if is_kb_selected {
                theme.text.primary
            } else {
                theme.text.dim
            };
            vec![
                Span::styled(
                    format!(" {arrow} "),
                    Style::new().fg(theme.accent.assistant).add_modifier(Modifier::BOLD),
                ),
                Span::styled(name, Style::new().fg(fg).add_modifier(Modifier::BOLD)),
                Span::styled(suffix, Style::new().fg(theme.text.dim)),
            ]
        }
        SidebarItem::Session {
            title,
            activity,
            loaded,
            is_open,
            is_active,
            archived,
            ..
        } => {
            if *is_active
                && !is_kb_selected
                && crate::app::anim::enabled()
                && !app.local_config.performance_mode
                && let Some(at) = app.active_switch
            {
                let t = (at.elapsed().as_secs_f32() * 1000.0
                    / crate::app::anim::TAB_FADE_MS as f32)
                    .min(1.0);
                let alpha = crate::app::anim::ease_out_quad(t);
                if let Some(bg) =
                    crate::app::anim::mix_rgb(theme.surface.light, theme.chrome.selection, alpha)
                {
                    row_style = Style::new().bg(bg);
                }
            }
            let (glyph, glyph_style) = if app.local_config.performance_mode
                && *activity == Some(DomainActivityState::Running)
            {
                anim::working_indicator(true, app.local_dot_dim, frame_no, theme.accent.running)
            } else {
                status_glyph(*activity, *loaded, frame_no, theme)
            };
            let lead = if *is_active || is_kb_selected {
                Span::styled(
                    "▎",
                    Style::new().fg(if is_kb_selected {
                        theme.accent.running
                    } else {
                        theme.accent.assistant
                    }),
                )
            } else {
                Span::styled(" ", Style::new())
            };
            let arch_tag = if *archived { "·归" } else { "" };
            let title_budget = inner_w.saturating_sub(4 + arch_tag.width());
            let title_fit = fit_width(title, title_budget);
            let title_fg = if *is_active || is_kb_selected || *is_open {
                theme.text.primary
            } else {
                theme.text.secondary
            };
            let mut s = vec![
                lead,
                Span::styled(format!(" {glyph} "), glyph_style),
                Span::styled(title_fit, Style::new().fg(title_fg)),
            ];
            if !arch_tag.is_empty() {
                s.push(Span::styled(arch_tag, Style::new().fg(theme.text.dim)));
            }
            s
        }
    };

    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    if inner_w > used {
        spans.push(Span::styled(" ".repeat(inner_w - used), Style::new()));
    }
    for span in &mut spans {
        span.style = span.style.patch(row_style);
    }
    spans.push(border_span);
    Line::from(spans)
}

/// 按显示宽度截断（宽字符感知）。
pub(crate) fn fit_width(value: &str, max_width: usize) -> String {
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
        used += width;
        result.push(ch);
    }
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::session::SessionState;
    use crate::protocol::{MemberBackend, WorkspaceEntry, WorkspaceId};
    use crate::theme::{ColorSupport, ThemeKind};
    use crate::ui::v2::hit::{FrameId, HitMapBuilder};
    use crate::ui::v2::route::ScreenRoute;
    use ratatui::{Terminal, backend::TestBackend};

    fn theme() -> Theme {
        Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor)
    }

    fn style_fg(style: Style) -> Option<ratatui::style::Color> {
        style.fg
    }

    #[test]
    fn status_glyph_follows_state_colors_from_the_spec() {
        let theme = theme();
        let (working_glyph, working_style) =
            status_glyph(Some(DomainActivityState::Running), true, 0, &theme);
        assert_eq!(anim::claude_spinner_glyph(0), working_glyph);
        assert_eq!(style_fg(working_style), Some(theme.accent.running));
        let (frame0, _) = status_glyph(Some(DomainActivityState::Running), true, 0, &theme);
        let (frame3, _) = status_glyph(Some(DomainActivityState::Running), true, 3, &theme);
        assert_ne!(frame0, frame3);

        let (waiting, waiting_style) =
            status_glyph(Some(DomainActivityState::WaitingUser), true, 0, &theme);
        assert_eq!(waiting, "◆");
        assert_eq!(style_fg(waiting_style), Some(theme.semantic.warning));

        let (failed, failed_style) =
            status_glyph(Some(DomainActivityState::Cancelling), true, 0, &theme);
        assert_eq!(failed, "✖");
        assert_eq!(style_fg(failed_style), Some(theme.accent.error));

        let (idle, idle_style) = status_glyph(Some(DomainActivityState::Idle), true, 0, &theme);
        assert_eq!(idle, "●");
        assert_eq!(style_fg(idle_style), Some(theme.accent.success));

        let (unknown, unknown_style) = status_glyph(None, true, 0, &theme);
        assert_eq!(unknown, "○");
        assert_eq!(style_fg(unknown_style), Some(theme.text.dim));
    }

    #[test]
    fn fit_width_truncates_cjk_within_budget() {
        assert_eq!(fit_width("标题很长的会话", 100), "标题很长的会话");
        let truncated = fit_width("标题很长的会话名称", 8);
        assert!(truncated.width() <= 8);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn rail_width_hides_on_narrow_terminals() {
        assert_eq!(rail_width(89), 0);
        assert_eq!(rail_width(90), 26);
        assert_eq!(rail_width(120), 30);
        assert_eq!(rail_width(160), 34);
    }

    #[test]
    fn sidebar_rail_renders_header_groups_and_panel_background() {
        let (mut app, _rx) = App::new_for_test();
        app.workspaces.push(WorkspaceEntry {
            id: WorkspaceId::new("ws-1").expect("ws id"),
            title: "Core".into(),
            path: "/tmp/core".into(),
            session_ids: Vec::new(),
            missing_dir: false,
            order: 0,
        });
        for id in ["s-1", "s-2"] {
            app.tabs.push(id.into());
            app.sessions.insert(id.into(), SessionState::new(id.into()));
            app.session_list_cache.push(crate::protocol::SessionSummary {
                session_id: crate::protocol::SessionId::new(id).expect("session id"),
                title: Some(id.into()),
                workspace_id: Some(WorkspaceId::new("ws-1").expect("ws id")),
                cwd: None,
                archived: false,
                model_selection: None,
                tool_mode: crate::protocol::ToolMode::Standard,
                custom_tools: Vec::new(),
                settings_revision: 0,
                handoff_from: None,
                backend: MemberBackend::NativeSession,
                activity: DomainActivityState::Idle,
                created_at_ms: 0,
                updated_at_ms: 0,
                roster: None,
            });
        }
        app.active = 0;
        let theme = theme();
        let rail_area = Rect::new(0, 0, RAIL_WIDTH, 10);
        let mut hit_map = HitMapBuilder::new(
            FrameId::new(1),
            ScreenRoute::Agent,
            ratatui::layout::Size::new(100, 10),
            0,
        );
        let pointer = FullscreenState::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).expect("terminal");

        terminal
            .draw(|frame| draw(frame, &app, rail_area, &theme, &pointer, &mut hit_map))
            .unwrap();

        let buffer = terminal.backend().buffer();
        // Row 0 = QAQH header, Row 1 = divider, Row 2 = workspace group, Row 3 = s-1, Row 4 = s-2
        assert_eq!(buffer[(1, 0)].symbol(), "Q");
        assert_eq!(buffer[(1, 2)].symbol(), "▾");
        assert_eq!(buffer[(4, 3)].symbol(), "s");
        assert_eq!(buffer[(RAIL_WIDTH - 1, 0)].symbol(), "│");
        assert_eq!(
            buffer[(1, 3)].bg,
            theme.chrome.selection,
            "活跃行应带 selection 底色"
        );
        assert_eq!(
            buffer[(1, 4)].bg,
            theme.surface.light,
            "非活跃行露出面板底色"
        );
        assert_eq!(
            buffer[(RAIL_WIDTH - 2, 8)].bg,
            theme.surface.light,
            "空行也铺满面板底色"
        );
        hit_map
            .finish()
            .probe(buffer, FrameId::new(1), &ScreenRoute::Agent)
            .expect("sidebar hit regions must pass strict probe");
    }

    #[test]
    fn active_row_background_fades_in_after_selection_switch() {
        let (mut app, _rx) = App::new_for_test();
        for id in ["s-1", "s-2"] {
            app.tabs.push(id.into());
            app.sessions.insert(id.into(), SessionState::new(id.into()));
            app.session_list_cache.push(crate::protocol::SessionSummary {
                session_id: crate::protocol::SessionId::new(id).expect("session id"),
                title: Some(id.into()),
                workspace_id: None,
                cwd: None,
                archived: false,
                model_selection: None,
                tool_mode: crate::protocol::ToolMode::Standard,
                custom_tools: Vec::new(),
                settings_revision: 0,
                handoff_from: None,
                backend: MemberBackend::NativeSession,
                activity: DomainActivityState::Idle,
                created_at_ms: 0,
                updated_at_ms: 0,
                roster: None,
            });
        }
        app.select_tab(1);
        let theme = theme();
        let rail_area = Rect::new(0, 0, RAIL_WIDTH, 8);
        let mut hit_map = HitMapBuilder::new(
            FrameId::new(1),
            ScreenRoute::Agent,
            ratatui::layout::Size::new(100, 8),
            0,
        );
        let pointer = FullscreenState::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).expect("terminal");

        std::thread::sleep(std::time::Duration::from_millis(60));
        terminal
            .draw(|frame| draw(frame, &app, rail_area, &theme, &pointer, &mut hit_map))
            .unwrap();
        let buffer = terminal.backend().buffer();
        // No workspaces -> flat rows start at row 2 (`s-1` = 2, `s-2` = 3)
        let fading = buffer[(1, 3)].bg;
        assert_ne!(fading, theme.chrome.selection, "窗口中段不得已是终态");
        assert_ne!(fading, theme.surface.light, "窗口中段不得还是起点");

        std::thread::sleep(std::time::Duration::from_millis(
            crate::app::anim::TAB_FADE_MS as u64 + 30,
        ));
        terminal
            .draw(|frame| draw(frame, &app, rail_area, &theme, &pointer, &mut hit_map))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(
            buffer[(1, 3)].bg,
            theme.chrome.selection,
            "渐显结束后选中行必须是 selection 底色"
        );
    }
}
