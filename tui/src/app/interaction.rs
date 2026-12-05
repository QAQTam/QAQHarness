//! 挂起交互：permission / ask 的按键与应答（自 app/mod.rs 拆分，行为不变）。

use super::*;
use crate::app::session::PermissionRisk;
use crate::protocol::{AskAnswer, PermissionGrantScope};

/// 拒绝审批时回给模型的理由（V3 的 `Reject` 带正文；TUI 不收用户理由，
/// 但空串会让模型读到「没有解释的拒绝」，所以给一句稳定的人话）。
const PERMISSION_REJECT_REASON: &str = "用户拒绝";

/// 按 `tool_call_id` 定位那条未决审批交互的 id。
///
/// **为什么需要一次查询**：`PermissionPanel` 只保留 `tool_call_id`（审批卡的渲染
/// 身份），而 V3 的应答命令要的是 `interaction_id`——二者是不同 id（daemon 侧
/// `int_<ulid>` 发放）。这里**不从名字猜**、不在本地缓存里瞎配，直接取一次
/// **极小尾窗**（`tail_blocks/tail_turns = 1`，与 `acp` 桥同一口径）的权威快照：
/// `SessionSnapshot.pending_interactions` 不受尾窗裁剪，是这条映射的唯一真值。
///
/// 找不到 = daemon 侧已经处理掉了（超时/别端应答）→ 明确报错，不静默重试。
async fn pending_permission_interaction_id(
    api: &ApiCtx,
    session_id: &str,
    tool_call_id: &str,
) -> Result<String, String> {
    let session = SessionId::new(session_id).map_err(|error| error.to_string())?;
    let snapshot = match api
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session,
            tail_blocks: 1,
            tail_turns: 1,
        }))
        .await?
    {
        ControlResponse::Session(SessionResponse::Snapshot(snapshot)) => snapshot,
        other => return Err(format!("审批定位快照回执形状不符：{other:?}")),
    };
    snapshot
        .pending_interactions
        .iter()
        .find(|view| {
            view.kind == InteractionKind::Permission
                && view
                    .tool_call_id
                    .as_ref()
                    .is_some_and(|call| call.as_str() == tool_call_id)
        })
        .map(|view| view.interaction_id.as_str().to_owned())
        .ok_or_else(|| format!("daemon 侧已没有这条审批（{tool_call_id}）"))
}

impl App {
    // ───────────────────── 鼠标：弹窗按钮的动作 ─────────────────────
    //
    // 鼠标与键盘必须走**同一条语义路径**：这里刻意不重写决策，而是复用
    // `ask_key` / `permission_key` 已经用到的那些动作
    // （`select_option` / `respond_permission` / `entering_message`），
    // 否则键盘与鼠标迟早分叉出两套行为。

    /// 点击 ask 的某个选项：等价于在该项上按 **Enter**（选中 + 前进，最后一题提交）。
    pub fn mouse_ask_option(&mut self, question: usize, option: usize) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let mut submit_after = false;
        if let Some(sess) = self.sessions.get_mut(&session_id)
            && let Some(panel) = sess.pending_ask.as_mut()
        {
            panel.select_option(question, option);
            let on_last = panel.focus + 1 >= panel.questions.len();
            if !on_last {
                panel.focus += 1;
                panel.scroll = 0;
            }
            submit_after = on_last;
        }
        if submit_after {
            self.submit_ask();
        }
    }

    /// 点击 ask 的「自定义输入」行：等价于按 `e`/`z`（进入编辑态）。
    pub fn mouse_ask_custom(&mut self, question: usize) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        if let Some(sess) = self.sessions.get_mut(&session_id)
            && let Some(panel) = sess.pending_ask.as_mut()
        {
            panel.editing_custom = Some(question);
            if let Some(cursor) = panel.option_cursor.get_mut(question)
                && let Some(q) = panel.questions.get(question)
            {
                *cursor = q.options.len();
            }
            panel.input = panel.customs[question].clone();
            panel.error = None;
        }
    }

    /// 点击 permission 的「信任此目录」：等价于按 `t`。
    pub fn mouse_permission_toggle_trust(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        if let Some(sess) = self.sessions.get_mut(&session_id)
            && let Some(panel) = sess.pending_permissions.first_mut()
        {
            panel.trust_folder = !panel.trust_folder;
        }
    }

    pub fn submit_ask(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(panel) = self
            .sessions
            .get_mut(&session_id)
            .and_then(|s| s.pending_ask.as_ref())
        else {
            return;
        };
        let missing = panel.first_unanswered();
        let answers = match panel.collect_answers() {
            Ok(a) => a,
            Err(e) => {
                if let Some(sess) = self.sessions.get_mut(&session_id)
                    && let Some(p) = sess.pending_ask.as_mut()
                {
                    if let Some(idx) = missing {
                        p.focus = idx;
                        p.scroll = 0;
                    }
                    p.error = Some(e);
                }
                return;
            }
        };
        let interaction_id = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.pending_ask.as_ref())
            .map(|p| p.interaction_id.clone())
            .expect("panel");
        self.suppressed_interactions.insert(interaction_id.clone());
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            sess.pending_ask = None;
        }
        // 面板按 `AskQuestion.multiple` 已把答案合成 `Vec<String>`（单选/自由文本
        // 各一条，多选多条），这里原样透传给协议，不做二次压缩。
        let answers = answers
            .into_iter()
            .map(|(question_id, answers)| AskAnswer {
                question_id,
                answers,
            })
            .collect();
        self.send_interaction_resolution(
            session_id,
            interaction_id,
            CommandInteractionResolution::Answer { answers },
            "提交回答",
        );
    }

    pub fn dismiss_ask(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(interaction_id) = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.pending_ask.as_ref())
            .map(|p| p.interaction_id.clone())
        else {
            return;
        };
        self.suppressed_interactions.insert(interaction_id.clone());
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            sess.pending_ask = None;
        }
        self.send_interaction_resolution(
            session_id,
            interaction_id,
            CommandInteractionResolution::Dismiss,
            "跳过 ask",
        );
    }

    /// 审批应答的唯一出口：`Ok`/`Err` 一律经 `ActionResult::Ack` 回显。
    ///
    /// 这是「Ask 应答」与「审批应答」共用的发送端——两者在 V3 是同一个
    /// `CommandRequest::RespondInteraction`，只是 `resolution` 变体不同。
    fn send_interaction_resolution(
        &mut self,
        session_id: String,
        interaction_id: String,
        resolution: CommandInteractionResolution,
        label: &'static str,
    ) {
        self.spawn_api(move |api, tx| async move {
            let result = api
                .respond_interaction(&session_id, &interaction_id, resolution)
                .await
                .map(|_| ());
            let _ = tx.send(AppMsg::Action(ActionResult::Ack {
                session_id: Some(session_id),
                label,
                result,
            }));
        });
    }

    /// 审批应答：`approved` 沿用「勾了信任目录 = 持久放行，否则单次放行」的旧语义。
    pub fn respond_permission(&mut self, approved: bool) {
        let scope = approved.then(|| {
            let trust = self
                .active_session()
                .and_then(|sess| sess.active_permission())
                .is_some_and(|panel| panel.trust_folder);
            if trust {
                PermissionGrantScope::Persistent
            } else {
                PermissionGrantScope::Once
            }
        });
        self.respond_active_permission(scope);
    }

    /// 显式作用域的审批放行（键位 1/2/3 = once / session / persistent）。
    pub fn respond_permission_with_scope(&mut self, scope: PermissionGrantScope) {
        self.respond_active_permission(Some(scope));
    }

    /// 拒绝当前审批。
    pub fn reject_permission(&mut self) {
        self.respond_active_permission(None);
    }

    /// `Some(scope)` = 放行；`None` = 拒绝。
    ///
    /// 面板**乐观下架**（与 ask 同一套纪律），应答结果经 `ActionResult::Ack`
    /// 落地：失败必须可见，不能让用户以为已经批了。
    fn respond_active_permission(&mut self, scope: Option<PermissionGrantScope>) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(panel) = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.active_permission().cloned())
        else {
            return;
        };
        self.suppressed_interactions
            .insert(panel.tool_call_id.clone());
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            // 下架 + 记入已解决：应答之后补投的同 id 权限请求不再入队（防幽灵面板）。
            sess.resolve_permission(&panel.tool_call_id);
        }
        let resolution = match scope {
            Some(scope) => CommandInteractionResolution::Approve { scope },
            None => CommandInteractionResolution::Reject {
                text: PERMISSION_REJECT_REASON.to_string(),
            },
        };
        self.spawn_api(move |api, tx| async move {
            let result = match pending_permission_interaction_id(
                &api,
                &session_id,
                &panel.tool_call_id,
            )
            .await
            {
                Ok(interaction_id) => api
                    .respond_interaction(&session_id, &interaction_id, resolution)
                    .await
                    .map(|_| ()),
                Err(error) => Err(error),
            };
            let _ = tx.send(AppMsg::Action(ActionResult::Ack {
                session_id: Some(session_id),
                label: "权限",
                result,
            }));
        });
    }

    /// 交互弹窗按键。返回 true = 已消费。优先级 permission > ask > plan。
    pub(super) fn modal_key(&mut self, key: KeyEvent) -> bool {
        let Some(session_id) = self.active_session_id() else {
            return false;
        };
        let route = {
            let Some(sess) = self.sessions.get(&session_id) else {
                return false;
            };
            keymap::modal_route(sess.active_permission().is_some(), sess.pending_ask.is_some())
        };
        match route {
            Some(ModalRoute::Permission) => self.permission_key(&session_id, key),
            Some(ModalRoute::Ask) => self.ask_key(&session_id, key),
            None => false,
        }
    }

    pub(super) fn permission_key(&mut self, session_id: &str, key: KeyEvent) -> bool {
        use ratatui::crossterm::event::KeyCode;
        enum D {
            /// `a`：旧语义（勾信任目录 = 持久，否则单次）。
            Approve,
            /// `1`/`2`/`3`：显式三档作用域。
            ApproveWith(PermissionGrantScope),
            Deny,
            ToggleTrust,
            Scroll(i32),
            None,
        }
        let decision = {
            let Some(sess) = self.sessions.get(session_id) else {
                return true;
            };
            let Some(perm) = sess.active_permission() else {
                return true;
            };
            match key.code {
                KeyCode::Char('a') => D::Approve,
                // 三作用域一条不少：`1` 单次 / `2` 本会话 / `3` 持久。
                KeyCode::Char('1') => D::ApproveWith(PermissionGrantScope::Once),
                KeyCode::Char('2') => D::ApproveWith(PermissionGrantScope::Session),
                KeyCode::Char('3') => D::ApproveWith(PermissionGrantScope::Persistent),
                KeyCode::Char('d') | KeyCode::Esc => D::Deny,
                KeyCode::Char('t')
                    if perm.risk == PermissionRisk::High && !perm.paths.is_empty() =>
                {
                    D::ToggleTrust
                }
                // 滚动（审计 F1）：正文可超视口，必须能滚到头再决定。
                KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => D::Scroll(-1),
                KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => D::Scroll(1),
                KeyCode::PageUp => D::Scroll(-10),
                KeyCode::PageDown => D::Scroll(10),
                _ => D::None,
            }
        };
        match decision {
            D::Approve => self.respond_permission(true),
            D::ApproveWith(scope) => self.respond_permission_with_scope(scope),
            D::Deny => self.reject_permission(),
            D::ToggleTrust => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_permissions.first_mut()
                {
                    p.trust_folder = !p.trust_folder;
                }
            }
            D::Scroll(delta) => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_permissions.first_mut()
                {
                    if delta > 0 {
                        p.scroll = p.scroll.saturating_add(delta as usize);
                    } else {
                        p.scroll = p.scroll.saturating_sub((-delta) as usize);
                    }
                }
            }
            D::None => {}
        }
        true
    }

    /// 阻塞面板（permission/ask/plan）的滚轮滚动。lines 为正 = 向下（scroll 增大）。
    ///
    /// 统一入口：滚轮的语义与 `D::Scroll` 一致。向上滚动由 `terminal::agent`
    /// 的 `modal_wheel_scroll_up` 对称处理（面板 scroll 是饱和的无符号数）。
    pub fn modal_wheel_scroll(&mut self, route: crate::ui::v2::route::ModalRoute, lines: usize) {
        let session_id = match self.active_session_id() {
            Some(id) => id,
            None => return,
        };
        match route {
            crate::ui::v2::route::ModalRoute::Permission => {
                if let Some(s) = self.sessions.get_mut(&session_id)
                    && let Some(p) = s.pending_permissions.first_mut()
                {
                    p.scroll = p.scroll.saturating_add(lines);
                }
            }
            crate::ui::v2::route::ModalRoute::Ask => {
                if let Some(s) = self.sessions.get_mut(&session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.scroll = p.scroll.saturating_add(lines as u16);
                }
            }
            // 确认/输入/思考回放没有独立滚动状态（thinking 的滚动语义与
            // 折行数不一致是历史遗留，见 overlay_ops，不在这里扩大改动面）。
            crate::ui::v2::route::ModalRoute::Confirm
            | crate::ui::v2::route::ModalRoute::AttachPath
            | crate::ui::v2::route::ModalRoute::CwdInput
            | crate::ui::v2::route::ModalRoute::Thinking => {}
        }
    }

    pub(super) fn ask_key(&mut self, session_id: &str, key: KeyEvent) -> bool {
        use crate::app::session::option_index_for_key;
        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        enum D {
            Switch(i32),
            Cursor(i32),
            CursorFirst,
            CursorLast,
            Scroll(i32),
            Select {
                question: usize,
                option: usize,
                advance: bool,
            },
            Toggle {
                question: usize,
                option: usize,
            },
            StartEdit {
                question: usize,
            },
            EditChar(char),
            EditBackspace,
            EditCommit,
            EditCancel,
            Dismiss,
            None,
        }
        let decision = {
            let Some(sess) = self.sessions.get(session_id) else {
                return true;
            };
            let Some(ask) = sess.pending_ask.as_ref() else {
                return true;
            };
            // 空清单（畸形正文落成的空面板）不再吞键（B3 次生缺陷）：曾对
            // **每个键**返回 true（= 已消费），阻塞 Modal 门据此短路
            // handle_key，Esc/Enter 全部不可达——「问不出来、也关不掉」。
            // 现在空面板下 Esc 关掉它（dismiss_ask 内部按 active session 定位），
            // 其余键维持已消费语义但不再有键盘死角。
            let focus = ask.focus.min(ask.questions.len().saturating_sub(1));
            if ask.questions.get(focus).is_none() {
                if let KeyCode::Esc = key.code {
                    self.dismiss_ask();
                }
                return true;
            }
            let question = ask.questions.get(focus).expect("checked above");
            let on_custom = ask.is_on_custom_row();
            if ask.editing_custom.is_some() {
                match key.code {
                    KeyCode::Enter => D::EditCommit,
                    KeyCode::Esc => D::EditCancel,
                    KeyCode::Backspace => D::EditBackspace,
                    KeyCode::Char(c) if !c.is_control() => D::EditChar(c),
                    _ => D::None,
                }
            } else {
                match key.code {
                    KeyCode::Left | KeyCode::BackTab => D::Switch(-1),
                    KeyCode::Right | KeyCode::Tab => D::Switch(1),
                    KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => D::Cursor(-1),
                    KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => D::Cursor(1),
                    KeyCode::Home | KeyCode::Char('g') if key.modifiers.is_empty() => {
                        D::CursorFirst
                    }
                    KeyCode::End => D::CursorLast,
                    KeyCode::Char('G') if key.modifiers == KeyModifiers::SHIFT => D::CursorLast,
                    KeyCode::PageUp => D::Scroll(-5),
                    KeyCode::PageDown => D::Scroll(5),
                    KeyCode::Char(' ') if on_custom => D::StartEdit { question: focus },
                    KeyCode::Char(' ') => D::Toggle {
                        question: focus,
                        option: ask.option_cursor(focus),
                    },
                    KeyCode::Enter if on_custom => D::StartEdit { question: focus },
                    KeyCode::Enter => D::Select {
                        question: focus,
                        option: ask.option_cursor(focus),
                        advance: true,
                    },
                    KeyCode::Char('z') if key.modifiers.is_empty() && question.allow_custom => {
                        D::StartEdit { question: focus }
                    }
                    KeyCode::Char('e')
                        if key.modifiers.is_empty()
                            && question.allow_custom
                            && option_index_for_key('e')
                                .is_none_or(|index| index >= question.options.len()) =>
                    {
                        D::StartEdit { question: focus }
                    }
                    KeyCode::Char(c)
                        if key.modifiers.is_empty() && option_index_for_key(c).is_some() =>
                    {
                        let option = option_index_for_key(c).unwrap_or_default();
                        if option < question.options.len() {
                            D::Select {
                                question: focus,
                                option,
                                advance: true,
                            }
                        } else {
                            D::None
                        }
                    }
                    KeyCode::Esc => D::Dismiss,
                    _ => D::None,
                }
            }
        };
        let mut submit_after = false;
        match decision {
            D::Switch(delta) => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                    && !p.questions.is_empty()
                {
                    let last = p.questions.len().saturating_sub(1);
                    p.focus = (p.focus as i32 + delta).clamp(0, last as i32) as usize;
                    p.scroll = 0;
                }
            }
            D::Cursor(delta) => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.move_option_cursor(p.focus, delta);
                }
            }
            D::CursorFirst => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                    && let Some(cursor) = p.option_cursor.get_mut(p.focus)
                {
                    *cursor = 0;
                }
            }
            D::CursorLast => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    let last = p.option_count(p.focus).saturating_sub(1);
                    if let Some(cursor) = p.option_cursor.get_mut(p.focus) {
                        *cursor = last;
                    }
                }
            }
            D::Scroll(delta) => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.scroll = if delta < 0 {
                        p.scroll.saturating_sub(delta.unsigned_abs() as u16)
                    } else {
                        p.scroll.saturating_add(delta as u16)
                    };
                }
            }
            D::Select {
                question,
                option,
                advance,
            } => {
                let mut on_last = false;
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.select_option(question, option);
                    if advance {
                        on_last = p.focus + 1 >= p.questions.len();
                        if !on_last {
                            p.focus += 1;
                            p.scroll = 0;
                        }
                    }
                }
                submit_after = on_last;
            }
            D::Toggle { question, option } => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.toggle_option(question, option);
                }
            }
            D::StartEdit { question } => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.editing_custom = Some(question);
                    if let Some(cursor) = p.option_cursor.get_mut(question)
                        && let Some(q) = p.questions.get(question)
                    {
                        *cursor = q.options.len();
                    }
                    p.input = p.customs[question].clone();
                    p.error = None;
                }
            }
            D::EditChar(c) => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.input.push(c);
                }
            }
            D::EditBackspace => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.input.pop();
                }
            }
            D::EditCommit => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    let qi = p.editing_custom.take().unwrap_or(0);
                    if p.input.trim().is_empty() {
                        p.customs[qi].clear();
                    } else {
                        p.customs[qi] = p.input.trim().to_owned();
                        // 自定义文本与预设项互斥：单选清 selections，多选清 multi。
                        if let Some(selection) = p.selections.get_mut(qi) {
                            *selection = None;
                        }
                        if let Some(picked) = p.multi.get_mut(qi) {
                            picked.clear();
                        }
                    }
                    p.input.clear();
                    p.error = None;
                    if p.focus + 1 < p.questions.len() {
                        p.focus += 1;
                        p.scroll = 0;
                    } else {
                        submit_after = true;
                    }
                }
            }
            D::EditCancel => {
                if let Some(s) = self.sessions.get_mut(session_id)
                    && let Some(p) = s.pending_ask.as_mut()
                {
                    p.editing_custom = None;
                    p.input.clear();
                }
            }
            D::Dismiss => self.dismiss_ask(),
            D::None => {}
        }
        if submit_after {
            self.submit_ask();
        }
        true
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::session::{AskPanel, PermissionPanel, SessionState};
    use crate::app::session::{AskMode, AskQuestion};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn app_with_ask() -> App {
        let (mut app, _rx) = App::new_for_test();
        let session_id = "session-ask".to_string();
        let mut session = SessionState::new(session_id.clone());
        session.pending_ask = Some(AskPanel::new(
            "interaction-1".into(),
            AskMode::Batch,
            vec![
                AskQuestion {
                    id: "q1".into(),
                    question: "第一题".into(),
                    options: vec!["A".into(), "B".into(), "C".into()],
                    allow_custom: true,
                    multiple: false,
                },
                AskQuestion {
                    id: "q2".into(),
                    question: "第二题".into(),
                    options: vec!["D".into(), "E".into()],
                    allow_custom: true,
                    multiple: false,
                },
            ],
        ));
        app.tabs.push(session_id.clone());
        app.sessions.insert(session_id, session);
        app
    }

    fn app_with_permission() -> App {
        use crate::app::session::{PermissionCategory, PermissionRisk};
        let (mut app, _rx) = App::new_for_test();
        let session_id = "session-permission".to_string();
        let mut session = SessionState::new(session_id.clone());
        session.pending_permissions.push(PermissionPanel {
            tool_call_id: "tool-1".into(),
            tool_name: "bash".into(),
            action_summary: None,
            reason: String::new(),
            paths: Vec::new(),
            category: PermissionCategory::Read,
            level: 0,
            risk: PermissionRisk::Medium,
            consequence: String::new(),
            trust_folder: false,
            scroll: 0,
        });
        app.tabs.push(session_id.clone());
        app.sessions.insert(session_id, session);
        app
    }

    /// 审计 F1 回归：权限弹窗正文可滚动（j/k/↑↓ 单行，PgUp/PgDn 十行）。
    #[test]
    fn permission_key_scrolls_pending_panel() {
        let mut app = app_with_permission();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let scroll_of = |app: &App| {
            app.sessions["session-permission"]
                .pending_permissions
                .first()
                .expect("permission panel")
                .scroll
        };

        app.permission_key("session-permission", key(KeyCode::Down));
        app.permission_key("session-permission", key(KeyCode::Char('j')));
        assert_eq!(scroll_of(&app), 2, "Down/j 各滚一行");

        app.permission_key("session-permission", key(KeyCode::PageDown));
        assert_eq!(scroll_of(&app), 12, "PgDown 滚十行");

        app.permission_key("session-permission", key(KeyCode::Up));
        app.permission_key("session-permission", key(KeyCode::Char('k')));
        assert_eq!(scroll_of(&app), 10, "Up/k 各滚一行");

        for _ in 0..3 {
            app.permission_key("session-permission", key(KeyCode::PageUp));
        }
        assert_eq!(scroll_of(&app), 0, "PgUp 滚十行且饱和到 0");
    }

    #[test]
    fn number_shortcut_selects_one_based_option_and_advances() {
        let mut app = app_with_ask();
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        );

        let ask = app
            .sessions
            .get("session-ask")
            .and_then(|s| s.pending_ask.as_ref())
            .expect("ask panel");
        assert_eq!(ask.focus, 1);
        assert_eq!(ask.selections[0], Some(1));
    }

    #[test]
    fn left_and_right_switch_question_pages() {
        let mut app = app_with_ask();
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        );
        assert_eq!(
            app.sessions["session-ask"]
                .pending_ask
                .as_ref()
                .expect("ask")
                .focus,
            1
        );
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        );
        assert_eq!(
            app.sessions["session-ask"]
                .pending_ask
                .as_ref()
                .expect("ask")
                .focus,
            0
        );
    }

    #[tokio::test]
    async fn enter_on_last_question_submits_complete_answers() {
        let mut app = app_with_ask();
        {
            let ask = app
                .sessions
                .get_mut("session-ask")
                .and_then(|s| s.pending_ask.as_mut())
                .expect("ask panel");
            ask.selections[0] = Some(0);
            ask.focus = 1;
            ask.option_cursor[1] = 1;
        }
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert!(
            app.sessions["session-ask"].pending_ask.is_none(),
            "last question Enter should submit"
        );
    }

    #[test]
    fn enter_on_custom_row_enters_input_mode() {
        let mut app = app_with_ask();
        {
            let ask = app
                .sessions
                .get_mut("session-ask")
                .and_then(|s| s.pending_ask.as_mut())
                .expect("ask panel");
            ask.option_cursor[0] = ask.questions[0].options.len();
        }
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        let ask = app
            .sessions
            .get("session-ask")
            .and_then(|s| s.pending_ask.as_ref())
            .expect("ask panel");
        assert_eq!(ask.editing_custom, Some(0));
    }

    #[test]
    fn blocking_modal_consumes_global_workspace_keys() {
        let mut app = app_with_ask();
        app.handle(AppMsg::Key(KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::CONTROL,
        )));
        assert!(
            app.overlays.is_empty(),
            "阻塞式 ask 不应被 Ctrl+L 压到 SessionList 下面"
        );
    }

    #[tokio::test]
    async fn incomplete_submit_returns_to_first_missing_question() {
        let mut app = app_with_ask();
        {
            let ask = app
                .sessions
                .get_mut("session-ask")
                .and_then(|s| s.pending_ask.as_mut())
                .expect("ask panel");
            ask.focus = 1;
            ask.selections[1] = Some(0);
        }
        app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        let ask = app
            .sessions
            .get("session-ask")
            .and_then(|s| s.pending_ask.as_ref())
            .expect("ask panel");
        assert_eq!(ask.focus, 0);
        assert!(ask.error.is_some());
    }

    /// B3 次生缺陷回归：空清单面板（畸形正文归零）曾对**每个键**返回已消费，
    /// 阻塞 Modal 门据此短路——Esc 关不掉、Enter 答不了（「问不出来、也关
    /// 不掉」）。现在 Esc 必须能关掉空面板。
    #[tokio::test]
    async fn empty_ask_panel_dismisses_on_esc() {
        let (mut app, _rx) = App::new_for_test();
        let session_id = "session-ask".to_string();
        let mut session = SessionState::new(session_id.clone());
        // 模拟畸形正文落成的空面板：questions 为空。
        session.pending_ask = Some(AskPanel::new(
            "interaction-empty".into(),
            AskMode::Single,
            Vec::new(),
        ));
        app.tabs.push(session_id.clone());
        app.sessions.insert(session_id, session);

        let consumed = app.ask_key(
            "session-ask",
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );

        assert!(consumed, "Esc 仍是已消费按键");
        let gone = app
            .sessions
            .get("session-ask")
            .expect("session")
            .pending_ask
            .is_none();
        assert!(gone, "空面板必须被 Esc 关掉（曾吞键永锁）");
    }
}
