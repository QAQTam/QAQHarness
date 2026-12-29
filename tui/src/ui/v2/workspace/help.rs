//! 帮助页（自 `workspace.rs` 拆出，行为不变）。

use super::*;

pub(super) fn draw_help(f: &mut Frame, area: Rect, theme: &Theme) {
    let entries = [
        ("F1 / /help", "打开本帮助 Workspace"),
        ("Ctrl+L / /sessions", "聚焦左侧会话栏 / 打开会话列表"),
        ("Alt+S / Alt+B", "聚焦/收折左侧工作区会话栏"),
        ("F10 / /settings / Ctrl+,", "打开设置（渲染：动效 / 性能模式）"),
        ("F4 / /workspace", "打开 todo Workspace"),
        ("Ctrl+↑", "进入子代理只读观测"),
        ("Ctrl+↓ / Esc", "返回父会话 / Agent View"),
        ("Enter", "发送消息"),
        ("Alt+Enter / Ctrl+J", "composer 换行"),
        ("Esc", "中止当前回合 / 关闭 Modal"),
        ("Ctrl+P", "切换工具档 (Standard/Core/PTC)"),
        ("Ctrl+Y", "撤销最后一个回合"),
        ("Ctrl+E", "压缩上下文"),
        ("Ctrl+A", "添加附件"),
        ("PgUp/PgDn", "滚动 Workspace / 观测视图"),
        ("Ctrl+C ×2 / Ctrl+Q", "退出"),
    ];
    let mut lines = Vec::with_capacity(entries.len() + 3);
    lines.push(Line::from(Span::styled(
        " Agent View、Workspace 与 Modal 都在 fullscreen shell 内。",
        Style::new().fg(theme.text.secondary),
    )));
    lines.push(Line::default());
    for (key, description) in entries {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {key:<24}"),
                Style::new()
                    .fg(theme.accent.user)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(description, Style::new().fg(theme.text.primary)),
        ]));
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}
