//! 全屏 agent 的帧布局与绘制。

use super::brand::{exec_panel_height, exec_panel_lines, render_brand};
use super::cache::{SpanKind, render_fullscreen_history};
use super::*;

pub(super) const NARROW_VIEWPORT_WIDTH: u16 = 40;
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

pub(super) fn fullscreen_layout(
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
