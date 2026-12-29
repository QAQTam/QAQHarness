//! 输入与 tick 分发、跟踪集与异步出口（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

impl App {
    // ───────────────────────── 消息入口 ─────────────────────────

    pub fn handle(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Runtime(m) => self.handle_runtime(m),
            AppMsg::Action(a) => self.handle_action(a),
            AppMsg::Key(k) => self.handle_key(k),
            AppMsg::Mouse(_) => {}
            AppMsg::Paste(text) => self.handle_paste(text),
            AppMsg::Resize => {}
            AppMsg::Tick => self.handle_tick(),
            // 指针状态由终端层持有；App 层无需处理。
            AppMsg::FocusLost => {}
            AppMsg::FolderPicked(picked) => self.handle_folder_picked(picked),
        }
    }

    /// `C`（注册工作区）的原生目录选择器回程。取消 = 静默；选中 = 全局
    /// `workspace.create`（canonical 去重，重复注册幂等成功）。
    pub(super) fn handle_folder_picked(&mut self, picked: Option<String>) {
        let Some(path) = picked else {
            return;
        };
        if path.trim().is_empty() {
            self.toast(NoticeLevel::Error, "选择的目录为空");
            return;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api
                .workspace(WorkspaceRequest::Create { path })
                .await
                .map(|_| ());
            let _ = tx.send(AppMsg::Action(ActionResult::WorkspaceAck {
                label: "注册工作区",
                result,
            }));
        });
    }

    pub(super) fn handle_tick(&mut self) {
        let previous_tick = self.last_tick;
        self.last_tick = Instant::now();
        let dot_dim = anim::reduced_dot_dim(anim::wall_millis());
        if dot_dim != self.local_dot_dim {
            self.local_dot_dim = dot_dim;
            if self.local_config.performance_mode && anim::enabled() && self.has_work_indicator() {
                self.redraw_requested = true;
            }
        }
        // 反闪烁等待不是动画：即使 ANIM=0，工作开始 400ms 后也要补出静态提示。
        if self.active_session().is_some_and(|session| {
            session.streaming.as_ref().is_some_and(|stream| {
                let due = stream.armed_at + session::STREAM_ANTI_FLASH;
                previous_tick < due && self.last_tick >= due
            })
        }) {
            self.redraw_requested = true;
        }
        let minute = chrono::Local::now().timestamp().div_euclid(60);
        if minute != self.status_minute {
            self.status_minute = minute;
            self.redraw_requested = true;
        }
        // 动画关闭时首页示例仍每 6s 轮换，但不必为此每拍重绘。
        if self.tabs.is_empty()
            && previous_tick
                .saturating_duration_since(self.brand_shown_at)
                .as_millis()
                / anim::BRAND_EXAMPLE_ROTATE_MS
                != self
                    .last_tick
                    .saturating_duration_since(self.brand_shown_at)
                    .as_millis()
                    / anim::BRAND_EXAMPLE_ROTATE_MS
        {
            self.redraw_requested = true;
        }
        // 配对码倒计时由 tick 推，渲染层不读时钟（draw 保持纯函数）。秒数变了才
        // 置重绘——B3 的绘制门控会丢弃「什么都没变」的帧。
        if let Some(Overlay::Remote(mut st)) = self.overlays.last().cloned()
            && st.advance_clock(self.last_tick)
        {
            self.replace_overlay(Overlay::Remote(st));
            self.redraw_requested = true;
        }
        // 账号登录的轮询/超时：判定在 `account::next_poll`（纯函数），这里只发请求。
        self.tick_account();
        // 过期 toast / 未命中的 create 关联。
        while let Some(front) = self.toasts.front() {
            if front.at.elapsed() > Duration::from_secs(6) {
                self.toasts.pop_front();
                self.redraw_requested = true;
            } else {
                break;
            }
        }
        let create_timed_out = self
            .pending_creates
            .values()
            .any(|at| at.elapsed() >= Duration::from_secs(15));
        if create_timed_out {
            self.abort_pending_create("新会话创建超时，请重试");
        } else {
            self.pending_creates
                .retain(|_, at| at.elapsed() < Duration::from_secs(15));
        }
        if let Some(armed) = self.quit_armed
            && armed.elapsed() > Duration::from_secs(3)
        {
            self.quit_armed = None;
            self.redraw_requested = true;
        }
        // 首页自动刷新：无 tab 时保持列表新鲜（对齐 opencode Home 的常驻列表感）。
        // 有在途 create 时**同样**刷新：新会话的落地结果靠列表兜底发现，
        // 而那时用户可能已经有别的 tab 开着（`tabs` 非空）。
        if self.tabs.is_empty() || !self.pending_creates.is_empty() {
            let stale = self
                .session_list_at
                .map(|t| t.elapsed() > Duration::from_secs(3))
                .unwrap_or(true);
            if stale {
                self.fetch_session_list();
            }
            // 选中越界时回绕
            let count = self.filtered_sessions(self.home_show_archived).len();
            if count > 0 && self.home_selected >= count {
                self.home_selected = count - 1;
                self.redraw_requested = true;
            }
        } else {
            // 侧栏低速刷新（会话进行中）：实时状态由 D::Activity 推送覆盖，
            // 这里兜底捕获推送表达不了的语义（Failed / running 翻转 / 新激活）。
            let stale = self
                .session_list_at
                .map(|t| t.elapsed() > Duration::from_secs(8))
                .unwrap_or(true);
            if stale {
                self.fetch_session_list();
            }
        }
    }

    pub(super) fn handle_paste(&mut self, text: String) {
        // 覆盖层输入框优先。
        if let Some(Overlay::AttachPath { input, .. }) = self.overlays.last_mut() {
            for ch in text.chars() {
                if ch != '\n' && ch != '\r' {
                    input.push(ch);
                }
            }
            return;
        }
        // 设置页编辑态：粘贴进当前字段缓冲。
        if let Some(Overlay::Settings(st)) = self.overlays.last_mut()
            && let Some(buf) = st.editing.as_mut()
        {
            for ch in text.chars() {
                if ch != '\n' && ch != '\r' {
                    buf.buf.insert(buf.cursor.min(buf.buf.len()), ch);
                    buf.cursor += 1;
                }
            }
            return;
        }
        if self.overlays.is_empty() && self.tabs.is_empty() {
            self.draft_composer.insert_str(&text);
            return;
        }
        if self.inspecting() {
            // 观测模式只读：粘贴不落到隐藏的父会话 composer。
            return;
        }
        let Some(sess) = self.active_session_mut() else {
            return;
        };
        if let Some(panel) = sess.pending_ask.as_mut()
            && panel.editing_custom.is_some()
        {
            panel.input.push_str(&text);
            return;
        }
        sess.composer.insert_str(&text);
    }

    // ───────────────────────── 标签页 / 会话 ─────────────────────────

    pub(super) fn sync_tracked(&mut self) {
        // 只有**可见** tab + 正在跟踪的子代理 session_id 挂 v2 stream
        // （各自独立）。后台 tab 停流：省掉无人观看的逐字 delta 处理，
        // 活动状态仍经 control 通道 `D::Activity` 推送（侧栏依赖它）；
        // 切回时 activate_stream 的初始快照自动重基线，模型无需手工修复。
        //
        // 内存上界交给既有机制（见模块头注释）：backend 对 seal 回合 offload
        // 壳化（实测 140KB→10KB/回合），前端缓存由 TranscriptCaches LRU 兜底；
        // 客户端不再做回合数切片（TURNS_CAP 的教训见模块头）。
        let mut session_ids: Vec<String> = Vec::new();
        if let Some(active_id) = self.tabs.get(self.active) {
            session_ids.push(active_id.clone());
        }
        for s in &self.subagent_session_ids {
            if !session_ids.contains(s) {
                session_ids.push(s.clone());
            }
        }
        for id in &self.tabs {
            let suspended = !session_ids.contains(id);
            if let Some(session) = self.sessions.get_mut(id) {
                session.suspended = suspended;
            }
        }
        self.tracked_session_ids = session_ids.iter().cloned().collect();
        self.runtime.set_tracked_session_ids(session_ids);
    }

    pub fn toast(&mut self, level: NoticeLevel, text: impl Into<String>) {
        self.redraw_requested = true;
        self.toasts.push_back(Toast {
            level,
            text: text.into(),
            at: Instant::now(),
        });
        while self.toasts.len() > 8 {
            self.toasts.pop_front();
        }
    }

    // ───────────────────────── 滚动 ─────────────────────────

    /// app → daemon 异步出口的唯一入口：集中克隆 client/msg_tx 并 spawn。
    /// 今后如需统一超时/退避/取消/指标，只需叠加在此处。
    ///
    /// 没有连接（测试替身）时**任务照起**：取用连接的那一步会返回 `Err`，结果照常
    /// 经 `AppMsg::Action` 回来——「上传目标是哪个 session_id」这类归属信息因此仍可断言。
    /// 后台重新 bootstrap 一个 session_id（v2 流建立/重连、或 reset 后）。
    pub(super) fn spawn_bootstrap(&mut self, session_id: String) {
        self.spawn_bootstrap_after(session_id, Duration::ZERO);
    }

    pub(super) fn spawn_bootstrap_after(&mut self, session_id: String, delay: Duration) {
        self.spawn_api(move |api, tx| async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let result = api.bootstrap(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Bootstrap {
                session_id,
                result,
            }));
        });
    }

    pub(super) fn active_read_only(&self) -> bool {
        self.active_session().is_some_and(SessionState::is_read_only)
    }

    /// 只读（reset）时的写控制统一拦截；interaction 应答不经过这里。
    /// （上游已移除全会话 driver 席位，sends 不再被 driver gate。）
    pub(super) fn reject_if_read_only(&mut self, action: &str) -> bool {
        if !self.active_read_only() {
            return false;
        }
        self.toast(NoticeLevel::Warn, format!("会话只读，{action}不可用"));
        true
    }

    pub(super) fn spawn_api<F, Fut>(&self, task: F)
    where
        F: FnOnce(ApiCtx, tokio::sync::mpsc::UnboundedSender<AppMsg>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        let api = ApiCtx {
            runtime: self.runtime.client_opt().map(|_| self.runtime.clone()),
        };
        let tx = self.msg_tx.clone();
        // 同步上下文（单测里的 `#[test]` 路径）没有当前 runtime：回落到
        // `qaqh-client` 的全局运行时，而不是让 `tokio::spawn` panic。
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move { task(api, tx).await });
            }
            Err(_) => {
                qaqh_client::runtime_handle().spawn(async move { task(api, tx).await });
            }
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        use ratatui::crossterm::event::KeyModifiers;

        let key = keymap::normalize_key(key);

        // 粘贴护栏：记录按键节拍（洪流判定与抑制在 composer_key 的 Enter 路径）。
        self.paste_guard.observe(Instant::now());

        let global = keymap::map_global_key(&key);
        let blocking_modal = self.active_session().is_some_and(|session| {
            session.active_permission().is_some()
                || session.pending_ask.is_some()
        });
        // 阻塞式交互期间只放行退出键，避免 Ctrl+L/Ctrl+,/F1 等全局键把
        // overlay 压在 Modal 下方，随后 Esc 误落到 permission/ask/plan。
        if blocking_modal
            && !matches!(global, Some(GlobalKey::QuitArmed | GlobalKey::QuitNow))
            && self.modal_key(key)
        {
            return;
        }

        // 退出与全局键：先经 keymap 纯映射（可单测），再做状态副作用。
        match global {
            Some(GlobalKey::QuitArmed) => {
                if self.quit_armed.is_some() {
                    self.quit = true;
                } else {
                    self.quit_armed = Some(Instant::now());
                    self.toast(NoticeLevel::Info, "再按一次 Ctrl+C 退出");
                }
                return;
            }
            Some(GlobalKey::QuitNow) => {
                self.quit = true;
                return;
            }
            Some(GlobalKey::NewSession) => {
                if self.tabs.is_empty() && self.startup_intent == StartupIntent::New {
                    self.start_draft_conversation();
                } else {
                    self.new_session();
                }
                return;
            }
            Some(GlobalKey::ThinkingOverlay) => {
                self.open_thinking_overlay();
                return;
            }
            Some(GlobalKey::CloseTab) => {
                if let Some(session_id) = self.active_session_id() {
                    self.overlays.push(Overlay::Confirm {
                        action: ConfirmAction::CloseTab(session_id),
                    });
                }
                return;
            }
            Some(GlobalKey::ToggleThinking) => {
                self.toggle_latest_thinking();
                return;
            }
            Some(GlobalKey::ToggleTool) => {
                self.toggle_latest_tool();
                return;
            }
            Some(GlobalKey::SessionList) => {
                if self.overlays.is_empty() && !self.sidebar.focused && self.is_sidebar_visible() {
                    self.focus_sidebar();
                } else {
                    self.sidebar.focused = false;
                    self.open_session_list();
                }
                return;
            }
            Some(GlobalKey::ToggleSidebar) => {
                self.toggle_sidebar();
                return;
            }
            Some(GlobalKey::FocusSidebar) => {
                self.toggle_sidebar_focus();
                return;
            }
            Some(GlobalKey::ToggleSettings) => {
                self.toggle_settings();
                return;
            }
            Some(GlobalKey::Help) => {
                self.toggle_overlay(Overlay::Help);
                return;
            }
            Some(GlobalKey::ToggleWorkspace) => {
                let opening = !self.show_workspace;
                self.show_workspace = !self.show_workspace;
                if opening && let Some(session_id) = self.active_session_id() {
                    self.fetch_todos(session_id);
                }
                return;
            }
            Some(GlobalKey::ToggleTodoDetail) => {
                self.show_todo_detail = !self.show_todo_detail;
                return;
            }
            Some(GlobalKey::Reconnect) => {
                self.request_reconnect();
                return;
            }
            None => {}
        }

        // Alt+数字 / Alt+方向：标签切换（目标计算为纯函数，见 keymap）。
        if key.modifiers.contains(KeyModifiers::ALT)
            && let Some(next) = keymap::alt_tab_target(self.active, self.tabs.len(), key.code)
        {
            self.select_tab(next);
            // 切标签即退出子代理观测（观测作用域属于原标签）。
            if self.inspecting() {
                self.exit_inspect();
            }
            // 上一条标签遗留的确认/附件 overlay 属于旧 session_id：不能跟着切过来。
            self.prune_overlays_for_active_session_id();
            if let Some(session_id) = self.active_session_id() {
                self.fetch_team(session_id);
            }
            // 流跟随焦点：旧 active 停流挂起，新 active 重新挂流并经初始
            // 快照重基线（停流期间错过的 delta 由快照补齐）。
            self.sync_tracked();
            return;
        }

        // 交互弹窗（permission > ask > plan）吃掉全部按键。
        if self.modal_key(key) {
            return;
        }

        // 覆盖层。
        if self.overlay_key(key) {
            return;
        }

        // 子代理视图栈导航（弹窗/覆盖层优先级之后）：Ctrl+↑ 深入/下一个，
        // Ctrl+↓ 返回父会话，Esc 退出观测。
        if self.subagent_nav_key(key) {
            return;
        }

        // 观测模式（只读）：滚动键作用于子代理视图，其余按键一律吞掉，
        // 避免误输入到隐藏的父会话 composer。
        if self.inspecting() {
            self.inspect_key(key);
            return;
        }
        if self.sidebar_key(key) {
            return;
        }

        // 首页（无 tab 且无覆盖层时）。
        //
        // 普通启动的品牌首屏把按键全部交给 draft composer：用户输入第一句后
        // 才创建会话，不再要求先按 Ctrl+N。`resume` 的列表关闭后也回到同一输入框。
        if self.tabs.is_empty() {
            if self.overlays.is_empty() {
                self.draft_key(key);
                return;
            }
            if self.home_key(key) {
                return;
            }
        }

        // Composer。
        self.composer_key(key);
    }

    pub(super) fn toggle_overlay(&mut self, overlay: Overlay) {
        let same = self
            .overlays
            .last()
            .map(|o| std::mem::discriminant(o) == std::mem::discriminant(&overlay))
            .unwrap_or(false);
        if same {
            self.overlays.pop();
        } else {
            self.overlays.push(overlay);
        }
    }
}
