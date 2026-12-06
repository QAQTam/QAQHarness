//! `/remote` 页的按键与动作（状态与载荷组装在 [`crate::app::remote`]）。
//!
//! 这个页面**不自己发 HTTP**：配对/设备三类调用全部经 `ApiCtx`（唯一 RPC 出口），
//! 与本仓「传输层只有 qaqh-client 一份」的约定保持一致。

use super::*;
use crate::app::remote::{PAIR_INVITE_TTL_MS, RemoteField, RemoteState, clamp_device_name};
use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

impl App {
    /// 打开 `/remote`：只带页面状态，数据由 `r`（或打开即拉）经 daemon 取。
    pub fn open_remote(&mut self) {
        if self
            .overlays
            .last()
            .is_some_and(|o| matches!(o, Overlay::Remote(_)))
        {
            return;
        }
        self.overlays.push(Overlay::Remote(RemoteState::default()));
        self.remote_refresh_devices_fresh();
    }

    /// 滚轮滚动本页（`handle_workspace_scroll` 调用）。
    pub fn remote_scroll(&mut self, up: bool, step: usize) {
        self.with_remote(move |st| {
            st.scroll = if up {
                st.scroll.saturating_sub(step)
            } else {
                st.scroll.saturating_add(step).min(200)
            };
        });
    }

    /// 页面按键。返回 `true` = 已消费（与 `overlay_key` 的其它分支同约定）。
    pub(super) fn remote_overlay_key(&mut self, key: KeyEvent) -> bool {
        use ratatui::crossterm::event::KeyCode::*;
        let Some(Overlay::Remote(mut st)) = self.overlays.last().cloned() else {
            return false;
        };
        let consumed = match key.code {
            Esc => {
                if st.editing.is_some() {
                    st.editing = None;
                } else {
                    self.overlays.pop();
                }
                true
            }
            // 编辑态：把按键喂给缓冲，Enter 提交。
            _ if st.editing.is_some() => {
                self.remote_edit_key(&mut st, key);
                true
            }
            Tab | BackTab => {
                let delta = if key.modifiers.contains(KeyModifiers::SHIFT) {
                    -1isize
                } else {
                    1
                };
                st.move_focus(delta);
                true
            }
            Up | Down => {
                // 上下键归设备列表：字段靠 Tab 走，行靠上下走，两套游标不抢。
                let count = st.devices.len();
                if count > 0 {
                    let delta = if key.code == Up { -1isize } else { 1 };
                    st.device_sel = wrap_index(st.device_sel, count, delta);
                }
                true
            }
            PageUp | PageDown => {
                // 页面高度只有几十行（QR 约 40 行），软上限取 200：滚过头只会露出
                // 空白底，比在渲染层反算「总行数」再回传状态要诚实——那会让 draw
                // 反过来写状态。
                if key.code == PageUp {
                    st.scroll = st.scroll.saturating_sub(10);
                } else {
                    st.scroll = (st.scroll + 10).min(200);
                }
                true
            }
            Enter => {
                self.remote_activate(&mut st);
                true
            }
            Char('r') => {
                self.remote_refresh_devices(&mut st);
                true
            }
            // 渲染层的行标签写的是「重连 (R)」：这里给出对应键位，
            // 免得提示与实际行为不符（`Ctrl+R` 是全局重连，不经过本页）。
            Char('R') => {
                self.remote_reconnect(&mut st);
                true
            }
            Char('x') => {
                self.remote_revoke_selected(&mut st);
                true
            }
            _ => false,
        };
        if consumed {
            self.replace_overlay(Overlay::Remote(st));
            // 状态行/邀请倒计时都要立刻可见。
            self.redraw_requested = true;
        }
        consumed
    }

    /// Esc 之外的一键提交入口：编辑态落到字段，非编辑态执行动作。
    fn remote_edit_key(&mut self, st: &mut RemoteState, key: KeyEvent) {
        use ratatui::crossterm::event::KeyCode::*;
        let Some(field) = st.editing else {
            return;
        };
        let buffer_len = st.buffer.len();
        match key.code {
            Enter => {
                let text: String = st.buffer.iter().collect();
                st.apply_edit(field, &text);
                st.editing = None;
            }
            Esc => st.editing = None,
            Backspace => {
                st.cursor = st.cursor.saturating_sub(1);
                if !st.buffer.is_empty() && st.cursor < buffer_len {
                    st.buffer.remove(st.cursor);
                } else if st.cursor == buffer_len && !st.buffer.is_empty() {
                    st.buffer.pop();
                }
            }
            Delete => {
                if st.cursor < st.buffer.len() {
                    st.buffer.remove(st.cursor);
                }
            }
            Left => st.cursor = st.cursor.saturating_sub(1),
            Right => st.cursor = (st.cursor + 1).min(st.buffer.len()),
            Home => st.cursor = 0,
            End => st.cursor = st.buffer.len(),
            Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                st.buffer.insert(st.cursor.min(st.buffer.len()), c);
                st.cursor += 1;
            }
            _ => {}
        }
    }

    /// Enter 在非编辑态的语义。
    fn remote_activate(&mut self, st: &mut RemoteState) {
        match st.focus() {
            RemoteField::DeviceName => st.begin_edit(),
            RemoteField::Issue => self.remote_issue_invite(st),
            RemoteField::RefreshDevices => self.remote_refresh_devices(st),
            RemoteField::Reconnect => self.remote_reconnect(st),
        }
    }

    /// 重建与 daemon 的连接（`RingingV3` 只剩本地目标，没有「换地址重连」）。
    fn remote_reconnect(&mut self, st: &mut RemoteState) {
        if st.busy {
            st.set_status("已有动作在途", false);
            return;
        }
        st.busy = true;
        let describe = self.runtime.current_target().describe();
        st.set_status(format!("正在重连 {describe}…"), false);
        let runtime = self.runtime.clone();
        let tx = self.msg_tx.clone();
        tokio::spawn(async move {
            let result = runtime
                .rebuild()
                .await
                .map(|_| describe)
                .map_err(|error| error.to_string());
            let _ = tx.send(AppMsg::Action(ActionResult::RemoteReconnect { result }));
        });
    }

    /// 申请一次性配对邀请（二维码正文由 `/remote` 页直接渲染 `code`）。
    fn remote_issue_invite(&mut self, st: &mut RemoteState) {
        if st.busy {
            st.set_status("已有动作在途", false);
            return;
        }
        if clamp_device_name(&st.device_name).is_empty() {
            st.set_status(
                "先给设备起个名字（Enter 编辑「设备名」，会写进设备表）",
                true,
            );
            return;
        }
        st.busy = true;
        st.set_status("正在申请配对邀请…", false);
        self.spawn_api(|api, tx| async move {
            let result = api.create_pair_invite(PAIR_INVITE_TTL_MS).await;
            let _ = tx.send(AppMsg::Action(ActionResult::PairInvite(result)));
        });
    }

    fn remote_refresh_devices(&mut self, st: &mut RemoteState) {
        if st.busy {
            return;
        }
        st.busy = true;
        self.spawn_api(|api, tx| async move {
            let result = api.list_devices().await;
            let _ = tx.send(AppMsg::Action(ActionResult::Devices(result)));
        });
    }

    /// 两步吊销：第一次只置位，第二次才真发命令（与删除会话同一套纪律）。
    fn remote_revoke_selected(&mut self, st: &mut RemoteState) {
        let Some(device) = st.devices.get(st.device_sel) else {
            st.set_status("没有选中设备", true);
            return;
        };
        let device_id = device.device_id.clone();
        let label = device.label.clone();
        if st.revoke_armed.as_deref() != Some(device_id.as_str()) {
            st.revoke_armed = Some(device_id);
            st.set_status(format!("再按一次 x 确认吊销 {label}"), false);
            return;
        }
        st.revoke_armed = None;
        st.busy = true;
        self.spawn_api(move |api, tx| async move {
            let result = api.revoke_device(&device_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::DeviceRevoked {
                device_id,
                result,
            }));
        });
    }

    /// `/remote` 四类结果的落地（邀请 / 设备表 / 吊销 / 重连）。
    pub(super) fn handle_remote_result(&mut self, ev: ActionResult) {
        match ev {
            ActionResult::RemoteReconnect { result } => {
                self.set_remote_busy(false);
                match result {
                    Ok(describe) => {
                        self.set_remote_status(format!("当前：{describe}"), false);
                        // 会话流的重新订阅与快照 re-baseline 由 `Runtime::rebuild`
                        // + `ConnEvent::Ready` 统一负责（见 `handle_conn`），页面不重复。
                    }
                    Err(error) => {
                        self.toast(NoticeLevel::Error, format!("重连失败：{error}"));
                        self.set_remote_status(format!("重连失败：{error}"), true);
                    }
                }
            }
            ActionResult::PairInvite(result) => {
                self.set_remote_busy(false);
                match result {
                    Ok(invite) => {
                        let now = now_unix_ms();
                        self.with_remote(move |st| {
                            st.set_invite(invite, now);
                            // `set_invite` 会丢弃「一到手就过期」的邀请并写好错误状态；
                            // 只有码真的上屏时才覆盖成成功提示。
                            if st.invite.is_some() {
                                st.set_status(
                                    format!(
                                        "配对码已生成（{} 秒内有效），手机扫屏上的码",
                                        PAIR_INVITE_TTL_MS / 1000
                                    ),
                                    false,
                                );
                            }
                        });
                    }
                    Err(error) => {
                        self.set_remote_status(format!("配对邀请失败：{error}"), true);
                    }
                }
            }
            ActionResult::Devices(result) => {
                self.set_remote_busy(false);
                match result {
                    Ok(devices) => {
                        let count = devices.len();
                        self.with_remote(move |st| {
                            st.devices = devices;
                            st.device_sel = st.device_sel.min(count.saturating_sub(1));
                            st.set_status(format!("设备 {count} 台"), false);
                        });
                    }
                    Err(error) => {
                        self.set_remote_status(format!("设备列表失败：{error}"), true);
                    }
                }
            }
            ActionResult::DeviceRevoked { device_id, result } => {
                self.set_remote_busy(false);
                match result {
                    Ok(()) => {
                        self.with_remote(|st| {
                            st.devices.retain(|d| d.device_id != device_id);
                            st.set_status(format!("已吊销 {device_id}"), false);
                        });
                        // 吊销后重取列表：daemon 侧才是权威，本地剔除只是即时反馈。
                        self.remote_refresh_devices_fresh();
                    }
                    Err(error) => {
                        self.with_remote(|st| {
                            // 失败不保留两步确认的置位：用户已执行过一次确认，
                            // 报错后再按 x 应当重新开始一轮确认。
                            st.revoke_armed = None;
                            st.set_status(format!("吊销失败：{error}"), true);
                        });
                    }
                }
            }
            _ => {}
        }
    }

    /// 重取设备列表（不经过 busy 闸，避免与刚释放的标志抢顺序）。
    fn remote_refresh_devices_fresh(&mut self) {
        self.spawn_api(|api, tx| async move {
            let result = api.list_devices().await;
            let _ = tx.send(AppMsg::Action(ActionResult::Devices(result)));
        });
    }

    // ───────────────────────── 状态行的窄接口 ─────────────────────────
    //
    // 这几行代码反复出现「取出顶层 Remote overlay → 改 → 放回」。做成三个小助手，
    // 免得每个分支都手写一遍 `if let`，也保证不会漏掉 `replace_overlay`。

    fn with_remote<F: FnOnce(&mut RemoteState)>(&mut self, f: F) {
        if let Some(Overlay::Remote(mut st)) = self.overlays.last().cloned() {
            f(&mut st);
            self.replace_overlay(Overlay::Remote(st));
            self.redraw_requested = true;
        }
    }

    fn set_remote_status(&mut self, text: impl Into<String>, is_error: bool) {
        let text = text.into();
        self.with_remote(move |st| st.set_status(text, is_error));
    }

    fn set_remote_busy(&mut self, busy: bool) {
        self.with_remote(move |st| st.busy = busy);
    }
}

/// 环形移动列表游标（`delta` 可为负）。字段游标的同一语义在
/// [`RemoteState::move_focus`] 里。
fn wrap_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (current as isize + delta).rem_euclid(len as isize) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_index_wraps_both_directions() {
        assert_eq!(wrap_index(0, 4, -1), 3);
        assert_eq!(wrap_index(3, 4, 1), 0);
        assert_eq!(wrap_index(1, 0, 1), 0, "空列表不 panic");
    }

    /// 打开页面必须立刻发一次设备列表请求（页面数据源全部经 `ApiCtx`）。
    #[tokio::test]
    async fn opening_the_page_fetches_devices() {
        let (mut app, mut rx) = App::new_for_test();
        app.open_remote();
        assert!(matches!(app.overlays.last(), Some(Overlay::Remote(_))));
        // 测试替身没有连接：`list_devices` 立刻失败，但结果仍必须回投。
        let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("设备列表结果必须回投")
            .expect("channel open");
        assert!(matches!(
            msg,
            AppMsg::Action(ActionResult::Devices(Err(_)))
        ));
    }

    /// 页面状态里不得出现 token 明文：V2 的 `draft_token` 已随直连退役。
    #[test]
    fn page_state_has_no_secret_fields() {
        let (mut app, _rx) = App::new_for_test();
        app.open_remote();
        let Some(Overlay::Remote(st)) = app.overlays.last() else {
            panic!("overlay 未打开");
        };
        let printed = format!("{st:?}");
        assert!(!printed.contains("draft_token"), "{printed}");
        assert!(st.invite.is_none(), "未申请前不该有码");
    }
}
