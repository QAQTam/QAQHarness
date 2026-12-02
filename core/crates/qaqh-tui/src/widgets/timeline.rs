use qaqh_protocol::ToolCallStatus;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::markdown::{one_line, render_markdown};
use crate::state::{AppState, Entry, EntryKind};
use crate::theme::Theme;

const OUTPUT_TAIL_LINES: usize = 6;

pub fn entry_lines(entry: &Entry, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let (glyph, color) = match entry.kind {
        EntryKind::User => ("›", theme.user),
        EntryKind::Answer => ("◆", theme.assistant),
        EntryKind::Reasoning => ("·", theme.thinking),
        EntryKind::Tool => match entry.status {
            Some(ToolCallStatus::Succeeded) => ("✔", theme.success),
            Some(ToolCallStatus::Failed) | Some(ToolCallStatus::Indeterminate) => ("✖", theme.error),
            Some(ToolCallStatus::Cancelled) => ("⊘", theme.text_dim),
            Some(ToolCallStatus::AwaitingInteraction) => ("?", theme.warning),
            _ => ("◐", theme.running),
        },
        EntryKind::Result => ("↳", theme.text_dim),
        EntryKind::System => ("!", theme.system),
        EntryKind::Handoff => ("⇄", theme.system),
        EntryKind::Notice => ("·", theme.text_dim),
    };
    let header = if entry.title.is_empty() {
        glyph.to_string()
    } else {
        format!("{glyph} {}", entry.title)
    };
    out.push(Line::from(Span::styled(
        header,
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    )));
    let body_width = width.saturating_sub(2).max(8);
    if !entry.text.is_empty() {
        match entry.kind {
            EntryKind::Tool | EntryKind::Result => {
                let text = one_line(&entry.text);
                let shown: String = text.chars().take(body_width).collect();
                out.push(Line::from(vec![
                    Span::styled("  ", Style::default()),
                    Span::styled(shown, Style::default().fg(theme.text_dim)),
                ]));
            }
            EntryKind::Reasoning => {
                if !entry.collapsed {
                    for line in render_markdown(&entry.text, body_width, theme) {
                        out.push(indent(line, "  "));
                    }
                }
            }
            _ => {
                for line in render_markdown(&entry.text, body_width, theme) {
                    out.push(indent(line, "  "));
                }
            }
        }
    }
    if !entry.output_tail.is_empty() {
        let tail: Vec<&str> = entry.output_tail.lines().rev().take(OUTPUT_TAIL_LINES).collect();
        for line in tail.into_iter().rev() {
            let shown: String = line.chars().take(body_width).collect();
            out.push(Line::from(vec![
                Span::styled("  │ ", Style::default().fg(theme.border)),
                Span::styled(shown, Style::default().fg(theme.text_dim)),
            ]));
        }
    }
    out
}

fn indent(line: Line<'static>, prefix: &str) -> Line<'static> {
    let mut spans = vec![Span::raw(prefix.to_string())];
    spans.extend(line.spans);
    Line::from(spans)
}

pub fn timeline_lines(state: &AppState, width: usize, height: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for entry in state.timeline.render_window(crate::state::MAX_ENTRIES) {
        lines.extend(entry_lines(entry, width, theme));
        lines.push(Line::default());
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "no messages yet — type below and press Enter",
            Style::default().fg(theme.text_dim),
        )));
    }
    let available = height.max(1);
    let skip = state
        .scroll_from_bottom
        .min(lines.len().saturating_sub(available));
    let start = lines.len().saturating_sub(available).saturating_sub(skip);
    lines.split_off(start)
}

pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}