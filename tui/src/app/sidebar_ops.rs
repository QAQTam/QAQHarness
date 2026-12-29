//! 左侧常驻工作区会话树状态与键盘交互。
//!
//! 把原 `Ctrl+L` 的工作区分组、归档切换、刷新与会话生命周期动作直接下沉到
//! 左侧常驻栏，同时保持纯键盘可达（`Ctrl+L` / `Alt+S` 聚焦、`Alt+B` 收折）。

use std::collections::HashSet;
use std::time::Duration;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, ConfirmAction, Overlay};
use crate::protocol::{ActivityState, SessionSummary};
use crate::ui::v2::sidebar::RAIL_MIN_TOTAL_WIDTH;

const UNGROUPED_KEY: &str = "__ungrouped__";

/// 左侧常驻会话栏状态。
#[derive(Debug, Clone)]
pub struct SidebarState {
    pub open: bool,
    pub focused: bool,
    pub selected: usize,
    pub scroll: usize,
    pub show_archived: bool,
    pub filter: String,
    pub filtering: bool,
    pub collapsed: HashSet<String>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            open: true,
            focused: false,
            selected: 0,
            scroll: 0,
            show_archived: false,
            filter: String::new(),
            filtering: false,
            collapsed: HashSet::new(),
        }
    }
}

/// 侧栏可见行（渲染与键盘/鼠标分发共用同一数据源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarItem {
    Group {
        key: String,
        label: String,
        count: usize,
        missing_dir: bool,
        collapsed: bool,
        workspace_path: Option<String>,
    },
    Session {
        session_id: String,
        title: String,
        activity: Option<ActivityState>,
        loaded: bool,
        is_open: bool,
        is_active: bool,
        archived: bool,
        workspace_path: Option<String>,
    },
}

pub(crate) fn display_title(summary: &SessionSummary) -> String {
    if let Some(title) = summary.title.as_deref().filter(|t| !t.trim().is_empty()) {
        return title.to_owned();
    }
    if let Some(cwd) = summary.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
        let trimmed = cwd.trim_end_matches(['/', '\\']);
        return match trimmed.rsplit_once(['/', '\\']) {
            Some((_, tail)) if !tail.is_empty() => tail.to_owned(),
            _ => trimmed.to_owned(),
        };
    }
    summary.session_id.as_str().to_owned()
}

fn session_matches_filter(entry: &SessionSummary, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let needle = query.to_ascii_lowercase();
    if display_title(entry).to_ascii_lowercase().contains(&needle) {
        return true;
    }
    if entry.session_id.as_str().to_ascii_lowercase().contains(&needle) {
        return true;
    }
    entry
        .cwd
        .as_deref()
        .is_some_and(|cwd| cwd.to_ascii_lowercase().contains(&needle))
}

impl App {
    /// 当前终端宽度下左侧栏是否实际可见。
    pub fn is_sidebar_visible(&self) -> bool {
        self.sidebar.open && self.terminal_width >= RAIL_MIN_TOTAL_WIDTH
    }

    /// 构造左侧栏工作区树行列表（非子代理、过滤归档/搜索/cwd、按注册表分组）。
    pub fn sidebar_items(&self) -> Vec<SidebarItem> {
        let active_id = self.active_session_id();
        let query = self.sidebar.filter.trim();
        let filtering = !query.is_empty();

        let entries: Vec<&SessionSummary> = self
            .session_list_cache
            .iter()
            .filter(|entry| !self.is_subagent_session(entry.session_id.as_str()))
            .filter(|entry| self.session_matches_cwd_filter(entry))
            .filter(|entry| {
                let is_open = self.tabs.iter().any(|tab| tab == entry.session_id.as_str());
                self.sidebar.show_archived || !entry.archived || is_open
            })
            .filter(|entry| session_matches_filter(entry, query))
            .collect();

        let build_session = |entry: &SessionSummary, workspace_path: Option<String>| {
            let session_id = entry.session_id.as_str().to_owned();
            let activity = self
                .activity_cache
                .get(&session_id)
                .copied()
                .or(Some(entry.activity));
            let is_open = self.tabs.iter().any(|tab| tab == &session_id);
            let is_active = active_id.as_deref() == Some(session_id.as_str());
            SidebarItem::Session {
                title: display_title(entry),
                activity,
                loaded: entry.activity != ActivityState::Idle,
                is_open,
                is_active,
                archived: entry.archived,
                workspace_path,
                session_id,
            }
        };

        if self.workspaces.is_empty() {
            return entries
                .into_iter()
                .map(|entry| build_session(entry, entry.cwd.clone()))
                .collect();
        }

        let mut remaining = entries;
        let mut items = Vec::new();
        for workspace in &self.workspaces {
            let mut in_group = Vec::new();
            remaining.retain(|entry| {
                if entry
                    .workspace_id
                    .as_ref()
                    .is_some_and(|id| id.as_str() == workspace.id.as_str())
                {
                    in_group.push(*entry);
                    false
                } else {
                    true
                }
            });
            if in_group.is_empty() {
                continue;
            }
            let key = workspace.id.as_str().to_owned();
            let collapsed = !filtering && self.sidebar.collapsed.contains(&key);
            let label = if workspace.title.trim().is_empty() {
                crate::app::truncate_str(&workspace.path, 20)
            } else {
                workspace.title.clone()
            };
            let ws_path = (!workspace.missing_dir).then(|| workspace.path.clone());
            items.push(SidebarItem::Group {
                key,
                label,
                count: in_group.len(),
                missing_dir: workspace.missing_dir,
                collapsed,
                workspace_path: ws_path.clone(),
            });
            if !collapsed {
                for entry in in_group {
                    items.push(build_session(entry, ws_path.clone()));
                }
            }
        }

        if !remaining.is_empty() {
            let collapsed = !filtering && self.sidebar.collapsed.contains(UNGROUPED_KEY);
            items.push(SidebarItem::Group {
                key: UNGROUPED_KEY.to_owned(),
                label: "未分组".to_owned(),
                count: remaining.len(),
                missing_dir: false,
                collapsed,
                workspace_path: None,
            });
            if !collapsed {
                for entry in remaining {
                    items.push(build_session(entry, entry.cwd.clone()));
                }
            }
        }

        items
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar.open = !self.sidebar.open;
        if !self.sidebar.open {
            self.sidebar.focused = false;
            self.sidebar.filtering = false;
        }
        self.redraw_requested = true;
    }

    pub fn focus_sidebar(&mut self) {
        self.sidebar.open = true;
        self.sidebar.focused = true;
        self.sidebar.filtering = false;
        self.refresh_session_list_if_stale();
        let items = self.sidebar_items();
        if let Some(active_idx) = items
            .iter()
            .position(|item| matches!(item, SidebarItem::Session { is_active: true, .. }))
        {
            self.sidebar.selected = active_idx;
        } else if !items.is_empty() {
            self.sidebar.selected = self.sidebar.selected.min(items.len() - 1);
        } else {
            self.sidebar.selected = 0;
        }
        self.redraw_requested = true;
    }

    pub fn toggle_sidebar_focus(&mut self) {
        if self.sidebar.focused {
            self.sidebar.focused = false;
            self.sidebar.filtering = false;
        } else {
            self.focus_sidebar();
        }
        self.redraw_requested = true;
    }

    pub fn sidebar_toggle_archived(&mut self) {
        self.sidebar.show_archived = !self.sidebar.show_archived;
        self.sidebar.selected = 0;
        self.sidebar.scroll = 0;
        self.redraw_requested = true;
    }

    pub fn sidebar_start_filter(&mut self) {
        self.sidebar.open = true;
        self.sidebar.focused = true;
        self.sidebar.filtering = true;
        self.redraw_requested = true;
    }

    pub fn sidebar_new_session(&mut self) {
        let items = self.sidebar_items();
        let workspace_path = match items.get(self.sidebar.selected) {
            Some(SidebarItem::Group { workspace_path, .. }) => workspace_path.clone(),
            Some(SidebarItem::Session { workspace_path, .. }) => workspace_path.clone(),
            None => None,
        };
        self.sidebar.focused = false;
        self.sidebar.filtering = false;
        match workspace_path {
            Some(path) => self.new_session_with_cwd(Some(path)),
            None => self.new_session(),
        }
    }

    pub fn sidebar_activate_row(&mut self, index: usize) {
        let items = self.sidebar_items();
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        self.sidebar.selected = index;
        match item {
            SidebarItem::Group { key, .. } => {
                if !self.sidebar.collapsed.remove(&key) {
                    self.sidebar.collapsed.insert(key);
                }
            }
            SidebarItem::Session { session_id, .. } => {
                self.sidebar.focused = false;
                self.sidebar.filtering = false;
                self.open_session_tab(&session_id);
            }
        }
        self.redraw_requested = true;
    }

    pub fn sidebar_scroll_list(&mut self, up: bool, lines: usize) {
        let count = self.sidebar_items().len();
        if count == 0 {
            self.sidebar.scroll = 0;
            return;
        }
        if up {
            self.sidebar.scroll = self.sidebar.scroll.saturating_sub(lines);
        } else {
            self.sidebar.scroll = self
                .sidebar
                .scroll
                .saturating_add(lines)
                .min(count.saturating_sub(1));
        }
        self.redraw_requested = true;
    }

    pub(crate) fn refresh_session_list_if_stale(&mut self) {
        let stale = self
            .session_list_at
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true);
        if stale {
            self.fetch_session_list();
        } else {
            self.fetch_workspaces();
        }
    }

    /// 左侧栏键盘焦点模式；未聚焦时返回 `false` 放行给后续路由。
    pub(super) fn sidebar_key(&mut self, key: KeyEvent) -> bool {
        if !self.sidebar.focused || !self.sidebar.open || !self.overlays.is_empty() {
            return false;
        }

        let items = self.sidebar_items();
        let count = items.len();
        if count > 0 {
            self.sidebar.selected = self.sidebar.selected.min(count - 1);
        } else {
            self.sidebar.selected = 0;
        }

        if self.sidebar.filtering {
            match key.code {
                KeyCode::Esc => {
                    if self.sidebar.filter.is_empty() {
                        self.sidebar.filtering = false;
                    } else {
                        self.sidebar.filter.clear();
                        self.sidebar.selected = 0;
                        self.sidebar.scroll = 0;
                    }
                    return true;
                }
                KeyCode::Enter => {
                    self.sidebar.filtering = false;
                    return true;
                }
                KeyCode::Backspace => {
                    self.sidebar.filter.pop();
                    self.sidebar.selected = 0;
                    self.sidebar.scroll = 0;
                    return true;
                }
                KeyCode::Up => {
                    if count > 0 {
                        self.sidebar.selected = self.sidebar.selected.saturating_sub(1);
                    }
                    return true;
                }
                KeyCode::Down => {
                    if count > 0 {
                        self.sidebar.selected = (self.sidebar.selected + 1).min(count - 1);
                    }
                    return true;
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.sidebar.filter.push(c);
                    self.sidebar.selected = 0;
                    self.sidebar.scroll = 0;
                    return true;
                }
                _ => return true,
            }
        }

        match key.code {
            KeyCode::Esc => {
                self.sidebar.focused = false;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if count > 0 {
                    self.sidebar.selected = self.sidebar.selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 {
                    self.sidebar.selected = (self.sidebar.selected + 1).min(count - 1);
                }
            }
            KeyCode::Home => self.sidebar.selected = 0,
            KeyCode::End => self.sidebar.selected = count.saturating_sub(1),
            KeyCode::PageUp => {
                self.sidebar.selected = self.sidebar.selected.saturating_sub(10);
            }
            KeyCode::PageDown => {
                if count > 0 {
                    self.sidebar.selected = (self.sidebar.selected + 10).min(count - 1);
                }
            }
            KeyCode::Enter => {
                self.sidebar_activate_row(self.sidebar.selected);
            }
            KeyCode::Char(' ') => {
                if let Some(key_to_toggle) = self.owning_group_key(&items, self.sidebar.selected)
                    && !self.sidebar.collapsed.remove(&key_to_toggle)
                {
                    self.sidebar.collapsed.insert(key_to_toggle);
                }
            }
            KeyCode::Char('/') => {
                self.sidebar.filtering = true;
            }
            KeyCode::Char('n') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.sidebar_new_session();
            }
            KeyCode::Char('a') => {
                self.sidebar_toggle_archived();
            }
            KeyCode::Char('r') => {
                self.fetch_session_list();
            }
            KeyCode::Char('x') => {
                if let Some(SidebarItem::Session { session_id, .. }) =
                    items.get(self.sidebar.selected)
                {
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::ArchiveSession(session_id.clone()),
                    });
                }
            }
            KeyCode::Char('u') => {
                if let Some(SidebarItem::Session { session_id, .. }) =
                    items.get(self.sidebar.selected)
                {
                    self.unarchive_session(session_id.clone());
                }
            }
            KeyCode::Char('D') => {
                if let Some(SidebarItem::Session { session_id, .. }) =
                    items.get(self.sidebar.selected)
                {
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::DeleteSession(session_id.clone()),
                    });
                }
            }
            _ => return false,
        }
        true
    }

    fn owning_group_key(&self, items: &[SidebarItem], index: usize) -> Option<String> {
        for item in items.get(..=index)?.iter().rev() {
            if let SidebarItem::Group { key, .. } = item {
                return Some(key.clone());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MemberBackend, SessionId, ToolMode, WorkspaceEntry, WorkspaceId};

    fn make_session(
        id: &str,
        title: Option<&str>,
        ws: Option<&str>,
        archived: bool,
        activity: ActivityState,
    ) -> SessionSummary {
        SessionSummary {
            session_id: SessionId::new(id).expect("session id"),
            title: title.map(str::to_owned),
            workspace_id: ws.map(|w| WorkspaceId::new(w).expect("ws id")),
            cwd: Some("/tmp/repo".into()),
            archived,
            model_selection: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from: None,
            backend: MemberBackend::NativeSession,
            activity,
            created_at_ms: 0,
            updated_at_ms: 0,
            roster: None,
        }
    }

    fn make_workspace(id: &str, title: &str) -> WorkspaceEntry {
        WorkspaceEntry {
            id: WorkspaceId::new(id).expect("ws id"),
            title: title.into(),
            path: format!("/tmp/{id}"),
            session_ids: Vec::new(),
            missing_dir: false,
            order: 0,
        }
    }

    #[test]
    fn sidebar_items_group_by_workspace_and_respect_collapse() {
        let (mut app, _rx) = App::new_for_test();
        app.workspaces = vec![make_workspace("ws-a", "Alpha")];
        app.session_list_cache = vec![
            make_session("s1", Some("First"), Some("ws-a"), false, ActivityState::Idle),
            make_session("s2", Some("Loose"), None, false, ActivityState::Running),
            make_session("s3", Some("Old"), Some("ws-a"), true, ActivityState::Idle),
        ];

        let items = app.sidebar_items();
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[0], SidebarItem::Group { label, count: 1, .. } if label == "Alpha"));
        assert!(matches!(&items[1], SidebarItem::Session { session_id, .. } if session_id == "s1"));
        assert!(matches!(&items[2], SidebarItem::Group { label, count: 1, .. } if label == "未分组"));
        assert!(matches!(&items[3], SidebarItem::Session { session_id, .. } if session_id == "s2"));

        // 折叠 Alpha 后只剩组头
        app.sidebar.collapsed.insert("ws-a".into());
        let collapsed = app.sidebar_items();
        assert_eq!(collapsed.len(), 3);
        assert!(matches!(&collapsed[0], SidebarItem::Group { collapsed: true, .. }));
        assert!(matches!(&collapsed[1], SidebarItem::Group { label, .. } if label == "未分组"));

        // 搜索过滤会穿透折叠并匹配标题
        app.sidebar.filter = "first".into();
        let filtered = app.sidebar_items();
        assert_eq!(filtered.len(), 2);
        assert!(matches!(&filtered[1], SidebarItem::Session { session_id, .. } if session_id == "s1"));

        // 开启归档后能看到 s3
        app.sidebar.filter.clear();
        app.sidebar.collapsed.clear();
        app.sidebar.show_archived = true;
        let with_archived = app.sidebar_items();
        assert!(with_archived.iter().any(|item| matches!(item, SidebarItem::Session { session_id, archived: true, .. } if session_id == "s3")));
    }

    #[test]
    fn sidebar_keyboard_navigation_and_filter_flow() {
        let (mut app, _rx) = App::new_for_test();
        app.workspaces = vec![make_workspace("ws-a", "Alpha")];
        app.session_list_cache = vec![
            make_session("s1", Some("Build fix"), Some("ws-a"), false, ActivityState::Idle),
            make_session("s2", Some("UI polish"), Some("ws-a"), false, ActivityState::Idle),
        ];
        app.terminal_width = 120;
        app.focus_sidebar();
        assert!(app.sidebar.focused);

        // 下移到 s1，按 Space 折叠所属分组
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(app.sidebar.collapsed.contains("ws-a"));

        // `/` 进入过滤，输入 "polish"，Enter 收起输入光标并保留过滤
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        for ch in "polish".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.sidebar.filtering);
        let items = app.sidebar_items();
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[1], SidebarItem::Session { session_id, .. } if session_id == "s2"));

        // Esc 退出侧栏焦点
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.sidebar.focused);
    }
}
