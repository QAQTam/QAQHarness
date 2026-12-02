use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::state::AppState;
use crate::theme::Theme;

pub fn exec_lines(state: &AppState, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if state.exec.is_empty() {
        return lines;
    }
    for (id, pane) in state.exec.iter() {
        let header = format!(" exec {id} · {}", pane.status);
        lines.push(Line::from(Span::styled(
            crate::widgets::sidebar::clip(&header, width),
            Style::default().fg(theme.tool),
        )));
        for line in pane.preview.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev() {
            lines.push(Line::from(Span::styled(
                format!("  {}", crate::widgets::sidebar::clip(line, width.saturating_sub(2))),
                Style::default().fg(theme.text_dim),
            )));
        }
    }
    lines
}