use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::theme::Theme;

pub fn wrap_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Line<'static>> {
    if width == 0 {
        return vec![Line::from(spans)];
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let style = span.style;
        let text = span.content.into_owned();
        let mut chunk = String::new();
        for ch in text.chars() {
            if ch == '\n' {
                if !chunk.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                out.push(Line::from(std::mem::take(&mut current)));
                used = 0;
                continue;
            }
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > width && used > 0 {
                if !chunk.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                out.push(Line::from(std::mem::take(&mut current)));
                used = 0;
            }
            chunk.push(ch);
            used += w;
        }
        if !chunk.is_empty() {
            current.push(Span::styled(chunk, style));
        }
    }
    if !current.is_empty() {
        out.push(Line::from(current));
    }
    if out.is_empty() {
        out.push(Line::from(Vec::new()));
    }
    out
}

pub fn render_markdown(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut in_code = false;
    for raw in text.split('\n') {
        let trimmed = raw.trim_end();
        if trimmed.trim_start().starts_with("```") {
            in_code = !in_code;
            let fence = trimmed.trim_start().trim_start_matches('`').trim().to_string();
            let label = if in_code { fence } else { String::new() };
            if in_code {
                out.push(Line::from(Span::styled(
                    format!("╭─ {label}"),
                    Style::default().fg(theme.text_dim),
                )));
            } else {
                out.push(Line::from(Span::styled(
                    "╰─",
                    Style::default().fg(theme.text_dim),
                )));
            }
            continue;
        }
        if in_code {
            out.extend(wrap_spans(
                vec![Span::styled(
                    format!("│ {trimmed}"),
                    Style::default().fg(theme.code),
                )],
                width,
            ));
            continue;
        }
        if trimmed.is_empty() {
            out.push(Line::default());
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("# ") {
            out.extend(wrap_spans(
                vec![Span::styled(
                    heading.to_string(),
                    Style::default()
                        .fg(theme.assistant)
                        .add_modifier(Modifier::BOLD),
                )],
                width,
            ));
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("## ") {
            out.extend(wrap_spans(
                vec![Span::styled(
                    heading.to_string(),
                    Style::default().fg(theme.assistant),
                )],
                width,
            ));
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            out.extend(wrap_spans(
                vec![
                    Span::styled("  • ", Style::default().fg(theme.text_dim)),
                    Span::raw(item.to_string()),
                ],
                width,
            ));
            continue;
        }
        if trimmed.starts_with('|') {
            out.extend(wrap_spans(
                vec![Span::styled(
                    trimmed.to_string(),
                    Style::default().fg(theme.text_dim),
                )],
                width,
            ));
            continue;
        }
        out.extend(wrap_spans(
            vec![Span::raw(trimmed.to_string())],
            width,
        ));
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' | '\r' | '\t' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}