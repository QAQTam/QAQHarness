use qaqh_protocol::{InteractionKind, InteractionView};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::Theme;

pub fn approval_lines(interaction: &InteractionView, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let kind = match interaction.kind {
        InteractionKind::Permission => "permission request",
        InteractionKind::Ask => "question",
    };
    lines.push(Line::from(Span::styled(
        format!(" {kind} "),
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        format!(" {}", interaction.title),
        Style::default().fg(theme.text),
    )));
    for line in interaction.body.lines().take(6) {
        lines.push(Line::from(Span::styled(
            format!(" {}", crate::widgets::sidebar::clip(line, width.saturating_sub(2))),
            Style::default().fg(theme.text_dim),
        )));
    }
    if interaction.kind == InteractionKind::Permission {
        lines.push(Line::from(vec![
            Span::styled(" [y]".to_string(), Style::default().fg(theme.success)),
            Span::styled(" approve once ".to_string(), Style::default().fg(theme.text_dim)),
            Span::styled(" [a]".to_string(), Style::default().fg(theme.success)),
            Span::styled(" approve session ".to_string(), Style::default().fg(theme.text_dim)),
            Span::styled(" [n]".to_string(), Style::default().fg(theme.error)),
            Span::styled(" reject ".to_string(), Style::default().fg(theme.text_dim)),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled(" [enter]".to_string(), Style::default().fg(theme.success)),
            Span::styled(" answer with composer ".to_string(), Style::default().fg(theme.text_dim)),
            Span::styled(" [esc]".to_string(), Style::default().fg(theme.error)),
            Span::styled(" dismiss ".to_string(), Style::default().fg(theme.text_dim)),
        ]));
    }
    lines
}