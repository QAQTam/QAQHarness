use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::state::AppState;
use crate::theme::Theme;

pub fn sidebar_lines(state: &AppState, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        "sessions".to_string(),
        Style::default().fg(theme.text_dim).add_modifier(Modifier::BOLD),
    )));
    if state.sessions.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (none)".to_string(),
            Style::default().fg(theme.text_dim),
        )));
        return lines;
    }
    for (index, summary) in state.sessions.iter().enumerate() {
        let selected = match &state.session_id {
            Some(active) => active == &summary.session_id,
            None => index == state.session_index,
        };
        let pointer = if selected { "▸ " } else { "  " };
        let label = summary
            .title
            .clone()
            .unwrap_or_else(|| summary.session_id.to_string());
        let activity = format!("{:?}", summary.activity);
        let style = if selected {
            Style::default()
                .fg(theme.text)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text_dim)
        };
        lines.push(Line::from(vec![
            Span::styled(pointer.to_string(), style),
            Span::styled(clip(&label, width.saturating_sub(pointer.len() + 2)), style),
        ]));
        if selected {
            lines.push(Line::from(Span::styled(
                format!("    {}", clip(&activity, width.saturating_sub(4))),
                Style::default().fg(theme.running),
            )));
        }
    }
    lines
}

pub fn clip(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}