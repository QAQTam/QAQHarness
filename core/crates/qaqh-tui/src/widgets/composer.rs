use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::state::Composer;
use crate::theme::Theme;

pub fn composer_lines(
    composer: &Composer,
    width: usize,
    height: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let prompt_style = Style::default()
        .fg(theme.assistant)
        .add_modifier(Modifier::BOLD);
    if composer.buffer.is_empty() {
        return vec![Line::from(vec![
            Span::styled("› ".to_string(), prompt_style),
            Span::styled(
                "ask QAQHarness…".to_string(),
                Style::default().fg(theme.text_dim),
            ),
        ])];
    }
    let body_width = width.saturating_sub(2).max(8);
    let visible_rows = height.saturating_sub(1).max(1);
    let (lines, cursor_row, _) = layout_composer(composer, body_width);
    let scroll_y = cursor_row.saturating_sub(visible_rows.saturating_sub(1));
    lines
        .into_iter()
        .enumerate()
        .skip(scroll_y)
        .take(visible_rows)
        .map(|(index, line)| {
            let prefix = if index == 0 { "› " } else { "  " };
            Line::from(vec![
                Span::styled(prefix.to_string(), prompt_style),
                Span::raw(line),
            ])
        })
        .collect()
}

pub fn cursor_position(composer: &Composer, area: ratatui::layout::Rect) -> (u16, u16) {
    let body_width = (area.width as usize).saturating_sub(2).max(8);
    let visible_rows = (area.height as usize).saturating_sub(1).max(1);
    let (_, cursor_row, cursor_col) = layout_composer(composer, body_width);
    let scroll_y = cursor_row.saturating_sub(visible_rows.saturating_sub(1));
    let top_offset = u16::from(area.height > 1);
    let x = area.x + 2 + cursor_col as u16;
    let y = area.y + top_offset + (cursor_row - scroll_y) as u16;
    (
        x.min(area.x + area.width.saturating_sub(1)),
        y.min(area.y + area.height.saturating_sub(1)),
    )
}

fn layout_composer(composer: &Composer, body_width: usize) -> (Vec<String>, usize, usize) {
    let mut lines = vec![String::new()];
    let mut current_width = 0usize;
    let mut cursor_pos = None;
    for (index, ch) in composer.buffer.chars().enumerate() {
        if index == composer.cursor {
            cursor_pos = Some((lines.len() - 1, current_width));
        }
        if ch == '\n' {
            lines.push(String::new());
            current_width = 0;
            continue;
        }
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if current_width + ch_width > body_width && current_width > 0 {
            lines.push(String::new());
            current_width = 0;
        }
        if let Some(last) = lines.last_mut() {
            last.push(ch);
        }
        current_width += ch_width;
    }
    let (cursor_row, cursor_col) = cursor_pos.unwrap_or((lines.len() - 1, current_width));
    (lines, cursor_row, cursor_col)
}