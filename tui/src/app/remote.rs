//! `/remote` 页的状态：**设备配对**（一次性邀请码 + 已配对设备表）。
//!
//! 三条边界写在这里，改代码前先读：
//! 1. **远端直连已整体退役**。RingingV3 的 `ConnectTarget` 只有
//!    `Local { launch_daemon_if_missing }`：客户端连本机 daemon（UDS/Pipe + yamux），
//!    远端设备通过**配对**接入（`PairingRequest::{CreateInvite,ListDevices,RevokeDevice}`），
//!    本页不再拼 `https://` 地址、不读本地发现文件、不做证书指纹锚定——那些是
//!    V2 的「自建直连」路径，随 `ADR-0042` 退役。
//! 2. **邀请码只在这一次下发**。`PairingResponse::Invite{code, expires_at_ms}` 的
//!    `code` 就是手机扫码后兑换的那串东西；本仓不落盘、不写日志、不做二次包装
//!    （发明 URL 形状会让另一端的兑换逻辑各说各话）。
//! 3. **设备表不含令牌材料**（`DeviceView::{device_id,label,paired_at_ms,online}`），
//!    所以可以直接上屏；吊销是两步确认（第一次按 `x` 只置位）。

use std::time::Instant;

use crate::app::session::PairInvite;
use crate::protocol::DeviceView;

/// 一次配对邀请的有效期（毫秒）：给手机留出「掏出来、扫码、确认」的时间。
pub const PAIR_INVITE_TTL_MS: u64 = 120_000;

/// 页面上可聚焦的行（顺序即 UI 顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteField {
    /// 设备展示名（只进二维码旁的说明文字，不参与线缆）。
    DeviceName,
    /// 生成一次性配对邀请。
    Issue,
    /// 重取设备列表。
    RefreshDevices,
    /// 重建与 daemon 的连接（`Runtime::rebuild`）。
    Reconnect,
}

impl RemoteField {
    /// 该行是否是文本编辑行（其余行 Enter = 执行动作）。
    pub fn is_text(self) -> bool {
        matches!(self, Self::DeviceName)
    }
}

/// `/remote` 页 UI 状态。随 `Overlay::Remote` 持有，Esc 关闭即丢弃草稿。
#[derive(Debug, Clone)]
pub struct RemoteState {
    /// 面板内字段游标。
    pub focus: usize,
    /// 设备列表选中行。
    pub device_sel: usize,
    /// 正在编辑的字段（None = 非编辑态）。
    pub editing: Option<RemoteField>,
    /// 编辑缓冲（沿用设置页那套 Vec<char> + cursor）。
    pub buffer: Vec<char>,
    pub cursor: usize,
    /// 待绑定设备的展示名（未提交）。
    pub device_name: String,
    /// 当前在途的配对邀请（过期后置空——过期码留在屏上是误导）。
    pub invite: Option<PairInvite>,
    /// 邀请码剩余秒数（由 tick 刷新；渲染层不自己读时钟，draw 保持纯函数）。
    pub invite_countdown: Option<u64>,
    /// 邀请的本地到达时刻：`expires_at_ms` 是**墙钟**，用它换算剩余寿命时
    /// 必须配一个本地单调钟的支点，系统时间被调也不能让码「复活」。
    pub invite_received_at: Option<Instant>,
    /// 已配对设备列表（不含任何令牌材料，可直接上屏）。
    pub devices: Vec<DeviceView>,
    /// 两步确认中的设备 id（第一次按 x 只置位，第二次才真吊销）。
    pub revoke_armed: Option<String>,
    /// 页面底部的状态行：`None` = 无。
    pub status: Option<String>,
    pub status_is_error: bool,
    /// 有动作在途（重连 / 生成邀请 / 拉列表 / 吊销），期间拒绝重复触发。
    pub busy: bool,
    /// 页面自身滚动行（二维码一屏放不下，滚动条由滚轮/PgUp 驱动）。
    pub scroll: usize,
}

impl Default for RemoteState {
    fn default() -> Self {
        Self {
            focus: 0,
            device_sel: 0,
            editing: None,
            buffer: Vec::new(),
            cursor: 0,
            device_name: String::new(),
            invite: None,
            invite_countdown: None,
            invite_received_at: None,
            devices: Vec::new(),
            revoke_armed: None,
            status: None,
            status_is_error: false,
            busy: false,
            scroll: 0,
        }
    }
}

impl RemoteState {
    /// 页面可聚焦行（顺序即上下键 / Tab 的顺序）。
    pub const FIELDS: [RemoteField; 4] = [
        RemoteField::DeviceName,
        RemoteField::Issue,
        RemoteField::RefreshDevices,
        RemoteField::Reconnect,
    ];

    /// 当前聚焦字段（越界回绕到 0）。
    pub fn focus(&self) -> RemoteField {
        Self::FIELDS
            .get(self.focus % Self::FIELDS.len())
            .copied()
            .unwrap_or(Self::FIELDS[0])
    }

    /// 字段间环形移动。
    pub fn move_focus(&mut self, delta: isize) {
        let len = Self::FIELDS.len() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(len) as usize;
    }

    /// 进入编辑态：缓冲预填当前值。
    pub fn begin_edit(&mut self) {
        let field = self.focus();
        if !field.is_text() {
            debug_assert!(false, "{field:?} 不是文本字段，不该进编辑态");
            return;
        }
        let seed = self.device_name.clone();
        self.cursor = seed.chars().count();
        self.buffer = seed.chars().collect();
        self.editing = Some(field);
    }

    /// 提交编辑缓冲到对应草稿字段。
    pub fn apply_edit(&mut self, field: RemoteField, text: &str) {
        match field {
            RemoteField::DeviceName => self.device_name = clamp_device_name(text),
            other => debug_assert!(false, "{other:?} 不走文本提交"),
        }
    }

    /// 记下新邀请：`expires_at_ms` 是墙钟，换算成「本地单调钟上的到期时刻」。
    ///
    /// 做法：算出 `expires_at_ms - now_unix_ms()` 的剩余寿命，再用 `Instant::now()`
    /// 锚定。这样后续倒计时只读单调钟，用户改系统时间不会让码活着。
    ///
    /// **已经过期的邀请直接丢弃**（系统时间被调、或邀请来路早已失效）：把它存下来
    /// 会让页面先画一张死码再自我清理，而倒计时停在 0 时没有后续 tick 能推动清除。
    pub fn set_invite(&mut self, invite: PairInvite, now_unix_ms: u64) {
        let remaining = invite.expires_at_ms.saturating_sub(now_unix_ms);
        if remaining == 0 {
            self.invite = None;
            self.invite_countdown = None;
            self.invite_received_at = None;
            self.set_status("配对邀请已过期（本机时钟与 daemon 差距过大？）", true);
            return;
        }
        self.invite_received_at = Some(Instant::now() + std::time::Duration::from_millis(remaining));
        self.invite = Some(invite);
        self.invite_countdown = Some(remaining / 1000);
    }

    /// 剩余秒数；无邀请 / 已过期 = `None`。
    fn invite_remaining_secs(&self, now: Instant) -> Option<u64> {
        let deadline = self.invite_received_at?;
        (now < deadline).then(|| deadline.saturating_duration_since(now).as_secs())
    }

    /// 由 tick 驱动：刷新倒计时，返回**是否需要重绘**。
    ///
    /// 过期不只是数字归零：过期后必须把二维码撤下（后端那个邀请码已经作废，继续挂着
    /// 一张能扫但必然失败的码是误导）。
    pub fn advance_clock(&mut self, now: Instant) -> bool {
        if self.invite.is_none() {
            return false;
        }
        let countdown = match self.invite_remaining_secs(now) {
            Some(secs) => secs,
            None => 0,
        };
        if self.invite_countdown == Some(countdown) {
            return false;
        }
        self.invite_countdown = Some(countdown);
        if countdown == 0 {
            // 过期即丢码：留着会让下一次渲染仍然画出一张死码。
            self.invite = None;
            self.invite_countdown = None;
            self.invite_received_at = None;
            self.set_status("配对码已过期，重新生成", false);
        }
        true
    }

    pub fn set_status(&mut self, text: impl Into<String>, is_error: bool) {
        self.status = Some(text.into());
        self.status_is_error = is_error;
    }
}

/// 二维码能容纳的设备名上限：载荷越长码越宽，80 列终端放不下就是废码。
pub const MAX_DEVICE_NAME_CHARS: usize = 24;

/// 设备名里允许进载荷的字符上限（超出就截断，别让一个长名字把整张码撑破）。
pub fn clamp_device_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_DEVICE_NAME_CHARS {
        return trimmed.to_string();
    }
    trimmed.chars().take(MAX_DEVICE_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str) -> DeviceView {
        DeviceView {
            device_id: id.to_string(),
            label: format!("phone-{id}"),
            paired_at_ms: 1,
            online: true,
        }
    }

    #[test]
    fn device_name_is_clamped_not_rejected() {
        assert_eq!(clamp_device_name("  studio-phone  "), "studio-phone");
        let long = "a".repeat(80);
        assert_eq!(
            clamp_device_name(&long).chars().count(),
            MAX_DEVICE_NAME_CHARS,
            "超长设备名截断，别让二维码撑破终端宽度"
        );
    }

    /// 页面只有「设备配对」这一组入口：直连表单（地址/token）已随 V2 退役。
    #[test]
    fn page_offers_pairing_not_direct_connect_fields() {
        let fields = RemoteState::FIELDS;
        assert_eq!(
            fields,
            [
                RemoteField::DeviceName,
                RemoteField::Issue,
                RemoteField::RefreshDevices,
                RemoteField::Reconnect,
            ]
        );
        assert_eq!(fields.iter().filter(|f| f.is_text()).count(), 1);
    }

    /// 邀请码寿命按**墙钟**下发、按**单调钟**倒计时：到期即丢码并提示重新生成。
    #[test]
    fn expired_invite_is_dropped_and_asks_for_redraw_only_on_change() {
        let now_ms = 1_000_000u64;
        let mut st = RemoteState {
            invite: None,
            ..Default::default()
        };
        st.set_invite(
            PairInvite {
                code: "pair-code-xyz".into(),
                expires_at_ms: now_ms + PAIR_INVITE_TTL_MS,
            },
            now_ms,
        );
        assert_eq!(st.invite_countdown, Some(PAIR_INVITE_TTL_MS / 1000));

        // 同一秒内二次推进：不重绘。
        assert!(st.advance_clock(Instant::now()), "首次写入倒计时要重绘");
        assert!(!st.advance_clock(Instant::now()), "秒数没变不该重绘");

        // 直接跨到过期：码消失 + 提示重新生成 + 需要重绘。
        let late = Instant::now() + std::time::Duration::from_millis(PAIR_INVITE_TTL_MS + 1);
        assert!(st.advance_clock(late));
        assert!(st.invite.is_none(), "过期后不得继续挂二维码");
        assert!(
            st.status.as_deref().is_some_and(|s| s.contains("过期")),
            "{:?}",
            st.status
        );
    }

    /// 墙钟已经过期（系统时间被调 / 邀请是别人转来的旧码）时**不落码**：
    /// 存下来只会先画一张死码，且倒计时停在 0 时没有后续 tick 推动清除。
    #[test]
    fn already_stale_invite_yields_zero_countdown() {
        let mut st = RemoteState::default();
        st.set_invite(
            PairInvite {
                code: "old".into(),
                expires_at_ms: 5,
            },
            1_000,
        );
        assert!(st.invite.is_none(), "过期邀请不得上屏");
        assert_eq!(st.invite_countdown, None);
        assert!(st.status_is_error);
    }

    /// 设备表是纯展示数据（无 token 材料），两步吊销的置位按 id 保存。
    #[test]
    fn device_rows_carry_no_token_material() {
        let st = RemoteState {
            devices: vec![device("d1"), device("d2")],
            revoke_armed: Some("d1".into()),
            ..Default::default()
        };
        assert_eq!(st.devices.len(), 2);
        let printed = format!("{:?}", st.devices);
        assert!(printed.contains("phone-d1"), "{printed}");
        assert!(!printed.contains("token"), "{printed}");
    }

    /// 只有设备名是可编辑行；动作行不进编辑态（`begin_edit` 用 `is_text` 判定）。
    #[test]
    fn only_device_name_is_editable() {
        for field in RemoteState::FIELDS {
            assert_eq!(
                field.is_text(),
                field == RemoteField::DeviceName,
                "{field:?} 的编辑属性不符"
            );
        }
        let mut st = RemoteState::default();
        assert_eq!(st.focus(), RemoteField::DeviceName);
        st.begin_edit();
        assert_eq!(st.editing, Some(RemoteField::DeviceName));
        assert!(st.buffer.is_empty(), "空名字进编辑态时缓冲为空");
    }
}
