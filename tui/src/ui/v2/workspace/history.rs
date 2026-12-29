//! 回合历史列表与详情（自 `workspace.rs` 拆出，行为不变）。

use super::*;

/// `/history`：按回合浏览当前会话。
///
/// 数据源是 **timeline 模型**。列表回答"有哪些回合"，详情回答"这个回合到底
/// 说了什么"；两者都用 **同一份导出文本**，所以「详情里看到的 = 按 `e`
/// 导出的」。
/// history 视图参数：列表/详情 + 选中项 + 详情滚动量。
#[derive(Debug, Clone, Copy)]
pub(super) struct HistoryView {
    pub(super) selected: usize,
    pub(super) detail: bool,
    pub(super) scroll: usize,
}

pub(super) fn draw_history(
    f: &mut Frame,
    app: &App,
    area: Rect,
    view: HistoryView,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let HistoryView {
        selected,
        detail,
        scroll,
    } = view;
    let Some(session) = app.active_session() else {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " 没有活动会话",
                Style::new().fg(theme.text.dim),
            ))),
            area,
        );
        return;
    };
    let turns = &session.timeline.turns;
    if turns.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " 这个会话还没有回合",
                Style::new().fg(theme.text.dim),
            ))),
            area,
        );
        return;
    }
    let selected = selected.min(turns.len().saturating_sub(1));

    if detail {
        let number = session.timeline.turn_number(selected) as usize;
        let markdown = crate::app::export::export_turn_markdown(&turns[selected], number);
        let lines: Vec<Line<'static>> = markdown
            .lines()
            .map(|line| {
                Line::from(Span::styled(
                    line.to_owned(),
                    Style::new().fg(theme.text.primary),
                ))
            })
            .collect();
        f.render_widget(
            Paragraph::new(visible_lines(&lines, area.height, false, scroll)),
            area,
        );
        return;
    }

    let height = usize::from(area.height).max(1);
    let (start, _) = list_window(turns.len(), area.height, selected);
    let width = usize::from(area.width);
    let mut lines = Vec::with_capacity(height);
    for (index, turn) in turns.iter().enumerate().skip(start).take(height) {
        let is_selected = index == selected;
        let number = session.timeline.turn_number(index);
        let state = match turn.state {
            TimelineTurnState::Running => "…",
            TimelineTurnState::Failed => "✗",
            TimelineTurnState::Cancelled => "⊘",
            TimelineTurnState::Completed => " ",
        };
        let tools: usize = turn
            .rounds
            .iter()
            .flat_map(|round| round.blocks.iter())
            .filter(|block| block.tool.is_some())
            .count();
        let preview = turn.user_text.lines().next().unwrap_or("").trim();
        let preview_width = width.saturating_sub(30).max(10);
        let marker = if is_selected { "▶" } else { " " };
        let mut spans = vec![Span::styled(
            format!(
                " {marker} {number:>3} {state} {}",
                fit_width(preview, preview_width)
            ),
            Style::new().fg(if is_selected {
                theme.text.bright
            } else {
                theme.text.primary
            }),
        )];
        let mut meta = format!("  {tools} 工具");
        if turn.offloaded {
            meta.push_str(" · 已卸载");
        }
        if !turn.sealed {
            meta.push_str(" · 未封口");
        }
        spans.push(Span::styled(meta, Style::new().fg(theme.text.dim)));
        let line = Line::from(spans);
        let visual = workspace_visual(app, WorkspaceHit::HistoryTurn(index), is_selected);
        let line = line.style(visual.surface_style(theme, theme.surface.highlight));
        register_workspace_region(
            hit_map,
            row_rect(area, index.saturating_sub(start)),
            area,
            WorkspaceHit::HistoryTurn(index),
            z::WORKSPACE_ROW,
            &line,
        );
        lines.push(line);
    }
    f.render_widget(Paragraph::new(lines), area);
}
