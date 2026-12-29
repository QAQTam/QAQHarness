//! 覆盖层/首页按键路由（自 app/mod.rs 拆分，行为不变）。

use super::*;
use crate::app::transcript_view::TimelineBlockKind;
#[cfg(test)]
use crate::protocol::MemberBackend;

fn move_index(current: usize, count: usize, delta: isize) -> usize {
    if delta < 0 {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        current
            .saturating_add(delta as usize)
            .min(count.saturating_sub(1))
    }
}

impl App {
    /// 标签/观测切换后调用：清掉不属于当前标签 session_id 的 overlay。
    ///
    /// 判据见 [`Overlay::bound_session_id`]——全局 overlay（设置/帮助/会话列表/cwd）保留。
    /// 不这么做的话，`Ctrl+W` 弹出的 `Confirm(CloseTab(旧 session_id))` 会在切标签后
    /// 仍然吃 `y`，把确认动作落到那个已经不在前台的会话上。
    pub(super) fn prune_overlays_for_active_session_id(&mut self) {
        let session_id = self.active_session_id();
        prune_session_id_bound_overlays(&mut self.overlays, session_id.as_deref());
    }

    pub fn open_session_list(&mut self) {
        if self
            .overlays
            .last()
            .is_some_and(|o| matches!(o, Overlay::SessionList { .. }))
        {
            self.overlays.pop();
            return;
        }
        let stale = self
            .session_list_at
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true);
        if stale {
            self.fetch_session_list();
        }
        // 注册表 cheap 且有在途防重入：开页即刷，保证分组数据不过期。
        self.fetch_workspaces();
        self.overlays.push(Overlay::SessionList {
            selected: 0,
            show_archived: false,
            pick: None,
        });
    }

    /// §4.5：Ctrl+T 思考回放——**当前活动回合**的 reasoning body 在内存
    /// （D1 唯一保留点），零抓取。无活动回合/无思考内容 → toast，不推空浮层。
    /// 历史回合不在此列：offloaded 的远端只有预览壳，全文回放 v2 立项。
    pub(crate) fn open_thinking_overlay(&mut self) {
        let Some(session_id) = self.view_session_id() else {
            return;
        };
        let Some(sess) = self.sessions.get(&session_id) else {
            return;
        };
        let mut parts: Vec<String> = Vec::new();
        if let Some(tid) = sess.timeline.running_turn_id()
            && let Some(t) = sess.timeline.turns.iter().find(|t| t.turn_id == tid)
        {
            for r in &t.rounds {
                for b in &r.blocks {
                    if b.kind == TimelineBlockKind::Reasoning && !b.text.is_empty() {
                        parts.push(b.text.clone());
                    }
                }
            }
        }
        if parts.is_empty() {
            self.toast(NoticeLevel::Info, "当前回合没有进行中的思考");
            return;
        }
        self.overlays.push(Overlay::Thinking {
            session_id,
            scroll: 0,
            body: parts.join("\n\n"),
        });
    }

    /// 会话列表的过滤谓词（与渲染一致）。
    pub(crate) fn filtered_sessions(&self, show_archived: bool) -> Vec<usize> {
        self.session_list_cache
            .iter()
            .enumerate()
            // 子代理不是顶层会话：入口在子代理预览条与 Ctrl+↑。侧栏
            // （`sidebar_rows`）与这里必须同口径，否则子代理会从另一个列表漏出来
            // ——而且它每写一条消息都刷新 `updated_at`，每隔几秒就往上跳一次，
            // 把真正的会话顶下去。
            .filter(|(_, m)| !self.is_subagent_session(m.session_id.as_str()))
            .filter(|(_, m)| show_archived || !m.archived)
            .filter(|(_, m)| self.session_matches_cwd_filter(m))
            .map(|(i, _)| i)
            .collect()
    }

    /// 管理台的可见行（分组头 + 会话行）。分组数据源是 `workspace.list` 注册表
    /// 与 `SessionSummary.workspace_id` 的权威匹配；查无此 id / 未分组 / 注册表
    /// 为空（旧 daemon）的会话全部落「未分组」或平面列表，保证任何会话都可见。
    pub(crate) fn manager_rows(&self, show_archived: bool) -> Vec<ManagerRow> {
        let items = self.filtered_sessions(show_archived);
        if self.workspaces.is_empty() {
            return items
                .into_iter()
                .map(|list_index| ManagerRow::Session { list_index })
                .collect();
        }
        let mut remaining = items;
        let mut rows = Vec::new();
        for (group_index, workspace) in self.workspaces.iter().enumerate() {
            let mut in_group = Vec::new();
            remaining.retain(|list_index| {
                if self.session_list_cache[*list_index]
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_str())
                    == Some(workspace.id.as_str())
                {
                    in_group.push(*list_index);
                    false
                } else {
                    true
                }
            });
            if !in_group.is_empty() {
                rows.push(ManagerRow::Group {
                    workspace: Some(group_index),
                });
                rows.extend(
                    in_group
                        .into_iter()
                        .map(|list_index| ManagerRow::Session { list_index }),
                );
            }
        }
        if !remaining.is_empty() {
            rows.push(ManagerRow::Group { workspace: None });
            rows.extend(
                remaining
                    .into_iter()
                    .map(|list_index| ManagerRow::Session { list_index }),
            );
        }
        rows
    }

    /// 行 → 会话 id（越界 / 分组头 = None）。
    pub(crate) fn manager_row_session_id(&self, row: ManagerRow) -> Option<String> {
        let ManagerRow::Session { list_index } = row else {
            return None;
        };
        self.session_list_cache
            .get(list_index)
            .map(|entry| entry.session_id.as_str().to_owned())
    }

    /// 工作区选择模式的确认落点（纯决策；命令发送在 [`App::confirm_workspace_pick`]）。
    ///
    /// `idx` 的候选序 = 注册表序；`Move` 额外提供第 `workspaces.len()` 项 =「未分组」。
    /// `SetCwd` 不提供未分组，且 `missing_dir` 的工作区不可选（目录不在了，
    /// 以该路径建会话/迁运行目录必败——electron 同款守卫）。
    pub(crate) fn resolve_workspace_pick(
        &self,
        action: WorkspacePickAction,
        idx: usize,
    ) -> Option<WorkspacePickTarget> {
        match action {
            WorkspacePickAction::Move => {
                if idx < self.workspaces.len() {
                    Some(WorkspacePickTarget::Move {
                        workspace_id: self.workspaces[idx].id.clone(),
                    })
                } else if idx == self.workspaces.len() {
                    Some(WorkspacePickTarget::Detach)
                } else {
                    None
                }
            }
            WorkspacePickAction::SetCwd => {
                let workspace = self.workspaces.get(idx)?;
                if workspace.missing_dir {
                    return None;
                }
                Some(WorkspacePickTarget::SetCwd {
                    path: workspace.path.clone(),
                })
            }
        }
    }

    /// 进入工作区选择模式（`m`/`M`）。只在会话行上有意义；注册表为空时提示
    /// 先注册，不打开空选择器。
    pub(super) fn open_workspace_pick(
        &mut self,
        selected: usize,
        rows: &[ManagerRow],
        show_archived: bool,
        action: WorkspacePickAction,
    ) {
        if !rows
            .get(selected)
            .is_some_and(|row| matches!(row, ManagerRow::Session { .. }))
        {
            return;
        }
        if self.workspaces.is_empty() {
            self.toast(NoticeLevel::Info, "工作区注册表为空：先按 C 注册工作区");
            return;
        }
        self.replace_overlay(Overlay::SessionList {
            selected,
            show_archived,
            pick: Some(WorkspacePick {
                action,
                selected: 0,
            }),
        });
    }

    /// 选择模式 Enter：决策 → 命令。决议失败（missing_dir / 越界）留在页面并提示。
    pub(super) fn confirm_workspace_pick(&mut self, pick: WorkspacePick, session_id: String) {
        let Some(target) = self.resolve_workspace_pick(pick.action, pick.selected) else {
            if pick.action == WorkspacePickAction::SetCwd
                && let Some(workspace) = self.workspaces.get(pick.selected)
                && workspace.missing_dir
            {
                self.toast(
                    NoticeLevel::Warn,
                    "注册目录已不存在：不能迁移运行目录（以缺失路径开会话必败）",
                );
            }
            return;
        };
        match target {
            WorkspacePickTarget::Move { workspace_id } => {
                // 会话 id 来自 UI 字符串，仍需校验；工作区 id 已是协议强类型。
                let Ok(session) = SessionId::new(&session_id) else {
                    self.toast(NoticeLevel::Error, "会话 id 不合法，未发送");
                    return;
                };
                let workspace = workspace_id;
                self.send_workspace_command(
                    WorkspaceRequest::MoveSession {
                        session_id: session,
                        workspace_id: workspace,
                    },
                    "移入工作区",
                );
            }
            // RingingV3 的 `WorkspaceRequest` 只有 `List/Create/Rename/Delete/MoveSession`
            // 五个原语：**没有**「移出工作区」与「改注册路径」。协议是最高准则
            // （`ADR-0042`），前端不自己发明写路径，也不假装成功——明确报错、
            // 留在页面上，等协议补齐再接线。
            WorkspacePickTarget::Detach => self.toast(
                NoticeLevel::Warn,
                "RingingV3 暂无「移出工作区」原语（WorkspaceRequest 无 detach）",
            ),
            WorkspacePickTarget::SetCwd { .. } => self.toast(
                NoticeLevel::Warn,
                "RingingV3 暂无「迁移工作区路径」原语（WorkspaceRequest 无 set-path）",
            ),
        }
    }

    /// Workspace 会话行点击：索引以管理台可见行（分组头 + 会话行）为准，
    /// 动作与 Enter 完全一致；分组头不是会话，点击只移动焦点语义（无操作）。
    pub fn workspace_open_session(&mut self, filtered_index: usize) {
        let Some(Overlay::SessionList { show_archived, .. }) = self.overlays.last().cloned() else {
            return;
        };
        let Some(row) = self
            .manager_rows(show_archived)
            .get(filtered_index)
            .copied()
        else {
            return;
        };
        let Some(session_id) = self.manager_row_session_id(row) else {
            return;
        };
        self.overlays.pop();
        self.open_session_tab(&session_id);
    }

    /// Workspace 回合行点击：与 History 列表的 Enter 一致，进入只读详情。
    pub fn workspace_open_history(&mut self, selected: usize) {
        let turn_count = self
            .active_session()
            .map(|session| session.timeline.turns.len())
            .unwrap_or(0);
        if selected >= turn_count {
            return;
        }
        self.replace_overlay(Overlay::History {
            selected,
            detail: true,
            scroll: 0,
        });
    }

    /// Todo 行点击：当前版本复用 F6 的全局详情开关，先建立鼠标入口。
    pub fn workspace_toggle_todo_detail(&mut self) {
        self.show_todo_detail = !self.show_todo_detail;
    }

    /// Workspace 返回按钮：严格复用各页面 Esc 的层级语义。
    pub fn workspace_back(&mut self) {
        match self.overlays.last().cloned() {
            Some(Overlay::History {
                selected,
                detail: true,
                ..
            }) => {
                self.replace_overlay(Overlay::History {
                    selected,
                    detail: false,
                    scroll: 0,
                });
            }
            Some(
                Overlay::History { .. }
                | Overlay::SessionList { .. }
                | Overlay::Settings(_)
                | Overlay::Remote(_)
                | Overlay::Subagents { .. }
                | Overlay::Help,
            ) => {
                self.overlays.pop();
            }
            _ if self.inspecting() => self.exit_inspect(),
            _ => self.show_workspace = false,
        }
    }

    /// Workspace 滚轮/方向键移动选择。只处理列表型页面；详情/观测由调用方滚动。
    pub fn workspace_move_selection(&mut self, delta: isize) {
        let Some(overlay) = self.overlays.last().cloned() else {
            return;
        };
        match overlay {
            Overlay::SessionList {
                selected,
                show_archived,
                pick,
            } => {
                // 选择模式下滚轮/方向键移动的是工作区候选，不是会话行。
                if let Some(pick_state) = pick {
                    let candidates = match pick_state.action {
                        WorkspacePickAction::Move => self.workspaces.len() + 1, // 含「未分组」
                        WorkspacePickAction::SetCwd => self.workspaces.len(),
                    };
                    if candidates == 0 {
                        return;
                    }
                    let next = move_index(pick_state.selected, candidates, delta);
                    self.replace_overlay(Overlay::SessionList {
                        selected,
                        show_archived,
                        pick: Some(WorkspacePick {
                            action: pick_state.action,
                            selected: next,
                        }),
                    });
                    return;
                }
                let count = self.manager_rows(show_archived).len();
                if count == 0 {
                    return;
                }
                let next = move_index(selected, count, delta);
                self.replace_overlay(Overlay::SessionList {
                    selected: next,
                    show_archived,
                    pick: None,
                });
            }
            Overlay::History {
                selected,
                detail: false,
                ..
            } => {
                let count = self
                    .active_session()
                    .map(|session| session.timeline.turns.len())
                    .unwrap_or(0);
                if count == 0 {
                    return;
                }
                self.replace_overlay(Overlay::History {
                    selected: move_index(selected, count, delta),
                    detail: false,
                    scroll: 0,
                });
            }
            Overlay::Subagents { selected, filter } => {
                let count = self
                    .active_team_state()
                    .map(|team| team.roster(Some(&filter)).len())
                    .unwrap_or(0);
                if count == 0 {
                    return;
                }
                self.replace_overlay(Overlay::Subagents {
                    selected: move_index(selected, count, delta),
                    filter,
                });
            }
            Overlay::Settings(mut state) => {
                state.move_focus(delta as i32);
                self.replace_overlay(Overlay::Settings(state));
            }
            _ => {}
        }
    }

    /// 设置卡片的滚轮滚动：只滚视口，不动焦点。
    pub fn settings_scroll(&mut self, up: bool, lines: usize) {
        let Some(Overlay::Settings(mut state)) = self.overlays.last().cloned() else {
            return;
        };
        state.scroll = if up {
            state.scroll.saturating_sub(lines)
        } else {
            state.scroll.saturating_add(lines)
        };
        self.replace_overlay(Overlay::Settings(state));
    }

    /// Workspace 滚轮滚动：History 详情有自己的 offset，其它页面走会话视口。
    pub fn workspace_scroll_view(&mut self, up: bool, lines: usize) {
        if let Some(Overlay::History {
            selected,
            detail: true,
            scroll,
        }) = self.overlays.last().cloned()
        {
            self.replace_overlay(Overlay::History {
                selected,
                detail: true,
                scroll: if up {
                    scroll.saturating_add(lines)
                } else {
                    scroll.saturating_sub(lines)
                },
            });
            return;
        }
        if up {
            self.scroll_up(lines);
        } else {
            self.scroll_down(lines);
        }
    }

    /// `resume` 模式只显示当前 cwd 及其子目录下的会话。
    pub(super) fn session_matches_cwd_filter(&self, entry: &SessionSummary) -> bool {
        let Some(filter) = self.session_cwd_filter.as_deref() else {
            return true;
        };
        let Some(cwd) = entry.cwd.as_deref() else {
            return false;
        };

        fn trim_trailing_separators(path: &str) -> &str {
            let trimmed = path.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() { path } else { trimmed }
        }

        let filter = trim_trailing_separators(filter);
        let cwd = trim_trailing_separators(cwd);
        std::path::Path::new(cwd).starts_with(std::path::Path::new(filter))
    }

    /// 首页（无 tab 时）按键：复用会话列表的导航，视觉更直接
    pub(super) fn home_key(&mut self, key: KeyEvent) -> bool {
        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        // 允许 Ctrl 组合已被全局键处理，这里只处理首页专属
        let items = self.filtered_sessions(self.home_show_archived);
        let count = items.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if count > 0 {
                    if self.home_selected == 0 {
                        self.home_selected = count - 1;
                    } else {
                        self.home_selected -= 1;
                    }
                }
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 {
                    self.home_selected = (self.home_selected + 1) % count;
                }
                return true;
            }
            KeyCode::Enter => {
                if let Some(&idx) = items.get(self.home_selected) {
                    let session_id = self.session_list_cache[idx].session_id.as_str().to_owned();
                    self.open_session_tab(&session_id);
                }
                return true;
            }
            KeyCode::Char('n') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.new_session();
                return true;
            }
            KeyCode::Char('r') => {
                self.fetch_session_list();
                return true;
            }
            KeyCode::Char('a') => {
                self.home_show_archived = !self.home_show_archived;
                self.home_selected = 0;
                return true;
            }
            KeyCode::Char('c') => {
                if self.session_cwd_filter.is_some() {
                    self.session_cwd_filter = None;
                } else {
                    self.session_cwd_filter = self.initial_cwd.clone().map(|cwd| {
                        std::fs::canonicalize(&cwd)
                            .ok()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or(cwd)
                    });
                }
                self.home_selected = 0;
                return true;
            }
            KeyCode::Char('x') => {
                if let Some(&idx) = items.get(self.home_selected) {
                    let session_id = self.session_list_cache[idx].session_id.as_str().to_owned();
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::ArchiveSession(session_id),
                    });
                }
                return true;
            }
            KeyCode::Char('u') => {
                if let Some(&idx) = items.get(self.home_selected) {
                    let session_id = self.session_list_cache[idx].session_id.as_str().to_owned();
                    self.unarchive_session(session_id);
                }
                return true;
            }
            KeyCode::Char('D') => {
                if let Some(&idx) = items.get(self.home_selected) {
                    let session_id = self.session_list_cache[idx].session_id.as_str().to_owned();
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::DeleteSession(session_id),
                    });
                }
                return true;
            }
            _ => {}
        }
        // 首页下也允许 j/k 翻页等，防止落入 composer
        matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Char('j')
                | KeyCode::Char('k')
                | KeyCode::Enter
                | KeyCode::Char('n')
                | KeyCode::Char('r')
                | KeyCode::Char('a')
                | KeyCode::Char('x')
                | KeyCode::Char('u')
                | KeyCode::Char('D')
        )
    }

    pub(super) fn replace_overlay(&mut self, overlay: Overlay) {
        if !self.overlays.is_empty() {
            let n = self.overlays.len();
            self.overlays[n - 1] = overlay;
        }
    }
}

#[cfg(test)]
#[path = "overlay_ops_tests.rs"]
mod tests;
