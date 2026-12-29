//! V2 fullscreen agent shell.
//!
//! Owns fullscreen view state, transcript cache, hit-testing, message menus and
//! fullscreen rendering. Composer / status helpers live in the parent `chrome`
//! module and are re-exported by `super`.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::*;
use crate::app::session::SessionState;
use crate::app::transcript_view::TimelineBlockKind;
use crate::app::{App, NoticeLevel};
use crate::theme::Theme;
use crate::ui::v2::adapter;
use crate::ui::v2::chrome;
use crate::ui::v2::fullscreen as ui_fullscreen;
use crate::ui::v2::fullscreen::{FullscreenState, MessageAction, MessageMenu, MessageRole};
use crate::ui::v2::hit::{
    AgentTarget, HitMapBuilder, PointerTarget, ScrollbarPart, VisualAnchor, anchor_region,
    line_region, z,
};
use crate::ui::v2::scrollbar::ScrollbarMetrics;
use crate::ui::v2::sidebar;
use crate::ui::v2::transcript::BlockState;
use crate::ui::v2::transcript::{TodoBlock, compose_todo_panel};
use cache::TranscriptCaches;
use ratatui::crossterm::event::MouseButton;

pub(super) fn handle_fullscreen_menu_key(
    app: &mut App,
    view: &mut FullscreenView,
    key: &ratatui::crossterm::event::KeyEvent,
) {
    use ratatui::crossterm::event::KeyModifiers;

    match key.code {
        KeyCode::Char('q' | 'c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.quit = true;
        }
        KeyCode::Up => {
            if let Some(menu) = view.menu.as_mut() {
                menu.move_selection(-1);
            }
        }
        KeyCode::Down => {
            if let Some(menu) = view.menu.as_mut() {
                menu.move_selection(1);
            }
        }
        KeyCode::Enter | KeyCode::Char('c') => {
            if let Some(action) = view.menu.as_ref().and_then(MessageMenu::activate) {
                activate_message_action(app, view, action);
            }
        }
        KeyCode::Esc => view.close_menu(),
        _ => {}
    }
}

pub(super) fn activate_message_action(
    app: &mut App,
    view: &mut FullscreenView,
    action: MessageAction,
) {
    match action {
        MessageAction::CopyMarkdown => {
            let copied = view.menu.as_ref().and_then(|menu| {
                assistant_markdown(app, &menu.turn_id, &menu.block_id).map(|markdown| {
                    crate::terminal::clipboard::copy_osc52(&markdown)
                        .map_err(|error| error.to_string())
                })
            });
            match copied {
                Some(Ok(())) => {
                    app.toast(NoticeLevel::Info, "已复制 Markdown");
                    view.close_menu();
                }
                Some(Err(error)) => {
                    app.toast(NoticeLevel::Error, format!("复制失败：{error}"));
                }
                None => {
                    app.toast(NoticeLevel::Error, "找不到可复制的助手正文");
                    view.close_menu();
                }
            }
        }
        MessageAction::UndoFromHere => {
            if let Some(turn_id) = view.menu.as_ref().map(|menu| menu.turn_id.clone()) {
                app.confirm_undo_turn(turn_id);
            }
            view.close_menu();
        }
        MessageAction::Retry | MessageAction::Fork => {}
    }
}

pub(super) fn assistant_markdown(app: &App, turn_id: &str, block_id: &str) -> Option<String> {
    let session = app.active_session()?;
    let turn = session
        .timeline
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)?;
    let mut exact = None;
    let mut all = Vec::new();
    for block in turn.rounds.iter().flat_map(|round| &round.blocks) {
        if block.kind != TimelineBlockKind::Text || block.text.trim().is_empty() {
            continue;
        }
        all.push(block.text.as_str());
        if block.block_id == block_id {
            exact = Some(block.text.clone());
        }
    }
    exact.or_else(|| (!all.is_empty()).then(|| all.join("\n\n")))
}

#[derive(Debug, Default)]
pub(crate) struct FullscreenView {
    /// Single source of truth for pointer transitions.
    pub(super) pointer_state: super::pointer::PointerState,
    /// Rendering mirror derived from `pointer_state` after every event batch.
    pub(super) pointer: FullscreenState,
    /// 每会话独立的 transcript 渲染缓存（切 tab 零重渲染）。
    pub(super) transcripts: TranscriptCaches,
    pub(super) body_area: Rect,
    pub(super) visible_start: usize,
    pub(super) body_height: u16,
    pub(super) viewport_offset: usize,
    pub(super) menu: Option<MessageMenu>,
    /// 当前生效的待办清单（最后一次成功 `todo_write` 的入参）。
    ///
    /// 由 [`FullscreenView::sync_todo`] 按 `(session_id, timeline.version)` 缓存：
    /// 清单要参与**布局**（面板占几行），所以必须在本帧渲染前拿到，不能等
    /// transcript 缓存同步时再顺手算。
    pub(super) current_todo: Option<TodoBlock>,
    pub(super) current_todo_key: Option<(String, u64)>,
    pub(super) a2ui_ui: crate::ui::v2::a2ui::A2uiSurfaceUiState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MessageHit {
    pub(super) turn_id: String,
    pub(super) block_id: String,
    pub(super) role: MessageRole,
}

impl FullscreenView {
    pub(super) fn open_menu(&mut self, hit: MessageHit, column: u16, row: u16) {
        self.menu = Some(MessageMenu::new(
            hit.turn_id,
            hit.block_id,
            hit.role,
            Position::new(column, row),
        ));
    }

    pub(super) fn close_menu(&mut self) {
        self.menu = None;
    }

    /// 刷新 sticky 待办面板的数据源。
    ///
    /// 倒扫整条 timeline 是 O(块数)，不能每帧做；按 `(session_id, timeline.version)`
    /// 缓存，版本没动就直接复用。切会话时 key 必然不同，无需显式失效。
    pub(super) fn sync_todo(&mut self, app: &App) {
        let Some(session) = app.active_session() else {
            self.current_todo = None;
            self.current_todo_key = None;
            return;
        };
        let key = (session.session_id.clone(), session.timeline.version);
        if self.current_todo_key.as_ref() == Some(&key) {
            return;
        }
        self.current_todo = adapter::current_todo(&session.timeline);
        self.current_todo_key = Some(key);
    }
}

impl FullscreenView {
    fn can_scroll(&self, app: &App) -> bool {
        app.active_session_id()
            .is_some_and(|id| self.transcripts.len_for(&id) > usize::from(self.body_height))
    }

    pub(super) fn max_offset(&self, app: &App) -> usize {
        app.active_session_id().map_or(0, |id| {
            self.transcripts
                .len_for(&id)
                .saturating_sub(usize::from(self.body_height))
        })
    }

    pub(super) fn scroll_up(&mut self, app: &mut App, lines: usize) {
        if !self.can_scroll(app) {
            app.scroll_bottom();
            return;
        }
        self.release_user_pin(app);
        app.scroll_up(lines);
        self.clamp_scroll(app);
    }

    pub(super) fn scroll_down(&mut self, app: &mut App, lines: usize) {
        self.release_user_pin(app);
        app.scroll_down(lines);
        self.clamp_scroll(app);
    }

    pub(super) fn page_up(&mut self, app: &mut App) {
        let at_limit = app
            .active_session()
            .is_some_and(|session| session.scroll.offset >= self.max_offset(app));
        let (has_more, loading) = app.active_session().map_or((false, false), |session| {
            (session.timeline.has_more, session.loading_older)
        });
        self.scroll_up(app, 20);
        if at_limit && has_more && !loading {
            app.load_older();
        }
    }

    pub(super) fn clamp_scroll(&mut self, app: &mut App) {
        let max_offset = self.max_offset(app);
        let Some(session_id) = app.active_session_id() else {
            return;
        };
        if let Some(session) = app.sessions.get_mut(&session_id) {
            if session.pending_user_pin.is_some() || session.pinned_user_turn.is_some() {
                session.scroll.offset = self.viewport_offset;
                session.scroll.tween = None;
                return;
            }
            if max_offset == 0 {
                session.scroll.follow = true;
                session.scroll.offset = 0;
            } else if session.scroll.follow {
                session.scroll.offset = 0;
            } else {
                session.scroll.offset = session.scroll.offset.min(max_offset);
            }
        }
    }

    fn release_user_pin(&self, app: &mut App) {
        if let Some(session) = app.active_session_mut()
            && (session.pending_user_pin.is_some() || session.pinned_user_turn.is_some())
        {
            session.scroll.offset = self.viewport_offset;
            session.scroll.tween = None;
        }
    }
}

mod brand;
mod cache;
mod render;

pub(crate) use render::draw_fullscreen_agent;

#[cfg(test)]
mod exec_panel_tests {
    use super::brand::{exec_panel_height, exec_panel_lines};
    use super::render::fullscreen_layout;
    use super::*;
    use crate::app::session::SessionState;
    use crate::theme::{ColorSupport, ThemeKind};

    fn theme() -> Theme {
        Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor)
    }

    fn text_of(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn app_with_exec_session(running: bool) -> App {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("s1".into());
        app.sessions
            .insert("s1".into(), SessionState::new("s1".into()));
        if running {
            if let Some(session) = app.sessions.get_mut("s1") {
                session
                    .exec_panel
                    .append_delta("e1", 0, 6, "hello\n", false);
            }
        }
        app
    }

    /// **高度规则**：正文 ≥10 行才划面板；比例 clamp 在 4..=10。
    #[test]
    fn exec_panel_height_follows_ratio_with_bounds() {
        assert_eq!(exec_panel_height(30), 6);
        assert_eq!(exec_panel_height(100), 10);
        assert_eq!(exec_panel_height(20), 4);
        assert_eq!(exec_panel_height(9), 0, "正文不足 10 行不划面板");
    }

    /// **布局单点分割**：有运行中 exec → body 底部划出面板、bottom 位置不动；
    /// 无运行中 exec → 几何与旧布局完全一致（零回归面）。
    #[test]
    fn layout_splits_only_while_exec_running() {
        let area = Rect::new(0, 0, 80, 40);
        let theme = theme();

        let (plain_body, plain_bottom, plain_panel) = fullscreen_layout(
            &app_with_exec_session(false),
            area,
            &theme,
            &FullscreenView::default(),
        );
        assert!(plain_panel.is_none(), "无运行中 exec 不得划面板");

        let (body, bottom, panel) = fullscreen_layout(
            &app_with_exec_session(true),
            area,
            &theme,
            &FullscreenView::default(),
        );
        let panel = panel.expect("运行中 exec 必须划面板");
        assert_eq!(body.width, plain_body.width);
        assert!(body.height < plain_body.height, "正文让出面板行数");
        assert_eq!(bottom, plain_bottom, "composer 区几何不动");
        assert_eq!(panel.height, exec_panel_height(plain_body.height));
        assert_eq!(panel.y, plain_body.bottom().saturating_sub(panel.height));
        assert_eq!(body.bottom(), panel.y, "面板紧贴正文底部");
    }

    /// **面板内容**：头部带命令与标注，正文是尾窗的**最后**几行（跟随），
    /// ANSI 序列剥离，行数恰好填满面板高度。
    #[test]
    fn exec_panel_lines_render_header_and_tail_follow() {
        let mut entry = crate::app::exec_panel::ExecPanelEntry::default();
        entry.command = "cargo test".into();
        entry.tail = "\x1b[31mred\x1b[0m\nline2\nline3\nline4\nline5".into();
        entry.gap = true;
        entry.spilled = true;

        let lines = exec_panel_lines(&entry, 40, 4, &theme());
        assert_eq!(lines.len(), 4, "头部 + 3 行尾窗");
        let rendered = text_of(&lines);
        assert!(rendered.contains("cargo test"), "头部必须有命令");
        assert!(rendered.contains("断流"), "gap 必须显式标注");
        assert!(rendered.contains("泄洪"), "泄洪必须显式标注");
        assert!(!rendered.contains('\x1b'), "ANSI 必须剥离");
        let body = rendered.split('\n').skip(1).collect::<Vec<_>>().join("\n");
        assert_eq!(body, "line3\nline4\nline5", "跟随尾窗只留最后 N 行");
    }
}
