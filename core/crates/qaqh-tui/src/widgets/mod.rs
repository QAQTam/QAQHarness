pub mod approval;
pub mod composer;
pub mod exec_pane;
pub mod sidebar;
pub mod status_bar;
pub mod timeline;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::state::AppState;
use crate::theme::Theme;

const COMPOSER_HEIGHT: u16 = 3;
const SIDEBAR_WIDTH: u16 = 28;
const SIDEBAR_MIN_TOTAL: u16 = 72;

pub fn draw(frame: &mut Frame<'_>, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let composer_height = COMPOSER_HEIGHT.min(area.height.saturating_sub(3)).max(1);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(composer_height),
            Constraint::Length(1),
        ])
        .split(area);
    let body = rows[0];
    let timeline_area = if state.show_sidebar && area.width >= SIDEBAR_MIN_TOTAL {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(SIDEBAR_WIDTH), Constraint::Min(20)])
            .split(body);
        let sidebar = Paragraph::new(sidebar::sidebar_lines(state, columns[0].width as usize, theme))
            .block(
                Block::default()
                    .borders(Borders::RIGHT)
                    .border_style(Style::default().fg(theme.border)),
            );
        frame.render_widget(sidebar, columns[0]);
        columns[1]
    } else {
        body
    };

    let exec_lines = exec_pane::exec_lines(state, timeline_area.width as usize, theme);
    let exec_height = exec_lines.len() as u16;
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(exec_height)])
        .split(timeline_area);
    let lines = timeline::timeline_lines(state, timeline_area.width as usize, split[0].height as usize, theme);
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        split[0],
    );
    if exec_height > 0 {
        frame.render_widget(Paragraph::new(exec_lines), split[1]);
    }

    let composer_lines = composer::composer_lines(
        &state.composer,
        rows[1].width as usize,
        rows[1].height as usize,
        theme,
    );
    frame.render_widget(
        Paragraph::new(composer_lines).block(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(theme.border_active)),
        ),
        rows[1],
    );
    let (cursor_x, cursor_y) = composer::cursor_position(&state.composer, rows[1]);
    frame.set_cursor_position((cursor_x, cursor_y));

    frame.render_widget(
        Paragraph::new(status_bar::status_line(state, rows[2].width as usize, theme)),
        rows[2],
    );

    if let Some(error) = status_bar::error_line(state, theme) {
        let overlay = Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(2),
            width: area.width,
            height: 1,
        };
        frame.render_widget(Clear, overlay);
        frame.render_widget(Paragraph::new(vec![error]), overlay);
    }

    if let Some(interaction) = state.active_interaction() {
        let width = area.width.saturating_sub(8).min(76);
        let height = 10.min(area.height.saturating_sub(4));
        let rect = Rect {
            x: area.x + (area.width.saturating_sub(width)) / 2,
            y: area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        };
        let lines = approval::approval_lines(interaction, width as usize, theme);
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme.warning))
                    .title(" pending "),
            ),
            rect,
        );
    }

    if state.show_help {
        let width = area.width.saturating_sub(8).min(64);
        let height = 14.min(area.height.saturating_sub(4));
        let rect = Rect {
            x: area.x + (area.width.saturating_sub(width)) / 2,
            y: area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        };
        let help = vec![
            Line::from("enter      send prompt"),
            Line::from("shift/alt+enter  newline"),
            Line::from("ctrl+c     quit"),
            Line::from("esc        cancel turn / close overlay"),
            Line::from("ctrl+n     new session"),
            Line::from("tab        switch session"),
            Line::from("ctrl+t     toggle sidebar"),
            Line::from("pgup/pgdn  scroll timeline"),
            Line::from("ctrl+r     toggle reasoning"),
            Line::from("y / a / n  approve once / session / reject"),
        ];
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(help)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(theme.border_active))
                        .title(" keys "),
                )
                .style(Style::default().fg(theme.text).add_modifier(Modifier::BOLD)),
            rect,
        );
    }
}