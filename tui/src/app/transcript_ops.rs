//! 对话动作（发送/取消/模式切换）与滚动（自 app/mod.rs 拆分）。
//!
//! RingingV3 命令面：发送走 `CommandRequest::SendPrompt`（`ApiCtx::send_prompt`）、
//! 中止走 `CancelTurn`、工具档/模型走 `SessionRequest::PatchSettings`、
//! 撤销走 `SessionRequest::Truncate`、向上翻页走 `SessionRequest::TranscriptPage`。
//! V2 的 `ConversationSendMessage`/`ConversationCancel` 命令信封、`QueryRequest`
//! 与 `SessionTurn` 逐回合抓取已随 `ADR-0042` 物理退役；手动压缩在 V3 里不存在
//! （见 [`App::compact`] 的显式回执）。

use super::*;
use crate::app::timeline_model::TimelineModel;
use crate::protocol::{ModelSelection, SessionSettingsPatch, SettingOverride, ToolMode, TurnId};

/// `SessionState::tool_mode` 是展示/乐观更新用的 `String`（协议 `ToolMode` 没有
/// `Display`）：快照/摘要 ↔ 本地字符串的互转只在这两个函数里做，别在调用点
/// 各写一套字符串比较。
fn tool_mode_label(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Core => "core",
        ToolMode::Standard => "standard",
        ToolMode::Custom => "custom",
        ToolMode::Ptc => "ptc",
    }
}

fn tool_mode_from_label(label: &str) -> ToolMode {
    match label.trim() {
        "core" => ToolMode::Core,
        "custom" => ToolMode::Custom,
        "ptc" => ToolMode::Ptc,
        // 空串 = V2 语义下的「默认档」，也是 `standard` 的唯一回退。
        _ => ToolMode::Standard,
    }
}

/// 已载入块里最小的权威序号，即翻页锚点（`before_ord` = 「早于它的块」）。
///
/// V3 的翻页按**块序号**锚定（V2 是逐回合 `session.turn` 抓取），所以窗口里
/// 一块都没有时就没有锚点——那是「无更早可取」，由调用点修正标志。
fn oldest_block_ord(timeline: &TimelineModel) -> Option<u64> {
    timeline
        .turns
        .iter()
        .flat_map(|turn| turn.rounds.iter())
        .flat_map(|round| round.blocks.iter())
        .map(|block| u64::from(block.block_order))
        .min()
}

impl App {
    /// 尾窗翻页批次：一次 PageUp 取回的**块**数。
    ///
    /// V2 按回合抓取（10 回合）；V3 的 `SessionRequest::TranscriptPage` 以块为
    /// 单位（`limit`），典型回合四块上下——40 块与原口径大致等量，手感不变。
    const LOAD_OLDER_BLOCK_LIMIT: u32 = 40;

    /// 切换指定工具卡正文；鼠标和键盘共用此语义入口。
    pub fn toggle_tool_expanded(&mut self, block_id: &str) -> bool {
        let Some(session_id) = self.active_session_id() else {
            return false;
        };
        let changed = self
            .sessions
            .get_mut(&session_id)
            .is_some_and(|session| session.toggle_tool_expanded(block_id));
        if changed {
            self.redraw_requested = true;
        }
        changed
    }

    /// 切换指定历史 thinking 正文；鼠标和键盘共用此语义入口。
    pub fn toggle_thinking_expanded(&mut self, block_id: &str) -> bool {
        let Some(session_id) = self.active_session_id() else {
            return false;
        };
        let changed = self
            .sessions
            .get_mut(&session_id)
            .is_some_and(|session| session.toggle_thinking_expanded(block_id));
        if changed {
            self.redraw_requested = true;
        }
        changed
    }

    /// `Alt+T` 键盘路径：切换当前会话最后一段有正文的历史 thinking。
    pub fn toggle_latest_thinking(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let block_id = self.sessions.get(&session_id).and_then(|session| {
            session
                .timeline
                .turns
                .iter()
                .rev()
                .flat_map(|turn| turn.rounds.iter().rev())
                .flat_map(|round| round.blocks.iter().rev())
                .find(|block| {
                    block.kind == crate::app::transcript_view::TimelineBlockKind::Reasoning
                        && !block.text.is_empty()
                })
                .map(|block| block.block_id.clone())
        });
        if let Some(block_id) = block_id {
            self.toggle_thinking_expanded(&block_id);
        }
    }

    /// `Alt+E` 键盘路径：切换当前会话最后一张工具卡。
    pub fn toggle_latest_tool(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let block_id = self.sessions.get(&session_id).and_then(|session| {
            session
                .timeline
                .turns
                .iter()
                .rev()
                .flat_map(|turn| turn.rounds.iter().rev())
                .flat_map(|round| round.blocks.iter().rev())
                .find(|block| block.tool.is_some())
                .map(|block| block.block_id.clone())
        });
        if let Some(block_id) = block_id {
            self.toggle_tool_expanded(&block_id);
        }
    }

    pub fn send_message(&mut self) {
        if self.reject_if_read_only("发送") {
            return;
        }
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(sess) = self.sessions.get_mut(&session_id) else {
            return;
        };
        if sess.composer.is_empty() {
            return;
        }
        let (text, attachments) = sess.composer.take();
        // §6：暂存原草稿——后端在挂起回合期间拒绝普通发送（turn_busy）时，
        // ack 处理器据此回填 composer，用户不必整段重打。
        self.last_rejected_send = Some((session_id.clone(), text.clone()));
        sess.pending_user_pin = (!text.is_empty()).then(|| text.clone());
        sess.pinned_user_turn = None;
        sess.scroll.follow = false;
        sess.scroll.offset = 0;
        sess.scroll.tween = None;
        // 手动发送即视为首屏草稿已处置：清掉自动发送标记，防止 bootstrap 稍后
        // 落地时对空 composer 触发一次幽灵补发（send_message 对空输入会静默
        // 返回，标记却会一直挂着）。
        self.pending_initial_prompt = None;
        let content_refs: Vec<ContentRef> = attachments.into_iter().map(|a| a.content).collect();
        // 输入 id 由本侧生成：daemon 用它做幂等去重，也让 `Input` 块与
        // `CommandResponse::Accepted{input_id}` 能对上。
        let input_id = uuid::Uuid::new_v4().to_string();
        self.spawn_api(move |api, tx| async move {
            let result = api
                .send_prompt(
                    &session_id,
                    &input_id,
                    &text,
                    content_refs,
                    // TUI 输入框目前不带内联图片引用（图片按 blob 附件上传），
                    // 留空即「这条输入没有图片」，不是丢弃用户内容。
                    Vec::new(),
                )
                .await
                .map(|_| ());
            let _ = tx.send(AppMsg::Action(ActionResult::Ack {
                session_id: Some(session_id),
                label: "发送",
                result,
            }));
        });
    }

    pub fn cancel_turn(&mut self) {
        if self.reject_if_read_only("中止") {
            return;
        }
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let streaming = self
            .sessions
            .get(&session_id)
            .is_some_and(|s| s.streaming.is_some());
        if !streaming {
            return;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api.cancel_turn(&session_id).await.map(|_| ());
            let _ = tx.send(AppMsg::Action(ActionResult::Ack {
                session_id: Some(session_id),
                label: "中止",
                result,
            }));
        });
    }

    /// 工具档切换（`Ctrl+P` / 顶栏胶囊）：`standard → core → ptc → standard` 三档循环。
    ///
    /// 若当前处于白名单 `Custom` 档，则回到 `Standard`。
    pub fn toggle_mode(&mut self) {
        if self.reject_if_read_only("切换工具档") {
            return;
        }
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let current = self
            .sessions
            .get(&session_id)
            .map(|s| tool_mode_from_label(&s.tool_mode))
            .unwrap_or(ToolMode::Standard);
        let next = match current {
            ToolMode::Standard => ToolMode::Core,
            ToolMode::Core => ToolMode::Ptc,
            ToolMode::Ptc | ToolMode::Custom => ToolMode::Standard,
        };
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            sess.tool_mode = tool_mode_label(next).to_owned(); // 乐观更新
        }
        let expected_revision = self
            .session_list_cache
            .iter()
            .find(|entry| entry.session_id.as_str() == session_id)
            .map(|entry| entry.settings_revision)
            .unwrap_or(0);
        let tools = match next {
            ToolMode::Core => qaqh_protocol::ToolsSettingPatch::Core,
            ToolMode::Standard => qaqh_protocol::ToolsSettingPatch::Standard,
            ToolMode::Ptc => qaqh_protocol::ToolsSettingPatch::Ptc,
            ToolMode::Custom => return,
        };
        let patch = SessionSettingsPatch {
            tools: Some(tools),
            ..Default::default()
        };
        self.send_session_request(session_id, "切换工具档", move |session_id| {
            Ok(SessionRequest::PatchSettings {
                session_id,
                patch,
                expected_revision,
            })
        });
    }

    pub fn toggle_a2ui_collapsed(&mut self) {
        self.a2ui_collapsed = !self.a2ui_collapsed;
        self.redraw_requested = true;
    }

    pub fn cycle_a2ui_surface(&mut self) {
        let count = self
            .active_session()
            .map_or(0, |session| session.surfaces.len());
        if count > 1 {
            self.active_a2ui_surface = (self.active_a2ui_surface + 1) % count;
            self.a2ui_collapsed = false;
            self.redraw_requested = true;
        }
    }

    /// 手动压缩入口。
    ///
    /// V3 移除了手动压缩 RPC（命令面没有 `ConversationCompact`）：压缩由 daemon
    /// 在服务端自动执行，结果以 `SessionSnapshot::pinned_compaction` 与压缩条目
    /// 呈现。键位与 slash 入口保留，但必须给出**明确回执**——静默无效比没有
    /// 入口更糟（用户会以为压缩发生了）。
    pub fn compact(&mut self) {
        if self.reject_if_read_only("压缩") {
            return;
        }
        self.toast(
            NoticeLevel::Info,
            "当前 daemon 不支持手动压缩：V3 由服务端自动压缩上下文（历史以压缩摘要呈现）",
        );
    }

    pub fn undo_turn(&mut self) {
        if self.reject_if_read_only("撤销") {
            return;
        }
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(turn_id) = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.timeline.last_turn_id().map(str::to_owned))
        else {
            return;
        };
        self.undo_turn_from(session_id, turn_id);
    }

    /// 用户消息 context menu 的二次确认入口。
    pub fn confirm_undo_turn(&mut self, turn_id: String) {
        if self.reject_if_read_only("撤销") {
            return;
        }
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let exists = self.sessions.get(&session_id).is_some_and(|session| {
            session
                .timeline
                .turns
                .iter()
                .any(|turn| turn.turn_id == turn_id)
        });
        if !exists {
            self.toast(NoticeLevel::Warn, "该回合已不在当前 timeline 窗口中");
            return;
        }
        self.overlays.push(Overlay::Confirm {
            action: ConfirmAction::UndoTurn {
                session_id,
                turn_id,
            },
        });
    }

    /// `/model`：会话级模型切换（`SessionRequest::PatchSettings`）。
    ///
    /// 目录里的模型按（provider, model）字典序循环，选中即写
    /// `model_selection: Use { value }`；`expected_revision` 取 `session.list`
    /// 缓存里该会话的 `settings_revision`（V3 的乐观锁基线）。冲突 =
    /// 摘要过期，下次列表刷新后再试。乐观更新本地 conversation 缓存。
    pub fn cycle_session_model(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let selections = self.provider_catalog.selections();
        if selections.is_empty() {
            self.toast(
                NoticeLevel::Warn,
                "模型目录为空：先在设置页「模型目录」里添加 provider 与模型",
            );
            return;
        }
        let current = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.conversation.as_ref())
            .and_then(|c| c.model.clone());
        // 本地缓存的是模型 ID（不含 provider）；目录里按 model_id 匹配首个。
        let idx = current
            .as_deref()
            .and_then(|model| selections.iter().position(|(_, m)| m == model))
            .map_or(0, |i| (i + 1) % selections.len());
        let (provider_id, model_id) = selections[idx].clone();
        let expected_revision = self
            .session_list_cache
            .iter()
            .find(|entry| entry.session_id.as_str() == session_id)
            .map(|entry| entry.settings_revision)
            .unwrap_or(0);
        let patch = SessionSettingsPatch {
            model_selection: Some(SettingOverride::Use(ModelSelection {
                provider_id,
                model_id: model_id.clone(),
                options: Default::default(),
            })),
            ..Default::default()
        };
        self.send_session_request(session_id.clone(), "切换模型", move |session_id| {
            Ok(SessionRequest::PatchSettings {
                session_id,
                patch,
                expected_revision,
            })
        });
        // 乐观更新：worker 下一轮装配请求即用新模型。
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            let cache = sess
                .conversation
                .get_or_insert_with(crate::app::session::ConversationCache::default);
            cache.model = Some(model_id);
        }
        self.redraw_requested = true;
    }

    /// 撤销到指定回合：`SessionRequest::Truncate` 截断时间线并回滚上下文
    /// （daemon 递增 `timeline_epoch`，`TimelineTruncated` 事件带走被删回合）。
    pub fn undo_turn_from(&mut self, session_id: String, turn_id: String) {
        self.send_session_request(session_id, "撤销", move |session_id| {
            let turn_id = TurnId::new(&turn_id).map_err(|error| error.to_string())?;
            Ok(SessionRequest::Truncate {
                session_id,
                turn_id,
            })
        });
    }

    /// 向上翻页（PageUp / 顶部按钮）：按最先载入块的 `ord` 取更早一页。
    ///
    /// `timeline_epoch` 由游标给出；失配时 daemon 回 `StaleCursor`，页面上抛成
    /// [`ActionResult::Page`] 的 `Err`——`handle_action` 在那里 toast 并用
    /// `spawn_bootstrap` 重取快照，**绝不**把错位的历史拼进来。
    pub fn load_older(&mut self) {
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(session) = self.sessions.get(&session_id) else {
            return;
        };
        if session.loading_older {
            return;
        }
        let Some(before_ord) = oldest_block_ord(&session.timeline) else {
            // 没有已载入块 = 没有翻页锚点：修正标志，避免「加载更早」死按钮。
            if let Some(session) = self.sessions.get_mut(&session_id) {
                session.timeline.has_more = false;
            }
            return;
        };
        let timeline_epoch = session.cursor.timeline_epoch();
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.loading_older = true;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api
                .transcript_page(
                    &session_id,
                    before_ord,
                    Self::LOAD_OLDER_BLOCK_LIMIT,
                    timeline_epoch,
                )
                .await;
            let _ = tx.send(AppMsg::Action(ActionResult::Page { session_id, result }));
        });
    }

    // ───────────────────────── 服务面 ─────────────────────────

    pub fn scroll_up(&mut self, lines: usize) {
        let Some(session_id) = self.view_session_id() else {
            return;
        };
        let Some(sess) = self.sessions.get_mut(&session_id) else {
            return;
        };
        // 交互滚动（wheel/PageUp）：视觉偏移缓动收敛到新目标。
        sess.pending_user_pin = None;
        sess.pinned_user_turn = None;
        sess.scroll.follow = false;
        let target = sess.scroll.offset.saturating_add(lines);
        if self.local_config.performance_mode {
            sess.scroll.offset = target;
            sess.scroll.tween = None;
        } else {
            sess.scroll.scroll_to(target);
        }
    }

    pub fn scroll_down(&mut self, lines: usize) {
        let Some(session_id) = self.view_session_id() else {
            return;
        };
        let Some(sess) = self.sessions.get_mut(&session_id) else {
            return;
        };
        sess.pending_user_pin = None;
        sess.pinned_user_turn = None;
        if sess.scroll.offset <= lines {
            // 重新咬住底部是语义跳变：follow 分支直接画底，无需缓动。
            sess.scroll.offset = 0;
            sess.scroll.follow = true;
        } else {
            let target = sess.scroll.offset - lines;
            if self.local_config.performance_mode {
                sess.scroll.offset = target;
                sess.scroll.tween = None;
            } else {
                sess.scroll.scroll_to(target);
            }
        }
    }

    pub fn scroll_top(&mut self) {
        let Some(session_id) = self.view_session_id() else {
            return;
        };
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            sess.pending_user_pin = None;
            sess.pinned_user_turn = None;
            sess.scroll.follow = false;
            sess.scroll.offset = usize::MAX / 2; // 渲染时 clamp
        }
    }

    pub fn scroll_bottom(&mut self) {
        let Some(session_id) = self.view_session_id() else {
            return;
        };
        if let Some(sess) = self.sessions.get_mut(&session_id) {
            sess.pending_user_pin = None;
            sess.pinned_user_turn = None;
            sess.scroll.follow = true;
            sess.scroll.offset = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::session::SessionState;

    #[test]
    fn toggle_mode_cycles_standard_core_ptc() {
        let (mut app, _rx) = App::new_for_test();
        let mut sess = SessionState::new("s-mode".into());
        sess.cursor.awaiting_resync = false;
        app.tabs.push("s-mode".into());
        app.sessions.insert("s-mode".into(), sess);

        assert_eq!(app.active_session().unwrap().tool_mode, "standard");
        app.toggle_mode();
        assert_eq!(app.active_session().unwrap().tool_mode, "core");
        app.toggle_mode();
        assert_eq!(app.active_session().unwrap().tool_mode, "ptc");
        app.toggle_mode();
        assert_eq!(app.active_session().unwrap().tool_mode, "standard");
    }
}