//! 待办与队友名册（自 `workspace.rs` 拆出，行为不变）。

use super::*;

pub(super) struct TodoLayout {
    lines: Vec<Line<'static>>,
    task_ranges: Vec<Range<usize>>,
    top: usize,
}

pub(super) fn todo_layout(app: &App, area: Rect, theme: &Theme) -> TodoLayout {
    let Some(session) = app.active_session() else {
        return TodoLayout {
            lines: Vec::new(),
            task_ranges: Vec::new(),
            top: 0,
        };
    };
    let mut lines = Vec::new();
    let mut task_ranges = Vec::new();
    let Some(todos) = session.todos.as_ref() else {
        lines.push(Line::from(Span::styled(
            " 尚无 todo · agent 使用 todo 工具后在这里实时更新",
            Style::new().fg(theme.text.dim),
        )));
        return TodoLayout {
            top: viewport_top(
                lines.len(),
                area.height,
                session.scroll.follow,
                session.scroll.offset,
            ),
            lines,
            task_ranges,
        };
    };

    let total = todos.counts.total;
    let done = todos.counts.completed;
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {done}/{total} 已完成"),
            Style::new().fg(if total > 0 && done == total {
                theme.accent.success
            } else {
                theme.accent.running
            }),
        ),
    ]));
    lines.push(Line::default());
    for (task_index, task) in todos.items.iter().enumerate() {
        let start = lines.len();
        let (glyph, style) = match task.status {
            crate::protocol::TodoStatus::InProgress => ("◐", Style::new().fg(theme.accent.running)),
            crate::protocol::TodoStatus::Completed => ("●", Style::new().fg(theme.accent.success)),
            crate::protocol::TodoStatus::Cancelled => ("✕", Style::new().fg(theme.text.dim)),
            crate::protocol::TodoStatus::Pending => ("○", Style::new().fg(theme.text.secondary)),
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {glyph} "), style),
            Span::styled(
                format!("[{}] {}", task.id, task.title),
                Style::new().fg(theme.text.primary),
            ),
        ]));
        if app.show_todo_detail {
            if !task.description.is_empty() {
                push_wrapped(
                    &mut lines,
                    "     ",
                    &task.description,
                    usize::from(area.width),
                    Style::new().fg(theme.text.secondary),
                );
            }
            if let Some(evidence) = task.evidence.as_deref().filter(|value| !value.is_empty()) {
                push_wrapped(
                    &mut lines,
                    "     证据: ",
                    evidence,
                    usize::from(area.width),
                    Style::new().fg(theme.semantic.verify),
                );
            }
        }
        let range = start..lines.len();
        let visual = workspace_visual(app, WorkspaceHit::TodoTask(task_index), false);
        if visual.state() != ButtonState::Idle {
            let style = visual.surface_style(theme, Color::Reset);
            for line in &mut lines[range.clone()] {
                *line = line.clone().style(style);
            }
        }
        task_ranges.push(range);
    }
    let top = viewport_top(
        lines.len(),
        area.height,
        session.scroll.follow,
        session.scroll.offset,
    );
    TodoLayout {
        lines,
        task_ranges,
        top,
    }
}

pub(super) fn draw_todo(f: &mut Frame, app: &App, area: Rect, theme: &Theme, hit_map: &mut HitMapBuilder) {
    let layout = todo_layout(app, area, theme);
    let height = usize::from(area.height).max(1);
    let visible_end = layout.top.saturating_add(height);
    // 一个 todo 可能占多行（详情展开），命中区覆盖它当前可见的那几行。
    for (index, range) in layout.task_ranges.iter().enumerate() {
        let start = range.start.max(layout.top);
        let end = range.end.min(visible_end);
        if start >= end {
            continue;
        }
        let Some(line) = layout.lines.get(start) else {
            continue;
        };
        let rect = Rect {
            x: area.x,
            y: area.y.saturating_add((start - layout.top) as u16),
            width: area.width,
            height: (end - start) as u16,
        };
        register_workspace_region(
            hit_map,
            rect,
            area,
            WorkspaceHit::TodoTask(index),
            z::WORKSPACE_ROW,
            line,
        );
    }
    let visible = layout
        .lines
        .iter()
        .skip(layout.top)
        .take(height)
        .cloned()
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(visible), area);
}

pub(super) fn draw_subagents(
    f: &mut Frame,
    app: &App,
    area: Rect,
    selected: usize,
    filter: &str,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let Some(team) = app.active_team_state() else {
        f.render_widget(
            Paragraph::new(Span::styled(
                " 正在加载 Team projection…",
                Style::new().fg(theme.text.dim),
            )),
            area,
        );
        return;
    };
    if area.width < 2 || area.height == 0 {
        return;
    }
    let [roster_area, inbox_area] =
        Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]).areas(area);
    draw_team_roster(
        f,
        app,
        team,
        roster_area,
        TeamRosterView { selected, filter },
        theme,
        hit_map,
    );
    draw_team_inbox(f, team, inbox_area, theme);
}

pub(super) struct TeamRosterView<'a> {
    selected: usize,
    filter: &'a str,
}

pub(super) fn draw_team_roster(
    f: &mut Frame,
    app: &App,
    team: &crate::app::team::TeamState,
    area: Rect,
    view: TeamRosterView<'_>,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let TeamRosterView { selected, filter } = view;
    let roster = team.roster(Some(filter));
    let height = usize::from(area.height).max(1);
    let start = selected.saturating_sub(height.saturating_sub(1));
    let visible = roster.iter().enumerate().skip(start).take(height);
    let mut lines = Vec::new();
    for (index, agent) in visible {
        let focused = index == selected;
        let visual = workspace_visual(app, WorkspaceHit::SubagentRow(index), focused);
        // `ADR-0053` 平等队友模型：roster 以 member_id 为主键，展示列为队内
        // name + role + 当前链头（链头是直聊/观测的实际寻址点）。
        let status = crate::app::team::status_label(agent.status);
        let residency = crate::app::team::residency_label(agent.residency);
        let line = Line::from(vec![
            Span::styled(if focused { "› " } else { "  " }, visual.foreground(theme)),
            Span::styled(
                format!(" {:<14}", crate::app::truncate_str(&agent.name, 14)),
                visual.foreground(theme),
            ),
            Span::styled(
                format!(" {:<8}", crate::app::truncate_str(&agent.role, 8)),
                Style::new().fg(theme.text.dim),
            ),
            Span::styled(
                format!(
                    " {:<12}",
                    crate::app::truncate_str(agent.head_session_id.as_str(), 12)
                ),
                Style::new().fg(theme.text.dim),
            ),
            Span::styled(
                format!(" {:<9}", status),
                Style::new().fg(theme.text.primary),
            ),
            Span::styled(
                format!(" {residency}"),
                if agent.residency == crate::protocol::TeamAgentResidency::Unloaded {
                    Style::new().fg(theme.text.dim)
                } else {
                    Style::new().fg(theme.accent.assistant)
                },
            ),
        ])
        .style(visual.surface_style(theme, Color::Reset));
        let rect = row_rect(area, index.saturating_sub(start));
        register_workspace_region(
            hit_map,
            rect,
            area,
            WorkspaceHit::SubagentRow(index),
            z::WORKSPACE_ROW,
            &line,
        );
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            if filter.is_empty() {
                "  暂无队友；等待 TeamSnapshot".to_owned()
            } else {
                format!("  无匹配队友：{filter}")
            },
            Style::new().fg(theme.text.dim),
        )));
    }
    f.render_widget(Paragraph::new(lines), area);
}

pub(super) fn draw_team_inbox(f: &mut Frame, team: &crate::app::team::TeamState, area: Rect, theme: &Theme) {
    let mut lines = vec![Line::from(Span::styled(
        " INBOX",
        Style::new()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD),
    ))];
    if team.inbox().is_empty() {
        lines.push(Line::from(Span::styled(
            "  无未读消息",
            Style::new().fg(theme.text.dim),
        )));
    } else {
        for message in team.inbox() {
            lines.push(Line::from(vec![
                Span::styled(
                    format!(
                        " {} → {}",
                        crate::app::team::actor_label(&message.author),
                        crate::app::team::actor_label(&message.recipient)
                    ),
                    Style::new().fg(theme.text.primary),
                ),
                Span::styled(
                    format!("  [{}]", crate::app::team::delivery_label(&message.delivery)),
                    Style::new().fg(theme.accent.assistant),
                ),
            ]));
            lines.push(Line::from(Span::styled(
                format!("   task {}", message.task_id.as_deref().unwrap_or("(none)")),
                Style::new().fg(theme.text.dim),
            )));
        }
    }
    f.render_widget(Paragraph::new(lines), area);
}

pub(super) fn draw_subagent(f: &mut Frame, app: &App, area: Rect, session_id: &str, theme: &Theme) {
    let Some(session) = app.sessions.get(session_id) else {
        f.render_widget(
            Paragraph::new(Span::styled(
                " 子代理会话已不可用",
                Style::new().fg(theme.text.dim),
            )),
            area,
        );
        return;
    };
    let blocks = adapter::from_turns(&session.timeline.turns);
    let mut lines = render_transcript(&blocks, area.width, theme);
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            " 子代理暂无 transcript",
            Style::new().fg(theme.text.dim),
        )));
    }
    let visible = visible_lines(
        &lines,
        area.height,
        session.scroll.follow,
        session.scroll.offset,
    );
    f.render_widget(Paragraph::new(visible), area);
}
