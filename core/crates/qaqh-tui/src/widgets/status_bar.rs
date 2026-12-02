use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::state::AppState;
use crate::theme::Theme;

pub fn status_line(state: &AppState, width: usize, theme: &Theme) -> Line<'static> {
    let mode = state.mode.label();
    let activity = format!("{:?}", state.activity).to_lowercase();
    let model = state
        .model
        .clone()
        .unwrap_or_else(|| "model: default".to_string());
    let title = state
        .title
        .clone()
        .or_else(|| state.session_id.as_ref().map(|id| id.to_string()))
        .unwrap_or_else(|| "no session".to_string());
    let usage = state
        .usage
        .as_ref()
        .map(|usage| format!("{}/{} tok", usage.input_tokens, usage.output_tokens))
        .unwrap_or_default();
    let mut right = format!(
        "{model} · {activity} · {mode} · {usage} · {}",
        chrono::Local::now().format("%H:%M")
    );
    let left = format!(" {title} ");
    let left_width = unicode_width::UnicodeWidthStr::width(left.as_str());
    let right_width = unicode_width::UnicodeWidthStr::width(right.as_str());
    if left_width + right_width + 2 > width {
        right = crate::widgets::sidebar::clip(&right, width.saturating_sub(left_width + 2));
    }
    let pad = width
        .saturating_sub(left_width + unicode_width::UnicodeWidthStr::width(right.as_str()))
        .max(1);
    Line::from(vec![
        Span::styled(
            left,
            Style::default()
                .fg(theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(pad), Style::default()),
        Span::styled(right, Style::default().fg(theme.text_dim)),
    ])
}

pub fn error_line(state: &AppState, theme: &Theme) -> Option<Line<'static>> {
    state.error.as_ref().map(|error| {
        Line::from(Span::styled(
            format!(" ! {error}"),
            Style::default().fg(theme.error),
        ))
    })
}