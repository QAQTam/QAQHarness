//! V2 fullscreen agent shell.
//!
//! Owns fullscreen view state, transcript cache, hit-testing, message menus and
//! fullscreen rendering. Composer / status helpers live in the parent `chrome`
//! module and are re-exported by `super`.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::*;
use crate::app::session::SessionState;
use crate::app::transcript_view::TimelineBlockKind;
use crate::app::{App, NoticeLevel};
use crate::theme::Theme;
use crate::ui::v2::adapter;
use crate::ui::v2::chrome;
use crate::ui::v2::fullscreen as ui_fullscreen;
use crate::ui::v2::fullscreen::{FullscreenState, MessageAction, MessageMenu, MessageRole};
use crate::ui::v2::hit::{
    AgentTarget, HitMapBuilder, PointerTarget, ScrollbarPart, VisualAnchor, anchor_region,
    line_region, z,
};
use crate::ui::v2::scrollbar::ScrollbarMetrics;
use crate::ui::v2::sidebar;
use crate::ui::v2::transcript::BlockState;
use crate::ui::v2::transcript::{TodoBlock, compose_todo_panel};
use ratatui::crossterm::event::MouseButton;

const NARROW_VIEWPORT_WIDTH: u16 = 40;
/// 消息视口与输入区之间的固定留白，不属于可滚动历史或输入框内边距。
const TRANSCRIPT_INPUT_GAP: u16 = 2;

/// 子代理预览条的最低可用宽度。
///
/// 条子本身约 16 列（缩进 + 方框），再窄就只剩它自己、连状态行都挤没了——那种
/// 宽度下 Ctrl+↑ 仍然是完整入口，不值得为它牺牲状态行。
const SUBAGENT_STRIP_MIN_WIDTH: usize = 32;

/// sticky 待办面板的行数上限。
///
/// 面板是**常驻摘要**不是主视图：完整清单在 F4 的 Workspace Todo 面板。取 6 行
/// （标题 + 5 项）——24 行终端下连 composer 带一共占掉约三分之一，再多就喧宾
/// 夺主了。
const TODO_PANEL_MAX_ROWS: usize = 6;

pub(super) fn handle_fullscreen_menu_key(
    app: &mut App,
    view: &mut FullscreenView,
    key: &ratatui::crossterm::event::KeyEvent,
) {
    use ratatui::crossterm::event::KeyModifiers;

    match key.code {
        KeyCode::Char('q' | 'c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.quit = true;
        }
        KeyCode::Up => {
            if let Some(menu) = view.menu.as_mut() {
                menu.move_selection(-1);
            }
        }
        KeyCode::Down => {
            if let Some(menu) = view.menu.as_mut() {
                menu.move_selection(1);
            }
        }
        KeyCode::Enter | KeyCode::Char('c') => {
            if let Some(action) = view.menu.as_ref().and_then(MessageMenu::activate) {
                activate_message_action(app, view, action);
            }
        }
        KeyCode::Esc => view.close_menu(),
        _ => {}
    }
}

pub(super) fn activate_message_action(
    app: &mut App,
    view: &mut FullscreenView,
    action: MessageAction,
) {
    match action {
        MessageAction::CopyMarkdown => {
            let copied = view.menu.as_ref().and_then(|menu| {
                assistant_markdown(app, &menu.turn_id, &menu.block_id).map(|markdown| {
                    crate::terminal::clipboard::copy_osc52(&markdown)
                        .map_err(|error| error.to_string())
                })
            });
            match copied {
                Some(Ok(())) => {
                    app.toast(NoticeLevel::Info, "已复制 Markdown");
                    view.close_menu();
                }
                Some(Err(error)) => {
                    app.toast(NoticeLevel::Error, format!("复制失败：{error}"));
                }
                None => {
                    app.toast(NoticeLevel::Error, "找不到可复制的助手正文");
                    view.close_menu();
                }
            }
        }
        MessageAction::UndoFromHere => {
            if let Some(turn_id) = view.menu.as_ref().map(|menu| menu.turn_id.clone()) {
                app.confirm_undo_turn(turn_id);
            }
            view.close_menu();
        }
        MessageAction::Retry | MessageAction::Fork => {}
    }
}

pub(super) fn assistant_markdown(app: &App, turn_id: &str, block_id: &str) -> Option<String> {
    let session = app.active_session()?;
    let turn = session
        .timeline
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)?;
    let mut exact = None;
    let mut all = Vec::new();
    for block in turn.rounds.iter().flat_map(|round| &round.blocks) {
        if block.kind != TimelineBlockKind::Text || block.text.trim().is_empty() {
            continue;
        }
        all.push(block.text.as_str());
        if block.block_id == block_id {
            exact = Some(block.text.clone());
        }
    }
    exact.or_else(|| (!all.is_empty()).then(|| all.join("\n\n")))
}

/// 弹窗里的鼠标：移动只改悬停；按下记目标；**松开且仍在同一目标上**才提交。
///
/// 事件量：`EnableMouseCapture` 会开 `?1003h`（任意移动上报），移动事件可能很密。
/// 这里不排队也不重绘——`run_loop` 每次循环先把 `app_rx` 里积压的消息一次性抽干
/// 再画一帧，天然就是"合并到最新一帧"。
pub(crate) fn draw_fullscreen_agent(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    view: &mut FullscreenView,
    hit_map: &mut HitMapBuilder,
) {
    let for_background = hit_map.is_suspended();
    draw_fullscreen_agent_inner(frame, app, theme, view, hit_map, for_background);
}

/// `for_background = true`：agent 视图这一帧是阻塞卡片的背景——照常渲染、
/// 命中登记由挂起的 builder 吞掉，但**不抢硬件光标**（光标属于前景卡片，
/// 比如 ask 的自定义输入行）。
pub(super) fn draw_fullscreen_agent_inner(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    view: &mut FullscreenView,
    hit_map: &mut HitMapBuilder,
    for_background: bool,
) {
    let full = frame.area();
    // 左侧常驻工作区会话栏：欢迎页与会话视图统一按开关与宽度占位。
    let rail = if app.sidebar.open {
        sidebar::rail_width(full.width)
    } else {
        0
    };
    let rail_area = Rect::new(full.x, full.y, rail, full.height);
    let right_area = Rect::new(
        full.x.saturating_add(rail),
        full.y,
        full.width.saturating_sub(rail),
        full.height,
    );
    let header_h = if app.active_session().is_some() {
        chrome::session_header_height(right_area)
    } else {
        0
    };
    let header_area = Rect::new(right_area.x, right_area.y, right_area.width, header_h);
    let area = Rect::new(
        right_area.x,
        right_area.y.saturating_add(header_h),
        right_area.width,
        right_area.height.saturating_sub(header_h),
    );
    if header_h > 0
        && let Some(session) = app.active_session()
    {
        chrome::draw_session_header(
            frame,
            app,
            session,
            header_area,
            theme,
            &view.pointer,
            hit_map,
        );
    }
    let rendered = render_fullscreen_agent(app, area.width, area.height, theme, view, rail > 0);
    frame.render_widget(Paragraph::new(rendered.lines), area);
    if let Some((rel_y, ref dock)) = rendered.a2ui_dock {
        let (_, bottom_rect, _) = fullscreen_layout(app, area, theme, view);
        chrome::register_a2ui_hits(hit_map, area, bottom_rect.y.saturating_add(rel_y), dock);
    }
    // 子代理预览条：点它 = `Ctrl+↑`（进入 / 循环子代理视图）。几何来自渲染器
    // 自己写回的那一份，不在这里重算。
    if let Some(strip) = rendered.subagent_strip {
        let rect = Rect::new(
            area.x.saturating_add(strip.x),
            area.y.saturating_add(strip.y),
            strip.width,
            1,
        );
        if let Some(region) = anchor_region(
            rect,
            area,
            PointerTarget::Agent(AgentTarget::Subagents),
            MouseButton::Left,
            true,
            z::AGENT_OVERLAY,
            VisualAnchor::non_empty(Position::new(rect.x, rect.y)),
        ) {
            hit_map.push(region);
        }
    }
    // 「继续上次」行：点击 = `open_session_tab`（与 Ctrl+L 列表选中同语义）。
    for row in &rendered.home_rows {
        let y = area.y.saturating_add(row.row as u16);
        let rect = Rect::new(area.x, y, area.width, 1);
        if let Some(region) = anchor_region(
            rect,
            area,
            PointerTarget::Agent(AgentTarget::HomeSession {
                session_id: row.session_id.clone(),
            }),
            MouseButton::Left,
            true,
            z::AGENT_SIDEBAR_ROW,
            VisualAnchor::non_empty(Position::new(area.x.saturating_add(row.anchor_x), y)),
        ) {
            hit_map.push(region);
        }
    }
    if rail > 0 {
        sidebar::draw(frame, app, rail_area, theme, &view.pointer, hit_map);
    }
    if let Some(cursor) = rendered.cursor
        && !for_background
        && !app.sidebar.focused
    {
        frame.set_cursor_position((
            area.x.saturating_add(cursor.x),
            area.y.saturating_add(cursor.y),
        ));
    }

    let (body, _, _) = fullscreen_layout(app, area, theme, view);
    if !body.is_empty()
        && let Some(session) = app.active_session()
    {
        let transcript_len = view.transcripts.len_for(&session.session_id);
        // 滚动条与正文必须用同一个视觉偏移：tween 进行中两者同步滑行。
        let visual_offset = if session.pinned_user_turn.is_some() {
            view.viewport_offset
        } else {
            session.scroll.visual_offset()
        };
        ui_fullscreen::draw_scrollbar(
            frame,
            body,
            transcript_len,
            usize::from(view.body_height),
            session.scroll.follow,
            visual_offset,
            theme,
        );
        let track = Rect::new(
            body.x.saturating_add(body.width.saturating_sub(1)),
            body.y,
            1,
            body.height,
        );
        if let Some(metrics) = ScrollbarMetrics::new(
            track,
            transcript_len,
            usize::from(view.body_height),
            session.scroll.follow,
            visual_offset,
        ) {
            if let Some(region) = anchor_region(
                metrics.track,
                body,
                PointerTarget::Scrollbar(ScrollbarPart::Track),
                MouseButton::Left,
                true,
                z::AGENT_SCROLLBAR,
                VisualAnchor::non_empty(Position::new(metrics.track.x, metrics.track.y)),
            ) {
                hit_map.push(region);
            }
            if let Some(region) = anchor_region(
                metrics.thumb,
                body,
                PointerTarget::Scrollbar(ScrollbarPart::Thumb),
                MouseButton::Left,
                true,
                z::AGENT_SCROLLBAR_THUMB,
                VisualAnchor::glyph(Position::new(metrics.thumb.x, metrics.thumb.y), '┃'),
            ) {
                hit_map.push(region);
            }
        }
    }
    // 消息行与浮层都按**刚画完的这一帧**登记：行窗口来自 render 写回的
    // `visible_start`，按钮/菜单矩形复用 ui_fullscreen 的渲染几何。
    let active_session_id = app.active_session_id();
    register_agent_messages(
        hit_map,
        body,
        view,
        active_session_id.as_deref().unwrap_or(""),
    );
    let show_back_to_latest = view.can_scroll(app)
        && app
            .active_session()
            .is_some_and(|session| !session.scroll.follow);
    if show_back_to_latest {
        ui_fullscreen::draw_back_to_latest(frame, body, view.pointer, theme);
        if let Some(rect) = ui_fullscreen::back_to_latest_rect(body)
            && let Some(region) = anchor_region(
                rect,
                body,
                PointerTarget::Agent(AgentTarget::BackToLatest),
                MouseButton::Left,
                true,
                z::AGENT_OVERLAY,
                VisualAnchor::non_empty(Position::new(rect.x, rect.y)),
            )
        {
            hit_map.push(region);
        }
    }
    if let Some(session) = app.active_session() {
        let loading = session.loading_older;
        let has_more = session.timeline.has_more;
        let truncated = session.timeline.truncated_before;
        if (loading || has_more || truncated) && session.pinned_user_turn.is_none() {
            let label: String = if loading {
                " ⋯ 正在加载更早消息… ".into()
            } else if has_more {
                // 存根计数让「还有多少没看」可感（尾窗翻页：offloaded = 未载入）。
                let stubs = session
                    .timeline
                    .turns
                    .iter()
                    .filter(|turn| turn.offloaded)
                    .count();
                if stubs > 0 {
                    format!(" ↑ 加载更早消息({stubs}) ")
                } else {
                    " ↑ 加载更早消息 ".into()
                }
            } else {
                " ↑ 更早消息不可用 ".into()
            };
            let enabled = has_more && !loading;
            ui_fullscreen::draw_load_older(frame, body, view.pointer, theme, &label, enabled);
            if enabled
                && let Some(rect) = ui_fullscreen::load_older_rect(body)
                && let Some(region) = anchor_region(
                    rect,
                    body,
                    PointerTarget::Agent(AgentTarget::LoadOlder),
                    MouseButton::Left,
                    true,
                    z::AGENT_OVERLAY,
                    VisualAnchor::non_empty(Position::new(rect.x, rect.y)),
                )
            {
                hit_map.push(region);
            }
        }
    }
    if let Some(menu) = view.menu.as_ref() {
        ui_fullscreen::draw_message_menu(frame, area, menu, theme);
        register_agent_menu(hit_map, area, menu);
    }
}

/// 把 transcript 里当前可见的消息行登记成 HitRegion。
///
/// 行窗口就是 `render_fullscreen_agent` 写回 `view.visible_start` 的那一份；
/// 行宽避开最右侧的滚动条列，所以 P2 接滚动条时不会和消息行抢同一列。
fn register_agent_messages(
    hit_map: &mut HitMapBuilder,
    body: Rect,
    view: &FullscreenView,
    session_id: &str,
) {
    if body.is_empty() || view.body_height == 0 {
        return;
    }
    let Some(cache) = view.transcripts.entries.get(session_id) else {
        return;
    };
    let clip = Rect::new(
        body.x,
        body.y,
        body.width.saturating_sub(1).max(1),
        body.height,
    );
    let visible_end = view
        .visible_start
        .saturating_add(usize::from(view.body_height));
    // 命中区同样只走访可见窗口，避免鼠标/动画帧扫描整个历史。
    let first = cache
        .spans
        .partition_point(|span| span.end <= view.visible_start);
    for span in cache.spans[first..]
        .iter()
        .take_while(|span| span.start < visible_end)
    {
        let start = span.start.max(view.visible_start);
        let end = span.end.min(visible_end);
        if start >= end {
            continue;
        }
        let Some(line) = cache.line_at(start) else {
            continue;
        };
        let target = match span.kind {
            SpanKind::Message(role) => PointerTarget::Agent(AgentTarget::Message {
                turn_id: span.turn_id.clone(),
                block_id: span.block_id.clone(),
                role,
            }),
            SpanKind::Thinking => PointerTarget::Agent(AgentTarget::Thinking {
                turn_id: span.turn_id.clone(),
                block_id: span.block_id.clone(),
            }),
            SpanKind::Tool => PointerTarget::Agent(AgentTarget::Tool {
                turn_id: span.turn_id.clone(),
                block_id: span.block_id.clone(),
            }),
        };
        let rect = Rect::new(
            clip.x,
            clip.y.saturating_add((start - view.visible_start) as u16),
            clip.width,
            (end - start) as u16,
        );
        if let Some(region) = line_region(
            rect,
            clip,
            target,
            MouseButton::Left,
            true,
            z::AGENT_MESSAGE,
            line,
        ) {
            hit_map.push(region);
        }
    }
}

/// 登记消息菜单：外框是阻断层，每一行是一个独立目标（disabled 行仍登记但
/// `enabled = false`，`resolve` 会跳过它们，点击落到外框上）。
fn register_agent_menu(hit_map: &mut HitMapBuilder, area: Rect, menu: &MessageMenu) {
    let rect = ui_fullscreen::message_menu_rect(area, menu);
    if let Some(region) = anchor_region(
        rect,
        area,
        PointerTarget::Agent(AgentTarget::MenuRoot),
        MouseButton::Left,
        true,
        z::AGENT_MENU,
        VisualAnchor::non_empty(Position::new(rect.x, rect.y)),
    ) {
        hit_map.push(region);
    }
    for (index, action) in menu.actions().iter().enumerate() {
        let Some(row) = ui_fullscreen::message_menu_row_rect(area, menu, index) else {
            continue;
        };
        // 行内布局是 `" {marker} {glyph} "`，glyph 固定在行首 +3 列。
        let anchor = VisualAnchor::non_empty(Position::new(
            row.x.saturating_add(3).min(row.right().saturating_sub(1)),
            row.y,
        ));
        if let Some(region) = anchor_region(
            row,
            area,
            PointerTarget::Agent(AgentTarget::MenuAction(*action)),
            MouseButton::Left,
            action.enabled(),
            z::AGENT_MENU_ROW,
            anchor,
        ) {
            hit_map.push(region);
        }
    }
}
/// 全屏 shell：上半屏是 App 自己持有的 transcript 视口，下半屏是 slash 菜单、
/// 单行思考链、composer、status 与 shortcuts。
fn render_fullscreen_agent(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    view: &mut FullscreenView,
    rail_visible: bool,
) -> AgentRender {
    if app.active_session().is_none() {
        view.transcripts.clear();
        view.body_area = Rect::new(0, 0, width, height);
        view.visible_start = 0;
        view.body_height = height;
        view.close_menu();
        return render_brand(app, width, height, theme, rail_visible);
    }

    let area = Rect::new(0, 0, width, height.max(1));
    // 面板要占位，所以数据源必须在算布局之前刷新。
    view.sync_todo(app);
    let (body_area, bottom_area, exec_panel_area) = fullscreen_layout(app, area, theme, view);
    view.body_area = body_area;
    view.body_height = body_area.height;
    // 右侧固定留一列给滚动条，避免内容宽度在“出现/消失滚动条”时抖动。
    let history_width = body_area.width.saturating_sub(1).max(1);
    let (mut lines, visible_start) = render_fullscreen_history(
        app,
        history_width,
        body_area.height,
        theme,
        &mut view.transcripts,
    );
    view.visible_start = visible_start;
    // 底部偏移仅为滚动条/主动滚动的镜像；吸顶真值仍是 user span 的语义锚。
    view.viewport_offset = app.active_session_id().map_or(0, |id| {
        view.transcripts
            .len_for(&id)
            .saturating_sub(usize::from(body_area.height))
            .saturating_sub(visible_start)
    });
    while lines.len() < usize::from(body_area.height) {
        lines.push(Line::default());
    }
    lines.truncate(usize::from(body_area.height));
    // ADR-0087：尾窗面板行恰好填满 body 与 composer 之间让出的 gap——
    // 面板占位后该 gap 归零，行序为 正文 → 面板 → chrome。
    if let Some(panel_rect) = exec_panel_area
        && let Some(entry) = app.active_session().and_then(|s| s.exec_panel.active())
    {
        lines.extend(exec_panel_lines(
            entry,
            body_area.width as usize,
            panel_rect.height as usize,
            theme,
        ));
    }

    let bottom = render_fullscreen_chrome(app, width, bottom_area.height, theme, view);
    // 预览条的行号是**块内相对**的，换算时包含历史区与固定留白。
    let subagent_strip = bottom.subagent_strip.map(|strip| Rect {
        x: strip.x,
        y: bottom_area.y.saturating_add(strip.y),
        width: strip.width,
        height: 1,
    });
    lines.extend(std::iter::repeat_n(
        Line::default(),
        usize::from(bottom_area.y.saturating_sub(body_area.bottom())),
    ));
    lines.extend(bottom.lines);
    lines.truncate(usize::from(area.height));

    let cursor = bottom.cursor.map(|cursor| {
        Position::new(
            cursor.x,
            bottom_area
                .y
                .saturating_add(cursor.y)
                .min(area.height.saturating_sub(1)),
        )
    });
    AgentRender {
        lines,
        cursor,
        subagent_strip: subagent_strip.filter(|strip| strip.y < area.height),
        a2ui_dock: bottom.a2ui_dock,
        home_rows: Vec::new(),
    }
}

fn fullscreen_layout(
    app: &App,
    area: Rect,
    theme: &Theme,
    view: &FullscreenView,
) -> (Rect, Rect, Option<Rect>) {
    if area.height == 0 {
        return (area, Rect::new(area.x, area.y, area.width, 0), None);
    }

    let reserve_body = u16::from(area.height > 1);
    let max_bottom = area.height.saturating_sub(reserve_body).max(1);
    let desired_bottom =
        u16::try_from(fullscreen_chrome_layout(app, area.width, max_bottom, theme, view).height())
            .unwrap_or(u16::MAX);
    let bottom_height = desired_bottom.clamp(1, max_bottom);
    let gap = TRANSCRIPT_INPUT_GAP.min(
        area.height
            .saturating_sub(bottom_height)
            .saturating_sub(reserve_body),
    );
    let body_height = area
        .height
        .saturating_sub(bottom_height)
        .saturating_sub(gap);

    // ADR-0087：运行中 exec 的尾窗面板从正文底部划出（几何单点，滚动钳制/
    // 命中登记/composer 光标全部以收缩后的 body 为准）。
    let panel_height = app
        .active_session()
        .filter(|session| session.exec_panel.is_running())
        .map(|_| exec_panel_height(body_height))
        .unwrap_or(0);
    let body_rect = Rect::new(area.x, area.y, area.width, body_height);
    let bottom_rect = Rect::new(
        area.x,
        area.y.saturating_add(body_height).saturating_add(gap),
        area.width,
        bottom_height,
    );
    if panel_height == 0 {
        return (body_rect, bottom_rect, None);
    }
    let body = Rect {
        height: body_height - panel_height,
        ..body_rect
    };
    let panel = Rect::new(area.x, body.bottom(), area.width, panel_height);
    (body, bottom_rect, Some(panel))
}

fn fullscreen_chrome_layout(
    app: &App,
    width: u16,
    available: u16,
    theme: &Theme,
    view: &FullscreenView,
) -> AgentLayout {
    let available = usize::from(available.max(1));
    let Some(session) = app.active_session() else {
        return AgentLayout {
            live_rows: 0,
            slash_rows: 0,
            stream_rows: 0,
            thinking_rows: 0,
            composer_rows: 0,
            status_rows: 0,
            subagent_rows: 0,
            todo_rows: 0,
            a2ui_rows: 0,
        };
    };

    let narrow = width < NARROW_VIEWPORT_WIDTH;
    let min_composer = usize::from(theme.spacing.composer_min_height.max(1));
    let max_composer = usize::from(theme.spacing.composer_max_height.max(1)).max(min_composer);
    let preferred_composer = composer_visual_rows(session, width, theme)
        .clamp(min_composer.min(available), max_composer.min(available));
    let a2ui_rows =
        chrome::compose_a2ui_panel(app, session, width, 10, &view.a2ui_ui, theme, &view.pointer)
            .map_or(0, |d| d.lines.len());
    let mut layout = AgentLayout {
        live_rows: 0,
        slash_rows: slash_menu_rows(app),
        stream_rows: 0,
        thinking_rows: usize::from(
            session_is_working(session) && !thinking_line_suppressed(session),
        ),
        composer_rows: preferred_composer,
        status_rows: usize::from(theme.spacing.status_height.max(1)),
        subagent_rows: usize::from(
            !narrow
                && usize::from(width) >= SUBAGENT_STRIP_MIN_WIDTH
                && !app.running_child_agent_ids().is_empty(),
        ),
        todo_rows: view.current_todo.as_ref().map_or(0, |todo| {
            compose_todo_panel(todo, usize::from(width), TODO_PANEL_MAX_ROWS, theme).len()
        }),
        a2ui_rows,
    };

    shrink_chrome_layout(&mut layout, available);
    layout
}

/// 空间不足时按舍弃优先级逐行压缩。
fn shrink_chrome_layout(layout: &mut AgentLayout, available: usize) {
    while layout.height() > available {
        if layout.slash_rows > 0 {
            layout.slash_rows -= 1;
        } else if layout.subagent_rows > 0 {
            layout.subagent_rows = 0;
        } else if layout.a2ui_rows > 1 {
            layout.a2ui_rows = 1;
        } else if layout.a2ui_rows > 0 {
            layout.a2ui_rows = 0;
        } else if layout.todo_rows > 0 {
            layout.todo_rows = 0;
        } else if layout.composer_rows > 1 {
            layout.composer_rows -= 1;
        } else if layout.status_rows > 0 {
            layout.status_rows = 0;
        } else if layout.thinking_rows > 0 {
            layout.thinking_rows = 0;
        } else {
            break;
        }
    }
}

fn render_fullscreen_chrome(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    view: &FullscreenView,
) -> AgentRender {
    let Some(session) = app.active_session() else {
        return render_brand(app, width, height, theme, false);
    };
    let height = usize::from(height.max(1));
    let layout = fullscreen_chrome_layout(
        app,
        width,
        u16::try_from(height).unwrap_or(u16::MAX),
        theme,
        view,
    );
    let mut lines = slash_menu_lines(app, width, theme, layout.slash_rows);
    if layout.thinking_rows > 0 {
        lines.push(thinking_line(app, session, width, theme));
    }
    let mut a2ui_dock = None;
    if layout.a2ui_rows > 0
        && let Some(dock) = chrome::compose_a2ui_panel(
            app,
            session,
            width,
            layout.a2ui_rows,
            &view.a2ui_ui,
            theme,
            &view.pointer,
        )
    {
        let rel_y = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        lines.extend(dock.lines.iter().cloned());
        a2ui_dock = Some((rel_y, dock));
    }
    if layout.todo_rows > 0
        && let Some(todo) = view.current_todo.as_ref()
    {
        lines.extend(compose_todo_panel(
            todo,
            usize::from(width),
            layout.todo_rows,
            theme,
        ));
    }
    let composer_start = lines.len();
    let composer = composer_lines(
        &session.composer.input,
        session.composer.cursor,
        width,
        theme,
        layout.composer_rows,
    );
    let band_pad_top = layout.composer_rows.saturating_sub(composer.lines.len()) / 2;
    for _ in 0..band_pad_top {
        lines.push(band_line(Line::default(), width, theme));
    }
    lines.extend(
        composer
            .lines
            .into_iter()
            .map(|line| band_line(line, width, theme)),
    );
    while lines.len() < composer_start.saturating_add(layout.composer_rows) {
        lines.push(band_line(Line::default(), width, theme));
    }
    if layout.status_rows > 0 {
        lines.push(status_line(app, width, theme));
    }
    let mut subagent_strip = None;
    if layout.subagent_rows > 0
        && let Some(line) = subagent_strip_line(app, width, theme)
    {
        subagent_strip = Some(Rect::new(
            SUBAGENT_STRIP_INDENT as u16,
            u16::try_from(lines.len()).unwrap_or(u16::MAX),
            subagent_strip_width(),
            1,
        ));
        lines.push(line);
    }
    lines.truncate(height);

    let cursor_y = composer_start
        .saturating_add(band_pad_top)
        .saturating_add(composer.cursor_row)
        .min(height.saturating_sub(1)) as u16;
    AgentRender {
        lines,
        cursor: Some(Position::new(composer.cursor_x, cursor_y)),
        subagent_strip,
        a2ui_dock,
        home_rows: Vec::new(),
    }
}

/// 输入带的一行：已有 span 全部叠上 `chrome.composer_bg` 底色，并把行尾
/// 补空格铺满整行宽度，让 composer 区在画面上成为一条连续的土金色带。
fn band_line(line: Line<'static>, width: u16, theme: &Theme) -> Line<'static> {
    let bg = theme.chrome.composer_bg;
    let mut spans = line.spans;
    for span in &mut spans {
        span.style = span.style.bg(bg);
    }
    let filled: usize = spans.iter().map(|span| span.content.width()).sum();
    let width = usize::from(width);
    if width > filled {
        spans.push(Span::styled(
            " ".repeat(width - filled),
            Style::new().bg(bg),
        ));
    }
    Line::from(spans)
}

#[derive(Debug, Default)]
pub(crate) struct FullscreenView {
    /// Single source of truth for pointer transitions.
    pub(super) pointer_state: super::pointer::PointerState,
    /// Rendering mirror derived from `pointer_state` after every event batch.
    pub(super) pointer: FullscreenState,
    /// 每会话独立的 transcript 渲染缓存（切 tab 零重渲染）。
    pub(super) transcripts: TranscriptCaches,
    pub(super) body_area: Rect,
    pub(super) visible_start: usize,
    pub(super) body_height: u16,
    pub(super) viewport_offset: usize,
    pub(super) menu: Option<MessageMenu>,
    /// 当前生效的待办清单（最后一次成功 `todo_write` 的入参）。
    ///
    /// 由 [`FullscreenView::sync_todo`] 按 `(session_id, timeline.version)` 缓存：
    /// 清单要参与**布局**（面板占几行），所以必须在本帧渲染前拿到，不能等
    /// transcript 缓存同步时再顺手算。
    pub(super) current_todo: Option<TodoBlock>,
    pub(super) current_todo_key: Option<(String, u64)>,
    pub(super) a2ui_ui: crate::ui::v2::a2ui::A2uiSurfaceUiState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MessageHit {
    pub(super) turn_id: String,
    pub(super) block_id: String,
    pub(super) role: MessageRole,
}

impl FullscreenView {
    pub(super) fn open_menu(&mut self, hit: MessageHit, column: u16, row: u16) {
        self.menu = Some(MessageMenu::new(
            hit.turn_id,
            hit.block_id,
            hit.role,
            Position::new(column, row),
        ));
    }

    pub(super) fn close_menu(&mut self) {
        self.menu = None;
    }

    /// 刷新 sticky 待办面板的数据源。
    ///
    /// 倒扫整条 timeline 是 O(块数)，不能每帧做；按 `(session_id, timeline.version)`
    /// 缓存，版本没动就直接复用。切会话时 key 必然不同，无需显式失效。
    pub(super) fn sync_todo(&mut self, app: &App) {
        let Some(session) = app.active_session() else {
            self.current_todo = None;
            self.current_todo_key = None;
            return;
        };
        let key = (session.session_id.clone(), session.timeline.version);
        if self.current_todo_key.as_ref() == Some(&key) {
            return;
        }
        self.current_todo = adapter::current_todo(&session.timeline);
        self.current_todo_key = Some(key);
    }
}

impl FullscreenView {
    fn can_scroll(&self, app: &App) -> bool {
        app.active_session_id()
            .is_some_and(|id| self.transcripts.len_for(&id) > usize::from(self.body_height))
    }

    pub(super) fn max_offset(&self, app: &App) -> usize {
        app.active_session_id().map_or(0, |id| {
            self.transcripts
                .len_for(&id)
                .saturating_sub(usize::from(self.body_height))
        })
    }

    pub(super) fn scroll_up(&mut self, app: &mut App, lines: usize) {
        if !self.can_scroll(app) {
            app.scroll_bottom();
            return;
        }
        self.release_user_pin(app);
        app.scroll_up(lines);
        self.clamp_scroll(app);
    }

    pub(super) fn scroll_down(&mut self, app: &mut App, lines: usize) {
        self.release_user_pin(app);
        app.scroll_down(lines);
        self.clamp_scroll(app);
    }

    pub(super) fn page_up(&mut self, app: &mut App) {
        let at_limit = app
            .active_session()
            .is_some_and(|session| session.scroll.offset >= self.max_offset(app));
        let (has_more, loading) = app.active_session().map_or((false, false), |session| {
            (session.timeline.has_more, session.loading_older)
        });
        self.scroll_up(app, 20);
        if at_limit && has_more && !loading {
            app.load_older();
        }
    }

    pub(super) fn clamp_scroll(&mut self, app: &mut App) {
        let max_offset = self.max_offset(app);
        let Some(session_id) = app.active_session_id() else {
            return;
        };
        if let Some(session) = app.sessions.get_mut(&session_id) {
            if session.pending_user_pin.is_some() || session.pinned_user_turn.is_some() {
                session.scroll.offset = self.viewport_offset;
                session.scroll.tween = None;
                return;
            }
            if max_offset == 0 {
                session.scroll.follow = true;
                session.scroll.offset = 0;
            } else if session.scroll.follow {
                session.scroll.offset = 0;
            } else {
                session.scroll.offset = session.scroll.offset.min(max_offset);
            }
        }
    }

    fn release_user_pin(&self, app: &mut App) {
        if let Some(session) = app.active_session_mut()
            && (session.pending_user_pin.is_some() || session.pinned_user_turn.is_some())
        {
            session.scroll.offset = self.viewport_offset;
            session.scroll.tween = None;
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct FullscreenTranscriptCache {
    key: Option<FullscreenTranscriptKey>,
    blocks: HashMap<FullscreenBlockKey, Arc<Vec<Line<'static>>>>,
    spans: Vec<FullscreenBlockSpan>,
    /// 与块缓存共享正文，只保存段起点；不再另存一份深拷贝的完整历史。
    segments: Vec<FullscreenLineSegment>,
    total_lines: usize,
    blank_line: Line<'static>,
    #[cfg(test)]
    pub(super) render_misses: usize,
    #[cfg(test)]
    materialized_blocks: usize,
}

#[derive(Debug)]
struct FullscreenLineSegment {
    start: usize,
    lines: Arc<Vec<Line<'static>>>,
}

#[derive(Debug, Clone, Copy)]
enum SpanKind {
    Message(MessageRole),
    Thinking,
    Tool,
}

#[derive(Debug, Clone)]
struct FullscreenBlockSpan {
    turn_id: String,
    block_id: String,
    kind: SpanKind,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FullscreenTranscriptKey {
    session_id: String,
    version: u64,
    width: u16,
    expanded_tools_revision: u64,
    expanded_thinking_revision: u64,
    rebaseline_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FullscreenBlockKey {
    turn_id: String,
    block_id: String,
    revision: u64,
    state: BlockState,
    width: u16,
    /// 展开标志（tool/thinking 专属；其余块恒 false）。翻转必须 miss：
    /// 展开不改 rev，键里没有它的话逐块缓存永远命中折叠渲染。
    expanded: bool,
    content_hash: u64,
    rebaseline_epoch: u64,
    at_ms: Option<u64>,
}

impl FullscreenTranscriptCache {
    /// 行索引只在段起点上二分；段间的一行间隔是隐式空行。
    fn line_at(&self, index: usize) -> Option<&Line<'static>> {
        if index >= self.total_lines {
            return None;
        }
        let next = self
            .segments
            .partition_point(|segment| segment.start <= index);
        let segment = &self.segments[next.checked_sub(1)?];
        Some(
            segment
                .lines
                .get(index - segment.start)
                .unwrap_or(&self.blank_line),
        )
    }

    /// 只复制可见窗口。先二分定位首段，再顺序走访相交段，成本与窗口而非历史行数相关。
    fn window(&self, start: usize, height: usize) -> Vec<Line<'static>> {
        let end = start.saturating_add(height).min(self.total_lines);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(end - start);
        let mut index = self
            .segments
            .partition_point(|segment| segment.start <= start)
            .saturating_sub(1);
        let mut row = start;
        while row < end {
            let segment = &self.segments[index];
            let segment_end = segment.start + segment.lines.len();
            if row < segment_end {
                let until = segment_end.min(end);
                out.extend_from_slice(&segment.lines[row - segment.start..until - segment.start]);
                row = until;
            } else {
                out.push(Line::default());
                row += 1;
            }
            if index + 1 < self.segments.len() && row >= self.segments[index + 1].start {
                index += 1;
            }
        }
        out
    }

    pub(super) fn sync(&mut self, session: &SessionState, width: u16, theme: &Theme) {
        let key = FullscreenTranscriptKey {
            session_id: session.session_id.clone(),
            version: session.timeline.version,
            width,
            expanded_tools_revision: session.expanded_tools_revision,
            expanded_thinking_revision: session.expanded_thinking_revision,
            rebaseline_epoch: session.timeline.rebaseline_epoch,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }

        // Live reasoning 仍在 composer 上方单独显示，避免“单行思考链”在历史区
        // 重复；其余 live block（尤其流式 assistant）必须进入全屏历史，否则全屏
        // 模式下只能看到最后一行。
        // 走**整个模型**而不是只有 `turns`：压缩分隔锚（W3/D10）与回合墙钟都在
        // 模型上，只读 turns 会把它们静默丢掉。
        let blocks = adapter::fullscreen_sources(
            &session.timeline,
            &session.expanded_tools,
            &session.expanded_thinking,
        );

        let mut used = HashSet::with_capacity(blocks.len());
        let mut spans = Vec::with_capacity(blocks.len());
        let mut segments = Vec::with_capacity(blocks.len());
        let mut total_lines = 0;
        let mut index = 0;
        while index < blocks.len() {
            if index > 0 {
                total_lines += 1;
            }
            let start = total_lines;
            // 连续查询族合并成一张卡（与 `render_transcript` 同一条规则，
            // 免得子代理视图和全屏视图长得不一样）。
            let lookup_key = blocks[index].lookup_key();
            let group = if lookup_key.is_some() {
                blocks[index..]
                    .iter()
                    .take_while(|source| source.lookup_key() == lookup_key)
                    .count()
            } else {
                0
            };
            let (span, rendered) = if group >= 2 {
                let members = &blocks[index..index + group];
                let block_key = FullscreenBlockKey::from_group(
                    members,
                    width,
                    session.timeline.rebaseline_epoch,
                );
                used.insert(block_key.clone());
                let rendered = self.blocks.entry(block_key).or_insert_with(|| {
                    #[cfg(test)]
                    {
                        self.render_misses = self.render_misses.saturating_add(1);
                        self.materialized_blocks += members.len();
                    }
                    let materialized: Vec<_> = members
                        .iter()
                        .map(adapter::BlockSource::materialize)
                        .collect();
                    Arc::new(crate::ui::v2::transcript::render_lookup_group(
                        &materialized,
                        usize::from(width),
                        theme,
                    ))
                });
                // 合并卡只有一个命中区域，指向**首成员**：点它即展开，而展开态会
                // 让 `lookup_group_len` 归零——卡片自己拆回 N 张独立卡，正好是
                // 「给我看每一次调用」。
                let head = &members[0];
                index += group;
                (
                    Some(FullscreenBlockSpan {
                        turn_id: head.turn_id().to_string(),
                        block_id: head.id().into_owned(),
                        kind: SpanKind::Tool,
                        start,
                        end: start + rendered.len(),
                    }),
                    rendered,
                )
            } else {
                let block = &blocks[index];
                let block_key = FullscreenBlockKey::from_source(
                    block,
                    width,
                    session.timeline.rebaseline_epoch,
                );
                used.insert(block_key.clone());
                let rendered = self.blocks.entry(block_key).or_insert_with(|| {
                    #[cfg(test)]
                    {
                        self.render_misses = self.render_misses.saturating_add(1);
                        self.materialized_blocks += 1;
                    }
                    Arc::new(crate::ui::v2::transcript::render_block(
                        &block.materialize(),
                        usize::from(width),
                        theme,
                    ))
                });
                let kind = match block.kind() {
                    adapter::SourceKind::User => Some(SpanKind::Message(MessageRole::User)),
                    adapter::SourceKind::Assistant => {
                        Some(SpanKind::Message(MessageRole::Assistant))
                    }
                    adapter::SourceKind::Thinking => Some(SpanKind::Thinking),
                    adapter::SourceKind::Tool => Some(SpanKind::Tool),
                    adapter::SourceKind::System => None,
                };
                let span = kind.map(|kind| FullscreenBlockSpan {
                    turn_id: block.turn_id().to_string(),
                    block_id: block.id().into_owned(),
                    kind,
                    start,
                    end: start + rendered.len(),
                });
                index += 1;
                (span, rendered)
            };
            total_lines += rendered.len();
            segments.push(FullscreenLineSegment {
                start,
                lines: Arc::clone(rendered),
            });
            if let Some(span) = span {
                spans.push(span);
            }
        }
        self.blocks.retain(|key, _| used.contains(key));
        self.spans = spans;
        self.segments = segments;
        self.total_lines = total_lines;
        self.key = Some(key);
    }
}

impl FullscreenBlockKey {
    fn from_source(block: &adapter::BlockSource<'_>, width: u16, rebaseline_epoch: u64) -> Self {
        // 展开标志必须在键里（点击展开 bug 的根因）：`ceaf7ae` 把键改成
        // (block_id, revision) 后，展开翻转不动 rev——逐块缓存全部命中旧的
        // 折叠渲染，外层重建空转，表现为「点击后闪一下但没展开」。
        let mut hasher = DefaultHasher::new();
        block.system_text().hash(&mut hasher);
        Self {
            turn_id: block.turn_id().to_string(),
            block_id: block.id().into_owned(),
            revision: block.revision(),
            state: block.state(),
            width,
            expanded: block.expanded(),
            // 内容身份由 (block_id, revision) 承担：rev 是「可见内容可能变化
            // 即自增」的权威计数（timeline_model::Block::touch），缓存键不再
            // 哈希块内容——那曾要求 BlockKind/ToolBlock derive Hash。
            content_hash: hasher.finish(),
            rebaseline_epoch,
            at_ms: block.at_ms(),
        }
    }

    /// 合并卡的缓存键：没有单一 block，就把**每个成员**的 id 与内容都揉进去，
    /// 任何一个成员变了都会 miss 重渲（缓存命中率不受影响——同一次同步里
    /// 逐帧比对的是同一组成员）。
    fn from_group(members: &[adapter::BlockSource<'_>], width: u16, rebaseline_epoch: u64) -> Self {
        let mut hasher = DefaultHasher::new();
        let mut revision = 0u64;
        let mut ids = Vec::with_capacity(members.len());
        for block in members {
            // 逐成员 revision（而不是 max）：max 不动的成员更新也要 miss。
            block.revision().hash(&mut hasher);
            block.state().hash(&mut hasher);
            revision = revision.max(block.revision());
            ids.push(block.id().into_owned());
        }
        // 合并卡只在全员折叠时存在（`groupable` 要求 `!expanded`），展开态下
        // 成员拆回独立卡、各自走 `from_block`——这里恒为 false 即可，但显式
        // 写出来让键的语义完整。
        Self {
            turn_id: members
                .first()
                .map(|block| block.turn_id().to_string())
                .unwrap_or_default(),
            block_id: ids.join("\u{1}"),
            revision,
            state: members
                .first()
                .map(|block| block.state())
                .unwrap_or(BlockState::Sealed),
            width,
            expanded: false,
            content_hash: hasher.finish(),
            rebaseline_epoch,
            at_ms: None,
        }
    }
}

fn render_fullscreen_history(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    caches: &mut TranscriptCaches,
) -> (Vec<Line<'static>>, usize) {
    let Some(session) = app.active_session() else {
        caches.clear();
        return (Vec::new(), 0);
    };
    let height = usize::from(height);
    if height == 0 {
        return (Vec::new(), 0);
    }

    let cache = caches.touch(&session.session_id);
    cache.sync(session, width, theme);
    let total = cache.total_lines;
    let top = session
        .pinned_user_turn
        .as_ref()
        .and_then(|id| {
            cache
                .spans
                .iter()
                .find(|span| {
                    span.turn_id == *id && matches!(span.kind, SpanKind::Message(MessageRole::User))
                })
                .map(|span| span.start)
        })
        .unwrap_or_else(|| {
            crate::ui::viewport_top(
                total,
                height,
                session.scroll.follow,
                session.scroll.visual_offset(),
            )
        });
    (cache.window(top, height), top)
}

/// 每会话独立的 transcript 渲染缓存（秒切的核心）。
///
/// 单例缓存时代：一切 tab，`retain` 把旧会话的全部已渲染块逐出，
/// 切回要重走 markdown + syntect 高亮整个会话——这就是切换卡顿的根源。
/// 现在切走只挪 LRU 顺位，切回直接命中已渲染行，零重渲染。
#[derive(Debug, Default)]
pub(super) struct TranscriptCaches {
    entries: HashMap<String, FullscreenTranscriptCache>,
    /// LRU 顺位；尾部 = 最近使用。
    lru: Vec<String>,
}

impl TranscriptCaches {
    /// active + 最近切走的 3 个。
    const CAP: usize = 4;

    /// 取该会话的缓存并刷新 LRU 顺位；超出容量时逐出最久未用的。
    pub(super) fn touch(&mut self, session_id: &str) -> &mut FullscreenTranscriptCache {
        if let Some(pos) = self.lru.iter().position(|id| id == session_id) {
            let id = self.lru.remove(pos);
            self.lru.push(id);
        } else {
            self.lru.push(session_id.to_string());
            self.entries
                .insert(session_id.to_string(), FullscreenTranscriptCache::default());
            while self.lru.len() > Self::CAP {
                let evicted = self.lru.remove(0);
                self.entries.remove(&evicted);
            }
        }
        self.entries
            .get_mut(session_id)
            .expect("entry inserted above")
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
    }

    pub(super) fn len_for(&self, session_id: &str) -> usize {
        self.entries
            .get(session_id)
            .map(|cache| cache.total_lines)
            .unwrap_or(0)
    }
}

/// 普通启动的品牌首屏：品牌标识 + 输入框 + 一行状态提示。
///
/// 这里不预造 session；`Enter` 由 app 层转成 `SessionCreate`，首条消息在 session_id
/// 确认后补发。
fn render_brand(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    rail_visible: bool,
) -> AgentRender {
    let height = usize::from(height.max(1));
    let width = usize::from(width.max(1));
    let mut lines = brand_lines(app, width, theme);

    // 宽屏且左侧工作区树已常驻时不再重复堆 5 行旧列表；仅窄屏/收折时作为兜底。
    let mut home_rows = Vec::new();
    if !rail_visible {
        lines.extend(home_recent_lines(app, width, theme, &mut home_rows));
    } else {
        lines.push(Line::default());
    }

    let box_width = width;
    let inner_width = box_width.saturating_sub(4).max(1);
    let composer = composer_lines(
        &app.draft_composer.input,
        app.draft_composer.cursor,
        u16::try_from(inner_width).unwrap_or(u16::MAX),
        theme,
        3,
    );
    let border_style = Style::new().fg(theme.chrome.border);
    let composer_start = lines.len();
    lines.push(Line::from(Span::styled(
        format!("╭{}╮", "─".repeat(box_width.saturating_sub(2))),
        border_style,
    )));
    // 草稿为空时首行正文换成 shimmer 扫光的示例 prompt（每 6s 轮换）：
    // 「这个框是干嘛的」不需要文档，占位符自己会说话。
    let prefix_width = theme.glyph.user.width() + 1;
    let example =
        (app.draft_composer.input.is_empty() && app.pending_creates.is_empty()).then(|| {
            let budget = inner_width.saturating_sub(prefix_width + 1).max(4);
            brand_example_spans(app, theme, budget)
        });
    for (row, line) in composer.lines.into_iter().enumerate() {
        let mut spans = Vec::with_capacity(line.spans.len() + 2);
        spans.push(Span::styled("│ ".to_string(), border_style));
        if row == 0 {
            if let Some(example) = &example {
                spans.extend(line.spans.iter().take(1).cloned());
                spans.extend(example.iter().cloned());
            } else {
                spans.extend(line.spans);
            }
        } else {
            spans.extend(line.spans);
        }
        spans.push(Span::styled(" │".to_string(), border_style));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(box_width.saturating_sub(2))),
        border_style,
    )));
    lines.push(Line::default());

    let hint = if !app.pending_creates.is_empty() {
        " 正在创建会话…"
    } else {
        " Enter 创建会话并发送 · Alt+Enter 换行 · Alt+S 侧栏 · Ctrl+, 设置 · F1 帮助"
    };
    lines.push(Line::from(Span::styled(
        hint,
        Style::new().fg(theme.text.dim),
    )));
    lines.truncate(height);
    home_rows.retain(|row| row.row < height);

    let cursor_y = composer_start
        .saturating_add(1)
        .saturating_add(composer.cursor_row);
    let cursor_x = 2u16.saturating_add(composer.cursor_x);
    let cursor = (cursor_y < height && usize::from(cursor_x) < width)
        .then_some(Position::new(cursor_x, cursor_y as u16));
    AgentRender {
        lines,
        cursor,
        subagent_strip: None,
        a2ui_dock: None,
        home_rows,
    }
}

/// 首页「继续上次」块：标题行 + 最近会话行（`▸ 标题 · 相对时间`）。
/// 返回行内容的同时把可点行的下标写进 `home_rows`——渲染与命中登记共用
/// 这一份几何。
fn home_recent_lines(
    app: &App,
    width: usize,
    theme: &Theme,
    home_rows: &mut Vec<BrandRow>,
) -> Vec<Line<'static>> {
    let recent = app.home_recent_sessions();
    if recent.is_empty() || width < 48 {
        return Vec::new();
    }
    let dim = Style::new().fg(theme.text.dim);
    let marker = Style::new().fg(theme.accent.assistant);
    let title_style = Style::new().fg(theme.text.secondary);
    let mut lines = vec![Line::default(), Line::from(Span::styled("  继续上次", dim))];
    for entry in recent {
        let title = entry
            .title
            .clone()
            .unwrap_or_else(|| entry.session_id.as_str().to_owned());
        let time = chrome::relative_time(entry.updated_at_ms);
        // 布局：2 缩进 + "▸ " + 标题 + " · " + 时间；标题按剩余列数截断
        //（CJK 为主，字符预算按列数折半）。
        let used = 2 + 2 + 3 + time.width();
        let title_cols = width.saturating_sub(used).max(6);
        let title = crate::app::truncate_str(&title, (title_cols / 2).max(4));
        lines.push(Line::from(vec![
            Span::styled("  ", Style::new()),
            Span::styled("▸ ", marker),
            Span::styled(title, title_style),
            Span::styled(format!(" · {time}"), dim),
        ]));
        home_rows.push(BrandRow {
            row: lines.len() - 1,
            session_id: entry.session_id.as_str().to_owned(),
            anchor_x: 2,
        });
    }
    lines
}

/// 首页 composer 的示例 prompt：每 6s 轮换一条，正文走 shimmer 扫光。
const BRAND_EXAMPLES: [&str; 5] = [
    "帮我看看这个 crate 为什么编译慢",
    "给 utils 模块补上单元测试",
    "解释这段报错并给出修复方案",
    "审查最近的改动，找出潜在 bug",
    "把 README 的安装一节翻译成英文",
];

fn brand_example_spans(app: &App, theme: &Theme, budget_cols: usize) -> Vec<Span<'static>> {
    let elapsed = app.brand_shown_at.elapsed().as_millis();
    let index =
        (elapsed / crate::app::anim::BRAND_EXAMPLE_ROTATE_MS) % BRAND_EXAMPLES.len() as u128;
    let text = BRAND_EXAMPLES[index as usize];
    // 示例以 CJK 为主：按列预算折半成字符预算，超宽截断（预算列溢出比截断
    // 难看，宁可短两个字）。
    let shown = crate::app::truncate_str(text, (budget_cols / 2).max(4));
    if !crate::app::anim::enabled() || app.local_config.performance_mode {
        return vec![Span::styled(shown, Style::new().fg(theme.text.dim))];
    }
    super::shimmer_spans(&shown, crate::app::anim::frame_now(), theme)
}

/// ASCII 标志的入场扫光时长：亮带扫过一遍后静止在 accent。
const BRAND_SWEEP_MS: u128 = 900;

fn brand_sweep_t(app: &App) -> Option<f32> {
    if !crate::app::anim::enabled() || app.local_config.performance_mode {
        return None;
    }
    let ms = app.brand_shown_at.elapsed().as_millis();
    (ms < BRAND_SWEEP_MS).then(|| ms as f32 / BRAND_SWEEP_MS as f32)
}

fn brand_lines(app: &App, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let accent = Style::new()
        .fg(theme.accent.assistant)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let muted = Style::new().fg(theme.text.dim);
    if width < usize::from(NARROW_VIEWPORT_WIDTH) {
        return vec![
            Line::from(Span::styled("  QAQH", accent)),
            Line::from(Span::styled("  QAQ-Harness Terminal", muted)),
            Line::default(),
        ];
    }

    const ART: [&str; 6] = [
        "  ██████╗  █████╗  ██████╗ ██╗  ██╗",
        " ██╔═══██╗██╔══██╗██╔═══██╗██║  ██║",
        " ██║   ██║███████║██║   ██║███████║",
        " ██║   ██║██╔══██║██║   ██║██╔══██║",
        " ╚██████╔╝██║  ██║╚██████╔╝██║  ██║",
        "  ╚═════╝ ╚═╝  ╚═╝ ╚═════╝ ╚═╝  ╚═╝",
    ];
    let sweep_t = brand_sweep_t(app);
    let mut lines: Vec<Line<'static>> = ART
        .into_iter()
        .map(|text| match sweep_t {
            Some(t) => centered_spans_line(text, width, art_sweep_spans(text, theme, accent, t)),
            None => chrome::centered_line(text, width, accent),
        })
        .collect();
    lines.push(chrome::centered_line(
        "Q A Q - H A R N E S S   ·   v 2 7 . 0",
        width,
        muted,
    ));
    lines.push(Line::default());
    lines.extend(chrome::brand_info_lines(app, width, theme));
    lines
}

/// 入场扫光：亮带（accent → bright 的余弦混合）从左扫到右，t ∈ [0,1]。
/// 混不出来（非真彩）时整段退回 accent——入场动画本来就是装饰。
fn art_sweep_spans(text: &str, theme: &Theme, accent: Style, t: f32) -> Vec<Span<'static>> {
    let width = text.width() as f32;
    let half = 6.0_f32;
    let position = t.clamp(0.0, 1.0) * (width + 2.0 * half) - half;
    let mut column = 0.0_f32;
    text.chars()
        .map(|ch| {
            let glyph = ch.width().unwrap_or(0) as f32;
            let center = column + glyph / 2.0;
            column += glyph;
            let distance = ((center - position).abs() / half).min(1.0);
            let intensity = 0.5 * (1.0 + (std::f64::consts::PI * distance as f64).cos()) as f32;
            let style =
                crate::app::anim::mix_rgb(theme.accent.assistant, theme.text.bright, intensity)
                    .map(|fg| {
                        Style::new()
                            .fg(fg)
                            .add_modifier(ratatui::style::Modifier::BOLD)
                    })
                    .unwrap_or(accent);
            Span::styled(ch.to_string(), style)
        })
        .collect()
}

fn centered_spans_line(text: &str, width: usize, spans: Vec<Span<'static>>) -> Line<'static> {
    let padding = width.saturating_sub(text.width()) / 2;
    let mut all = Vec::with_capacity(spans.len() + 1);
    all.push(Span::styled(" ".repeat(padding), Style::new()));
    all.extend(spans);
    Line::from(all)
}

// ───────────── 运行中 exec 尾窗面板（ADR-0087 阶段一）─────────────

/// 面板高度规则：正文区 ≥10 行才划面板，高度 = clamp(正文/5, 4..=10)。
fn exec_panel_height(body_height: u16) -> u16 {
    if body_height < 10 {
        return 0;
    }
    (body_height / 5).clamp(4, 10)
}

/// 尾窗面板行装配：头部（live 标记 + 命令 + gap/泄洪/截断标注）+ 跟随尾窗。
/// 输出经 ANSI 剥离（exec 原始字节可能带 VT 序列）。
fn exec_panel_lines(
    entry: &crate::app::exec_panel::ExecPanelEntry,
    width: usize,
    height: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if height == 0 {
        return Vec::new();
    }
    let mut header = vec![
        Span::styled(
            theme.glyph.running.to_string(),
            Style::new().fg(theme.accent.running),
        ),
        Span::styled(" exec · ", Style::new().fg(theme.accent.system)),
        Span::styled(
            entry.command.clone(),
            Style::new().fg(theme.semantic.command),
        ),
    ];
    if entry.gap {
        header.push(Span::styled(" 断流", Style::new().fg(theme.accent.error)));
    }
    if entry.spilled {
        header.push(Span::styled(
            " 泄洪",
            Style::new().fg(theme.semantic.warning),
        ));
    }
    if entry.truncated {
        header.push(Span::styled(
            format!(" {}", theme.glyph.truncated),
            Style::new().fg(theme.accent.system),
        ));
    }
    let mut lines = vec![Line::from(header)];
    // 跟随尾窗：只留最后 body_rows 行；超宽行裁尾（终端列预算内不换行）。
    let tail = crate::app::timeline_model::strip_ansi_escapes(&entry.tail);
    let all: Vec<&str> = tail.lines().collect();
    let body_rows = height.saturating_sub(1);
    let skip = all.len().saturating_sub(body_rows);
    for row in &all[skip..] {
        let mut text = (*row).to_string();
        if text.chars().count() > width {
            text = text.chars().take(width).collect();
        }
        lines.push(Line::from(Span::raw(text)));
    }
    while lines.len() < height {
        lines.push(Line::default());
    }
    lines.truncate(height);
    lines
}

#[cfg(test)]
mod exec_panel_tests {
    use super::*;
    use crate::app::session::SessionState;
    use crate::theme::{ColorSupport, ThemeKind};

    fn theme() -> Theme {
        Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor)
    }

    fn text_of(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn app_with_exec_session(running: bool) -> App {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("s1".into());
        app.sessions
            .insert("s1".into(), SessionState::new("s1".into()));
        if running {
            if let Some(session) = app.sessions.get_mut("s1") {
                session
                    .exec_panel
                    .append_delta("e1", 0, 6, "hello\n", false);
            }
        }
        app
    }

    /// **高度规则**：正文 ≥10 行才划面板；比例 clamp 在 4..=10。
    #[test]
    fn exec_panel_height_follows_ratio_with_bounds() {
        assert_eq!(exec_panel_height(30), 6);
        assert_eq!(exec_panel_height(100), 10);
        assert_eq!(exec_panel_height(20), 4);
        assert_eq!(exec_panel_height(9), 0, "正文不足 10 行不划面板");
    }

    /// **布局单点分割**：有运行中 exec → body 底部划出面板、bottom 位置不动；
    /// 无运行中 exec → 几何与旧布局完全一致（零回归面）。
    #[test]
    fn layout_splits_only_while_exec_running() {
        let area = Rect::new(0, 0, 80, 40);
        let theme = theme();

        let (plain_body, plain_bottom, plain_panel) = fullscreen_layout(
            &app_with_exec_session(false),
            area,
            &theme,
            &FullscreenView::default(),
        );
        assert!(plain_panel.is_none(), "无运行中 exec 不得划面板");

        let (body, bottom, panel) = fullscreen_layout(
            &app_with_exec_session(true),
            area,
            &theme,
            &FullscreenView::default(),
        );
        let panel = panel.expect("运行中 exec 必须划面板");
        assert_eq!(body.width, plain_body.width);
        assert!(body.height < plain_body.height, "正文让出面板行数");
        assert_eq!(bottom, plain_bottom, "composer 区几何不动");
        assert_eq!(panel.height, exec_panel_height(plain_body.height));
        assert_eq!(panel.y, plain_body.bottom().saturating_sub(panel.height));
        assert_eq!(body.bottom(), panel.y, "面板紧贴正文底部");
    }

    /// **面板内容**：头部带命令与标注，正文是尾窗的**最后**几行（跟随），
    /// ANSI 序列剥离，行数恰好填满面板高度。
    #[test]
    fn exec_panel_lines_render_header_and_tail_follow() {
        let mut entry = crate::app::exec_panel::ExecPanelEntry::default();
        entry.command = "cargo test".into();
        entry.tail = "\x1b[31mred\x1b[0m\nline2\nline3\nline4\nline5".into();
        entry.gap = true;
        entry.spilled = true;

        let lines = exec_panel_lines(&entry, 40, 4, &theme());
        assert_eq!(lines.len(), 4, "头部 + 3 行尾窗");
        let rendered = text_of(&lines);
        assert!(rendered.contains("cargo test"), "头部必须有命令");
        assert!(rendered.contains("断流"), "gap 必须显式标注");
        assert!(rendered.contains("泄洪"), "泄洪必须显式标注");
        assert!(!rendered.contains('\x1b'), "ANSI 必须剥离");
        let body = rendered.split('\n').skip(1).collect::<Vec<_>>().join("\n");
        assert_eq!(body, "line3\nline4\nline5", "跟随尾窗只留最后 N 行");
    }
}
