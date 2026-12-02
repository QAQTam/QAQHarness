use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::state::Composer;
use crate::theme::Theme;

pub fn composer_lines(composer: &Composer, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let prompt_style = Style::default()
        .fg(theme.assistant)
        .add_modifier(Modifier::BOLD);
    let text = if composer.buffer.is_empty() {
        String::new()
    } else {
        composer.buffer.clone()
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut remaining = text.as_str();
    let body_width = width.saturating_sub(2).max(8);
    loop {
        let take = byte_limit(remaining, body_width);
        let (head, tail) = remaining.split_at(take);
        lines.push(Line::from(Span::raw(head.to_string())));
        if tail.is_empty() {
            break;
        }
        remaining = tail;
    }
    if lines.is_empty() {
        lines.push(Line::default());
    }
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.into_iter().enumerate() {
        let prefix = if index == 0 { "› " } else { "  " };
        let mut spans = vec![Span::styled(prefix.to_string(), prompt_style)];
        spans.extend(line.spans);
        out.push(Line::from(spans));
    }
    if composer.buffer.is_empty() {
        out[0] = Line::from(vec![
            Span::styled("› ".to_string(), prompt_style),
            Span::styled(
                "ask QAQHarness…".to_string(),
                Style::default().fg(theme.text_dim),
            ),
        ]);
    }
    out
}

pub fn cursor_position(composer: &Composer, area: ratatui::layout::Rect) -> (u16, u16) {
    let body_width = (area.width as usize).saturating_sub(2).max(8);
    let chars: Vec<char> = composer.buffer.chars().collect();
    let mut row = 0usize;
    let mut column = 0usize;
    for ch in chars.iter().take(composer.cursor.min(chars.len())) {
        if *ch == '\n' {
            row += 1;
            column = 0;
            continue;
        }
        column += 1;
        if column >= body_width {
            row += 1;
            column = 0;
        }
    }
    let x = area.x + 2 + column as u16;
    let y = area.y + row as u16;
    (
        x.min(area.x + area.width.saturating_sub(1)),
        y.min(area.y + area.height.saturating_sub(1)),
    )
}

fn byte_limit(text: &str, chars: usize) -> usize {
    if chars == 0 {
        return 0;
    }
    text.char_indices()
        .nth(chars)
        .map(|(index, _)| index)
        .unwrap_or(text.len())
}