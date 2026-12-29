//! Overlay 栈的按键分发。首页键仍在 `overlay_ops`。

use super::*;

impl App {
    pub(super) fn overlay_key(&mut self, key: KeyEvent) -> bool {
        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        let Some(top) = self.overlays.last().cloned() else {
            return false;
        };

        match top {
            // `/remote` 页自成一套按键机（状态机在 remote_ops）。
            Overlay::Remote(_) => self.remote_overlay_key(key),
            Overlay::Thinking { body, .. } => {
                // 只读回放：滚动 + Esc 关闭。总行数按折行后算（与 draw 同一 wrap）。
                let total = body.lines().count().max(1);
                match key.code {
                    KeyCode::Esc => {
                        self.overlays.pop();
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(Overlay::Thinking { scroll, .. }) = self.overlays.last_mut() {
                            *scroll = scroll.saturating_sub(1);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(Overlay::Thinking { scroll, .. }) = self.overlays.last_mut() {
                            *scroll = (*scroll + 1).min(total.saturating_sub(1));
                        }
                    }
                    KeyCode::PageUp => {
                        if let Some(Overlay::Thinking { scroll, .. }) = self.overlays.last_mut() {
                            *scroll = scroll.saturating_sub(20);
                        }
                    }
                    KeyCode::PageDown => {
                        if let Some(Overlay::Thinking { scroll, .. }) = self.overlays.last_mut() {
                            *scroll = (*scroll + 20).min(total.saturating_sub(1));
                        }
                    }
                    KeyCode::Char('e') => {
                        // M4（T15）：交给 `$PAGER` 全文浏览——置位后由 main.rs
                        // 在帧间挂起终端执行（本层拿不到 terminal）。
                        self.pending_pager = Some(body.clone());
                    }
                    _ => {}
                }
                true
            }
            Overlay::Help => {
                self.overlays.pop();
                true
            }
            Overlay::Settings(mut st) => {
                use ratatui::crossterm::event::KeyCode;
                // ── 编辑态：按键全部进缓冲 ──
                if st.editing.is_some() {
                    let mut buf = st.editing.take().expect("checked");
                    match key.code {
                        KeyCode::Esc => {} // 取消：editing 保持 None
                        KeyCode::Enter => {
                            if let Err(e) = st.commit_edit(self.config.as_ref(), buf) {
                                self.toast(NoticeLevel::Error, e);
                            }
                        }
                        KeyCode::Backspace => {
                            if buf.cursor > 0 {
                                buf.cursor -= 1;
                                buf.buf.remove(buf.cursor);
                            }
                            st.editing = Some(buf);
                        }
                        KeyCode::Delete => {
                            if buf.cursor < buf.buf.len() {
                                buf.buf.remove(buf.cursor);
                            }
                            st.editing = Some(buf);
                        }
                        KeyCode::Left => {
                            buf.cursor = buf.cursor.saturating_sub(1);
                            st.editing = Some(buf);
                        }
                        KeyCode::Right => {
                            if buf.cursor < buf.buf.len() {
                                buf.cursor += 1;
                            }
                            st.editing = Some(buf);
                        }
                        KeyCode::Home => {
                            buf.cursor = 0;
                            st.editing = Some(buf);
                        }
                        KeyCode::End => {
                            buf.cursor = buf.buf.len();
                            st.editing = Some(buf);
                        }
                        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                            buf.buf.insert(buf.cursor.min(buf.buf.len()), c);
                            buf.cursor += 1;
                            st.editing = Some(buf);
                        }
                        _ => st.editing = Some(buf),
                    }
                    self.replace_overlay(Overlay::Settings(st));
                    return true;
                }

                // ── 浏览态 ──
                let row = st.row();
                let id = row.id;
                let kind = row.kind;
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.overlays.pop();
                        return true; // 关闭即丢弃草稿（标题有 ● 未保存提示）
                    }
                    KeyCode::Up | KeyCode::Char('k') => st.move_focus(-1),
                    KeyCode::Down | KeyCode::Char('j') => st.move_focus(1),
                    // 自由滚动：只滚视口不动焦点（卡片化后的新行为；焦点移动
                    // 时的跟随由 draw_settings_card 保证）。
                    KeyCode::PageUp => {
                        st.scroll = st.scroll.saturating_sub(8);
                    }
                    KeyCode::PageDown => {
                        st.scroll = st.scroll.saturating_add(8);
                    }
                    KeyCode::Enter => match kind {
                        FieldKind::Text
                        | FieldKind::Secret
                        | FieldKind::Number
                        | FieldKind::Float => {
                            if st.is_field_disabled(st.row().id, self.config.as_ref()) {
                                self.toast(
                                    NoticeLevel::Info,
                                    "当前处于账号额度模式，端点与密钥由账号统一接管，无需配置 BYOK",
                                );
                            } else {
                                st.editing = st.start_edit(self.config.as_ref());
                            }
                        }
                        FieldKind::Enum => {
                            self.settings_cycle(&mut st, 1);
                        }
                        FieldKind::Toggle => {
                            self.settings_cycle(&mut st, 1);
                        }
                        FieldKind::Port => {
                            self.replace_overlay(Overlay::Settings(st.clone()));
                            self.settings_port_activate(&mut st);
                            return true;
                        }
                    },
                    KeyCode::Left => match kind {
                        FieldKind::Port => self.settings_port_cycle(&mut st, -1),
                        _ => self.settings_cycle(&mut st, -1),
                    },
                    KeyCode::Right => match kind {
                        FieldKind::Port => self.settings_port_cycle(&mut st, 1),
                        _ => self.settings_cycle(&mut st, 1),
                    },
                    KeyCode::Char('s') | KeyCode::Char('S') => self.save_settings(&mut st),
                    KeyCode::Char('r') => self.fetch_config(),
                    // 权限级别：数字键即时保存，值域与 ConfigPatch 的 1..=4 一致。
                    KeyCode::Char(c @ '1'..='4') if id == settings::FieldId::PermissionLevel => {
                        self.set_permission_level(c as u8 - b'0');
                    }
                    _ => {}
                }
                self.replace_overlay(Overlay::Settings(st));
                true
            }
            Overlay::Account(st) => {
                use crate::app::account::AccountAction as A;
                use ratatui::crossterm::event::KeyCode;

                let selected = st.selected;
                let count = self
                    .account
                    .profiles
                    .as_ref()
                    .map(|p| p.profiles.len())
                    .unwrap_or(0);

                // 导航**直接改栈顶**：拿到的是入口时的克隆，写回会盖掉
                // `account_ops` 在同一拍里刚写进去的 busy/flow（登录会立刻看起来没发生）。
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.account_action(A::Close);
                        return true;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(Overlay::Account(st)) = self.overlays.last_mut() {
                            st.selected = st.selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(Overlay::Account(st)) = self.overlays.last_mut()
                            && count > 0
                        {
                            st.selected = (st.selected + 1).min(count - 1);
                        }
                    }
                    KeyCode::PageUp => {
                        if let Some(Overlay::Account(st)) = self.overlays.last_mut() {
                            st.scroll = st.scroll.saturating_sub(8);
                        }
                    }
                    KeyCode::PageDown => {
                        if let Some(Overlay::Account(st)) = self.overlays.last_mut() {
                            st.scroll = st.scroll.saturating_add(8);
                        }
                    }
                    KeyCode::Enter => {
                        self.account_action(A::SelectProfile(selected));
                    }
                    KeyCode::Char('l') | KeyCode::Char('L') => {
                        self.account_action(A::Login);
                    }
                    KeyCode::Char('c') | KeyCode::Char('C') => {
                        if st.flow.pending_id().is_none() {
                            // 保留无本地流程时的说明，绝不取消其它客户端的尝试。
                            self.cancel_account_sign_in(st.kind);
                        } else {
                            self.account_action(A::Cancel);
                        }
                    }
                    KeyCode::Char('x') | KeyCode::Char('X') => {
                        self.account_action(A::SignOut);
                    }
                    KeyCode::Char('r') => self.account_action(A::Refresh),
                    KeyCode::Char('m') | KeyCode::Char('M') => {
                        self.account_action(A::RefreshModels);
                    }
                    KeyCode::Char('o') => self.account_action(A::OpenAuthorize),
                    KeyCode::Char('y') => self.account_action(A::CopyAuthorize),
                    KeyCode::Char('u') => self.account_action(A::Usage),
                    KeyCode::Char('b') => self.account_action(A::Balance),
                    KeyCode::Char('t') => self.account_action(A::TopUp),
                    KeyCode::Char('v') => self.account_action(A::Verify),
                    _ => {}
                }
                true
            }
            Overlay::AttachPath {
                mut input,
                mut cursor,
                session_id,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        self.overlays.pop();
                    }
                    KeyCode::Enter => {
                        self.overlays.pop();
                        // 目标 session_id 只从 overlay 自己的字段取（单一事实源，见
                        // `AttachSubmit`）——这里没有任何别的 session_id 可查；空路径 → None。
                        if let Some(submit) = Overlay::attach_submit(&input, &session_id) {
                            self.upload_attachment(submit);
                        }
                    }
                    KeyCode::Backspace => {
                        if cursor > 0 {
                            input.remove(cursor - 1);
                            cursor -= 1;
                        }
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor,
                            session_id,
                        });
                    }
                    KeyCode::Delete => {
                        if cursor < input.len() {
                            input.remove(cursor);
                        }
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor,
                            session_id,
                        });
                    }
                    KeyCode::Left => {
                        cursor = cursor.saturating_sub(1);
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor,
                            session_id,
                        });
                    }
                    KeyCode::Right => {
                        if cursor < input.len() {
                            cursor += 1;
                        }
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor,
                            session_id,
                        });
                    }
                    KeyCode::Home => {
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor: 0,
                            session_id,
                        });
                    }
                    KeyCode::End => {
                        let n = input.len();
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor: n,
                            session_id,
                        });
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.insert(cursor.min(input.len()), c);
                        cursor += 1;
                        self.replace_overlay(Overlay::AttachPath {
                            input,
                            cursor,
                            session_id,
                        });
                    }
                    _ => {}
                }
                true
            }
            Overlay::Confirm { action } => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => match action {
                        ConfirmAction::DeleteSession(session_id) => {
                            self.delete_session(session_id.clone())
                        }
                        ConfirmAction::ArchiveSession(session_id) => {
                            self.archive_session(session_id.clone())
                        }
                        ConfirmAction::CloseTab(session_id) => {
                            let session_id = session_id.clone();
                            self.close_tab_by_session_id(&session_id);
                        }
                        ConfirmAction::UndoTurn {
                            session_id,
                            turn_id,
                        } => {
                            self.undo_turn_from(session_id.clone(), turn_id.clone());
                        }
                        ConfirmAction::ExportOverwrite { session_id, path } => {
                            let (session_id, path) = (session_id.clone(), path.clone());
                            self.export_session_to(&session_id, &path);
                        }
                    },
                    _ => {}
                }
                self.overlays.pop();
                true
            }
            Overlay::History {
                selected,
                detail,
                scroll,
            } => {
                let turns = self
                    .active_session()
                    .map(|sess| sess.timeline.turns.len())
                    .unwrap_or(0);
                let last = turns.saturating_sub(1);
                let step = 10usize;
                match key.code {
                    // 详情里 Esc 退一层回列表，列表里 Esc 才关掉整个 Workspace
                    // ——与"全屏面必须能逐层退回"的约定一致。
                    KeyCode::Esc | KeyCode::Char('q') => {
                        if detail {
                            self.replace_overlay(Overlay::History {
                                selected,
                                detail: false,
                                scroll: 0,
                            });
                        } else {
                            self.overlays.pop();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') if !detail => {
                        self.replace_overlay(Overlay::History {
                            selected: selected.saturating_sub(1),
                            detail: false,
                            scroll: 0,
                        });
                    }
                    KeyCode::Down | KeyCode::Char('j') if !detail => {
                        self.replace_overlay(Overlay::History {
                            selected: (selected + 1).min(last),
                            detail: false,
                            scroll: 0,
                        });
                    }
                    KeyCode::PageUp if !detail => {
                        self.replace_overlay(Overlay::History {
                            selected: selected.saturating_sub(step),
                            detail: false,
                            scroll: 0,
                        });
                    }
                    KeyCode::PageDown if !detail => {
                        self.replace_overlay(Overlay::History {
                            selected: (selected + step).min(last),
                            detail: false,
                            scroll: 0,
                        });
                    }
                    KeyCode::Enter if !detail => {
                        self.replace_overlay(Overlay::History {
                            selected,
                            detail: true,
                            scroll: 0,
                        });
                    }
                    // 详情是只读长文，滚动走 offset（与思考回放同一套）。
                    KeyCode::PageUp | KeyCode::Up if detail => {
                        self.replace_overlay(Overlay::History {
                            selected,
                            detail: true,
                            scroll: scroll.saturating_add(step),
                        });
                    }
                    KeyCode::PageDown | KeyCode::Down if detail => {
                        self.replace_overlay(Overlay::History {
                            selected,
                            detail: true,
                            scroll: scroll.saturating_sub(step),
                        });
                    }
                    KeyCode::Char('e') if detail => self.export_history_turn(selected),
                    _ => {}
                }
                true
            }
            Overlay::Subagents { selected, filter } => {
                let count = self
                    .active_team_state()
                    .map(|team| team.roster(Some(&filter)).len())
                    .unwrap_or(0);
                let last = count.saturating_sub(1);
                match key.code {
                    KeyCode::Esc => {
                        self.overlays.pop();
                    }
                    KeyCode::Up => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: selected.saturating_sub(1),
                            filter,
                        });
                    }
                    KeyCode::Down => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: (selected + 1).min(last),
                            filter,
                        });
                    }
                    KeyCode::Char('k') if filter.is_empty() => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: selected.saturating_sub(1),
                            filter,
                        });
                    }
                    KeyCode::Char('j') if filter.is_empty() => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: (selected + 1).min(last),
                            filter,
                        });
                    }
                    KeyCode::PageUp => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: selected.saturating_sub(10),
                            filter,
                        });
                    }
                    KeyCode::PageDown => {
                        self.replace_overlay(Overlay::Subagents {
                            selected: (selected + 10).min(last),
                            filter,
                        });
                    }
                    KeyCode::Enter => {
                        // 平等队友模型：Enter 直接开队友链头标签（直聊）。
                        self.open_teammate_tab(selected);
                    }
                    KeyCode::Char('o') if filter.is_empty() => {
                        // 'o' 保留旧观测视图（只读 transcript 观察，不占标签）。
                        self.workspace_open_subagent(selected);
                    }
                    KeyCode::Backspace => {
                        let mut filter = filter;
                        filter.pop();
                        self.replace_overlay(Overlay::Subagents {
                            selected: 0,
                            filter,
                        });
                    }
                    KeyCode::Char('q') if filter.is_empty() => {
                        self.overlays.pop();
                    }
                    KeyCode::Char('r') if filter.is_empty() => {
                        if let Some(session_id) = self.active_session_id() {
                            self.fetch_team(session_id);
                        }
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        let mut filter = filter;
                        filter.push(c);
                        self.replace_overlay(Overlay::Subagents {
                            selected: 0,
                            filter,
                        });
                    }
                    _ => {}
                }
                true
            }
            Overlay::SessionList {
                selected,
                show_archived,
                pick,
            } => {
                let rows = self.manager_rows(show_archived);
                // ── 工作区选择模式：焦点在候选列表上，Esc 只退模式 ──
                if let Some(pick_state) = pick {
                    let candidates = match pick_state.action {
                        WorkspacePickAction::Move => self.workspaces.len() + 1, // 含「未分组」
                        WorkspacePickAction::SetCwd => self.workspaces.len(),
                    };
                    let pick_state = match key.code {
                        KeyCode::Esc => None,
                        KeyCode::Up | KeyCode::Char('k') => Some(WorkspacePick {
                            action: pick_state.action,
                            selected: pick_state.selected.saturating_sub(1),
                        }),
                        KeyCode::Down | KeyCode::Char('j') => Some(WorkspacePick {
                            action: pick_state.action,
                            selected: (pick_state.selected + 1).min(candidates.saturating_sub(1)),
                        }),
                        KeyCode::Enter => {
                            // 会话在按下 m/M 的行上，此刻仍以选中行解析（列表在
                            // 选择模式下不会移动焦点；期间列表刷新的漂移可忽略）。
                            let row = rows.get(selected).copied();
                            let session_id = row.and_then(|row| self.manager_row_session_id(row));
                            self.replace_overlay(Overlay::SessionList {
                                selected,
                                show_archived,
                                pick: None,
                            });
                            if let Some(session_id) = session_id {
                                self.confirm_workspace_pick(pick_state, session_id);
                            }
                            None
                        }
                        _ => Some(pick_state),
                    };
                    if let Some(pick_state) = pick_state {
                        self.replace_overlay(Overlay::SessionList {
                            selected,
                            show_archived,
                            pick: Some(pick_state),
                        });
                    }
                    return true;
                }
                // ── 管理台列表模式 ──
                let count = rows.len();
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.overlays.pop();
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        let next = selected.saturating_sub(1);
                        self.replace_overlay(Overlay::SessionList {
                            selected: next,
                            show_archived,
                            pick: None,
                        });
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let next = (selected + 1).min(count.saturating_sub(1));
                        self.replace_overlay(Overlay::SessionList {
                            selected: next,
                            show_archived,
                            pick: None,
                        });
                    }
                    KeyCode::Char('a') => {
                        self.replace_overlay(Overlay::SessionList {
                            selected,
                            show_archived: !show_archived,
                            pick: None,
                        });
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
                        self.replace_overlay(Overlay::SessionList {
                            selected: 0,
                            show_archived,
                            pick: None,
                        });
                    }
                    KeyCode::Char('r') => self.fetch_session_list(),
                    // 分组头上的 n = 在该工作区新建会话（missing_dir 守卫）；
                    // 未分组/会话行上的 n = 按回退链新建（原行为）。
                    KeyCode::Char('n') => {
                        let target = match rows.get(selected).copied() {
                            Some(ManagerRow::Group {
                                workspace: Some(group_index),
                            }) => self.workspaces.get(group_index).and_then(|workspace| {
                                (!workspace.missing_dir).then(|| workspace.path.clone())
                            }),
                            _ => None,
                        };
                        self.overlays.pop();
                        match target {
                            Some(path) => self.new_session_with_cwd(Some(path)),
                            None => self.new_session(),
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(session_id) = rows
                            .get(selected)
                            .copied()
                            .and_then(|row| self.manager_row_session_id(row))
                        {
                            self.overlays.pop();
                            self.open_session_tab(&session_id);
                        }
                    }
                    KeyCode::Char('m') => {
                        self.open_workspace_pick(
                            selected,
                            &rows,
                            show_archived,
                            WorkspacePickAction::Move,
                        );
                    }
                    KeyCode::Char('M') => {
                        self.open_workspace_pick(
                            selected,
                            &rows,
                            show_archived,
                            WorkspacePickAction::SetCwd,
                        );
                    }
                    // 原生目录选择器注册新工作区：选择器跑在独立线程，回程走
                    // `FolderPicked`。RingingV3 只剩本地 daemon（远端改由设备配对
                    // 接入），选择器选的就是 daemon 所在机器的目录，无「远端路径」分支。
                    KeyCode::Char('C') => {
                        self.spawn_api(move |_api, tx| async move {
                            let picked = tokio::task::spawn_blocking(move || {
                                rfd::FileDialog::new()
                                    .set_title("选择要注册为工作区的目录")
                                    .pick_folder()
                                    .map(|path| path.to_string_lossy().into_owned())
                            })
                            .await
                            .unwrap_or(None);
                            let _ = tx.send(AppMsg::FolderPicked(picked));
                        });
                    }
                    KeyCode::Char('x') => {
                        if let Some(session_id) = rows
                            .get(selected)
                            .copied()
                            .and_then(|row| self.manager_row_session_id(row))
                        {
                            self.overlays.push(Overlay::Confirm {
                                action: ConfirmAction::ArchiveSession(session_id),
                            });
                        }
                    }
                    KeyCode::Char('u') => {
                        if let Some(session_id) = rows
                            .get(selected)
                            .copied()
                            .and_then(|row| self.manager_row_session_id(row))
                        {
                            self.unarchive_session(session_id);
                        }
                    }
                    KeyCode::Char('D') => {
                        if let Some(session_id) = rows
                            .get(selected)
                            .copied()
                            .and_then(|row| self.manager_row_session_id(row))
                        {
                            self.overlays.push(Overlay::Confirm {
                                action: ConfirmAction::DeleteSession(session_id),
                            });
                        }
                    }
                    _ => {}
                }
                true
            }
            Overlay::CwdInput {
                mut input,
                mut cursor,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        self.overlays.pop();
                    }
                    KeyCode::Enter => {
                        let raw: String = input.iter().collect();
                        self.overlays.pop();
                        self.confirm_cwd_input(raw);
                    }
                    KeyCode::Backspace => {
                        if cursor > 0 {
                            input.remove(cursor - 1);
                            cursor -= 1;
                        }
                        self.replace_overlay(Overlay::CwdInput { input, cursor });
                    }
                    KeyCode::Delete => {
                        if cursor < input.len() {
                            input.remove(cursor);
                        }
                        self.replace_overlay(Overlay::CwdInput { input, cursor });
                    }
                    KeyCode::Left => {
                        cursor = cursor.saturating_sub(1);
                        self.replace_overlay(Overlay::CwdInput { input, cursor });
                    }
                    KeyCode::Right => {
                        if cursor < input.len() {
                            cursor += 1;
                        }
                        self.replace_overlay(Overlay::CwdInput { input, cursor });
                    }
                    KeyCode::Home => {
                        self.replace_overlay(Overlay::CwdInput { input, cursor: 0 });
                    }
                    KeyCode::End => {
                        let n = input.len();
                        self.replace_overlay(Overlay::CwdInput { input, cursor: n });
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.insert(cursor.min(input.len()), c);
                        cursor += 1;
                        self.replace_overlay(Overlay::CwdInput { input, cursor });
                    }
                    _ => {}
                }
                true
            }
        }
    }
}
