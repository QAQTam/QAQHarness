//! 远端直连页（自 `workspace.rs` 拆出，行为不变）。

use super::*;

/// `/remote` 页：面板 0 = 直连目标；面板 1 = 局域网快照 + 配对码 + 设备表。
///
/// 只画状态、不做任何 IO：所有动作（连接 / 签发 / 拉列表）都在 `remote_ops` 里，
/// 倒计时由 tick 写进 `RemoteState::ticket_countdown`，这里只读。
pub(super) fn draw_remote(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let Some(Overlay::Remote(st)) = app.overlays.last() else {
        return;
    };
    let width = usize::from(area.width).saturating_sub(2);
    let dim = Style::new().fg(theme.text.dim);
    let secondary = Style::new().fg(theme.text.secondary);
    let mut lines: Vec<Line<'static>> = Vec::new();

    lines.push(Line::from(Span::styled(
        format!(" 当前连接：{}", app.runtime.current_target().describe()),
        secondary,
    )));
    // 远端机型不再由本页拼 https 直连：RingingV3 的跨机通路是**配对**
    // （邀请码 + iroh 加密身份），本页只负责签发邀请与管理已配对设备。
    lines.push(Line::from(Span::styled(
        " 远端设备通过配对接入：生成邀请码 → 手机扫码 → 出现在下方设备表。",
        dim,
    )));
    lines.push(Line::default());

    lines.push(remote_row(
        crate::app::remote::RemoteField::DeviceName,
        st,
        "设备名",
        if st.device_name.is_empty() {
            "（给手机起个名）"
        } else {
            &st.device_name
        },
        theme,
    ));
    lines.push(remote_row(
        crate::app::remote::RemoteField::Issue,
        st,
        "生成邀请码",
        "",
        theme,
    ));
    lines.push(remote_row(
        crate::app::remote::RemoteField::RefreshDevices,
        st,
        "设备 (r)",
        &format!("{}", st.devices.len()),
        theme,
    ));
    lines.push(remote_row(
        crate::app::remote::RemoteField::Reconnect,
        st,
        "重连 (R)",
        "",
        theme,
    ));

    if let Some(invite) = st.invite.as_ref() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!(
                " 配对邀请 · {} 秒后过期",
                st.invite_countdown.unwrap_or(0)
            ),
            Style::new().fg(theme.accent.success),
        )));
        match crate::app::qr::render_semiblocks(&invite.code, width) {
            Ok(qr) => {
                for row in qr {
                    lines.push(Line::from(Span::styled(
                        format!("  {row}"),
                        Style::default(),
                    )));
                }
            }
            Err(error) => {
                lines.push(Line::from(Span::styled(
                    format!(" {error}"),
                    Style::new().fg(theme.accent.error),
                )));
                // 画不出码不等于没签发：把邀请码本身给出来，用户可以另处生成。
                lines.push(Line::from(Span::styled(
                    format!(" 邀请码：{}", invite.code),
                    dim,
                )));
            }
        }
    }

    lines.push(Line::default());
    if st.devices.is_empty() {
        lines.push(Line::from(Span::styled(" 暂无已配对设备", dim)));
    } else {
        for (index, device) in st.devices.iter().enumerate() {
            let mark = if index == st.device_sel { "▸ " } else { "  " };
            let online = if device.online { "在线" } else { "离线" };
            let paired = chrono::DateTime::from_timestamp_millis(
                i64::try_from(device.paired_at_ms).unwrap_or(0),
            )
            .map(|time| {
                time.with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
            lines.push(Line::from(Span::styled(
                format!(
                    "  {mark}{:<20}{:<6}{:<10}{}",
                    clip_width(&device.label, 20),
                    online,
                    paired,
                    device.device_id
                ),
                secondary,
            )));
        }
        if let Some(armed) = st.revoke_armed.as_ref() {
            lines.push(Line::from(Span::styled(
                format!(" 再按一次 x 确认吊销 {armed}"),
                Style::new().fg(theme.semantic.warning),
            )));
        }
    }

    if let Some(status) = st.status.as_ref() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!(" {status}"),
            if st.status_is_error {
                Style::new().fg(theme.accent.error)
            } else {
                dim
            },
        )));
    }
    if st.busy {
        lines.push(Line::from(Span::styled(" 处理中…", dim)));
    }

    f.render_widget(Paragraph::new(lines).scroll((st.scroll as u16, 0)), area);
}

/// `/remote` 页的一行：`▸` 聚焦、`✎` 编辑中（编辑态显示缓冲而不是终值）。
pub(super) fn remote_row(
    field: RemoteField,
    st: &RemoteState,
    name: &str,
    value: &str,
    theme: &Theme,
) -> Line<'static> {
    let editing = st.editing == Some(field);
    let focused = !editing && st.focus() == field;
    let marker = if editing {
        "✎ "
    } else if focused {
        "▸ "
    } else {
        "  "
    };
    let shown = if editing {
        edit_window(&st.buffer, st.cursor, 48).0
    } else {
        value.to_string()
    };
    Line::from(vec![
        Span::styled(
            marker,
            Style::new().fg(if focused || editing {
                theme.accent.user
            } else {
                theme.text.dim
            }),
        ),
        Span::styled(format!("{name:<14}"), Style::new().fg(theme.text.secondary)),
        Span::styled(shown, Style::new().fg(theme.text.primary)),
    ])
}


/// 按显示宽度截断（设备名是用户自己起的，可能是中文）。
pub(super) fn clip_width(text: &str, columns: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > columns.saturating_sub(1) {
            out.push('…');
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}
