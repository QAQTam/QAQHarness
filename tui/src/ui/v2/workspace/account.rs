//! 账号登录卡片（自 `workspace.rs` 拆出，行为不变）。

use super::*;

/// 账号登录卡片：与设置卡片同款居中浮层，但状态来自服务面（`siwc.*` / `dsaccount.*`）。
///
/// 操作按钮与账户行在绘制位置登记命中区，屏外内容不参与点击。
pub fn draw_account_card(
    f: &mut Frame,
    app: &App,
    area: Rect,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let Some(Overlay::Account(state)) = app.overlays.last() else {
        return;
    };
    const CARD_WIDTH: u16 = 82;
    const FOOTER_ROWS: u16 = 1;
    let width = CARD_WIDTH.min(area.width.saturating_sub(4));
    let max_height = area.height.saturating_sub(4);
    if width < 16 || max_height < 8 {
        // 极小视口也必须能用鼠标关闭，不能留下无响应的空白遮罩。
        let close = WorkspaceHit::Account(crate::app::account::AccountAction::Close);
        let line = Line::from(Span::styled(
            "[ 返回 ]",
            workspace_visual(app, close, false).surface_style(theme, Color::Reset),
        ));
        let rect = Rect::new(area.x, area.y, area.width.min(8), area.height.min(1));
        register_workspace_region(
            hit_map,
            rect,
            area,
            WorkspaceHit::Account(crate::app::account::AccountAction::Close),
            z::WORKSPACE_FOOTER,
            &line,
        );
        f.render_widget(Paragraph::new(line), rect);
        return;
    }
    let title = if state.flow.is_pending() {
        format!(" ⏳ {} · 等待授权 ", state.kind.title())
    } else {
        format!(" 👤 {} ", state.kind.title())
    };
    let inner_width = usize::from(width.saturating_sub(2));
    let (lines, controls) = account_lines(state, app, inner_width, theme);
    let card_height = (lines.len() as u16 + FOOTER_ROWS + 2).clamp(8, max_height);
    let rect = centered_card_rect(width, card_height, area);
    let inner = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        crate::ui::v2::modal::settings_card_block(
            title,
            Style::new().fg(theme.chrome.border_active),
        ),
        rect,
    );
    let [content_area, footer_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(FOOTER_ROWS)]).areas(inner);
    let height = usize::from(content_area.height).max(1);
    let total = lines.len();
    let scroll = state.scroll.min(total.saturating_sub(height));
    for control in controls {
        if control.line < scroll || control.line >= scroll + height {
            continue;
        }
        let rect = Rect::new(
            content_area.x + control.column,
            content_area.y + (control.line - scroll) as u16,
            control.width,
            1,
        );
        let anchor_line = if matches!(
            control.action,
            crate::app::account::AccountAction::SelectProfile(_)
                | crate::app::account::AccountAction::SelectModel(_)
        ) {
            lines[control.line].clone()
        } else {
            Line::from("[")
        };
        if let Some(region) = line_region(
            rect,
            content_area,
            PointerTarget::Workspace(WorkspaceHit::Account(control.action)),
            MouseButton::Left,
            state.action_enabled(&app.account, control.action),
            z::WORKSPACE_ROW,
            &anchor_line,
        ) {
            hit_map.push(region);
        }
    }
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(height).collect();
    f.render_widget(Paragraph::new(visible), content_area);
    let close = WorkspaceHit::Account(crate::app::account::AccountAction::Close);
    let line = Line::from(Span::styled(
        "[ 返回 ]",
        workspace_visual(app, close, false).surface_style(theme, Color::Reset),
    ));
    let close_area = Rect::new(
        footer_area.x,
        footer_area.y,
        8.min(footer_area.width),
        footer_area.height,
    );
    register_workspace_region(
        hit_map,
        close_area,
        footer_area,
        close,
        z::WORKSPACE_FOOTER,
        &line,
    );
    f.render_widget(Paragraph::new(line), close_area);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(
                " 点击操作 · 滚轮浏览 · Esc 返回{}",
                if total > height {
                    " · 有更多内容"
                } else {
                    ""
                }
            ),
            Style::new().fg(theme.text.dim),
        ))),
        Rect::new(
            close_area.right(),
            footer_area.y,
            footer_area.width.saturating_sub(close_area.width),
            footer_area.height,
        ),
    );
}

pub(super) struct AccountControl {
    line: usize,
    column: u16,
    width: u16,
    action: crate::app::account::AccountAction,
}

pub(super) fn account_visual(
    app: &App,
    state: &crate::app::account::AccountState,
    action: crate::app::account::AccountAction,
    focused: bool,
) -> ButtonVisual {
    let target = WorkspaceHit::Account(action);
    ButtonVisual::derive(
        state.action_enabled(&app.account, action),
        focused,
        app.workspace_hover == Some(target),
        app.workspace_pressed == Some(target),
    )
}

pub(super) fn account_lines(
    state: &crate::app::account::AccountState,
    app: &App,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<AccountControl>) {
    use crate::app::account::{AccountAction as A, AccountKind, Flow, ds_view, siwc_view};

    let book = &app.account;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut controls = Vec::new();
    let accent = Style::new()
        .fg(theme.accent.assistant)
        .add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(theme.text.dim);
    let secondary = Style::new().fg(theme.text.secondary);
    let primary = Style::new().fg(theme.text.primary);
    let body_width = width.saturating_sub(3).max(8);

    // 顶部：错误 > 提示 > 在途动作（顺序即优先级：错误不能被提示盖住）。
    if let Some(error) = state.error.as_ref() {
        lines.push(Line::from(Span::styled(
            format!(" ✗ {}", fit_width(error, body_width)),
            Style::new().fg(theme.accent.error),
        )));
    }
    if let Some(notice) = state.notice.as_ref() {
        lines.push(Line::from(Span::styled(
            format!(" ✓ {}", fit_width(notice, body_width)),
            Style::new().fg(theme.accent.success),
        )));
    }
    if let Some(busy) = state.busy {
        lines.push(Line::from(Span::styled(format!(" … {busy}"), dim)));
    }

    let section = |lines: &mut Vec<Line<'static>>, name: &str| {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.push(Line::from(Span::styled(format!(" ── {name}"), accent)));
    };

    section(&mut lines, "账号操作");
    let mut actions = vec![
        (A::Login, "登录 l"),
        (A::Cancel, "取消 c"),
        (A::SignOut, "登出 x"),
        (A::Refresh, "刷新 r"),
        (A::RefreshModels, "刷新模型 m"),
        (A::OpenAuthorize, "授权页 o"),
        (A::CopyAuthorize, "复制链接 y"),
        (A::Usage, "用量 u"),
    ];
    if state.kind == AccountKind::DeepSeekAccount {
        actions.extend([
            (A::Balance, "余额 b"),
            (A::Verify, "校验 v"),
            (A::TopUp, "充值 t"),
        ]);
    }
    let mut spans = Vec::new();
    let mut column = 0;
    for (action, label) in actions {
        let text = fit_width(&format!("[ {label} ]"), width);
        let button_width = text.width();
        if column > 0 && column + button_width > width {
            lines.push(Line::from(std::mem::take(&mut spans)));
            column = 0;
        }
        let visual = account_visual(app, state, action, false);
        controls.push(AccountControl {
            line: lines.len(),
            column: column as u16,
            width: button_width as u16,
            action,
        });
        spans.push(Span::styled(
            text,
            visual
                .foreground(theme)
                .patch(visual.surface_style(theme, Color::Reset)),
        ));
        spans.push(Span::raw(" "));
        column += button_width + 1;
    }
    if !spans.is_empty() {
        lines.push(Line::from(spans));
    }

    section(&mut lines, "账户");
    match state.kind {
        AccountKind::ChatGptPlan => {
            match book.siwc.as_ref() {
                None => lines.push(Line::from(Span::styled(" 读取中…", dim))),
                Some(status) => {
                    let view = siwc_view(status);
                    lines.push(Line::from(Span::styled(
                        format!(" ▶ {}", fit_width(&view.headline, body_width)),
                        primary.add_modifier(Modifier::BOLD),
                    )));
                    if let Some(detail) = view.detail.as_ref() {
                        lines.push(Line::from(Span::styled(
                            format!("   {}", fit_width(detail, body_width)),
                            secondary,
                        )));
                    }
                    if view.plan_badge {
                        // 只有 connected+sharing 才能说「在用套餐」——这是计费事实陈述。
                        lines.push(Line::from(Span::styled(
                            "   ● 在用 ChatGPT 套餐（按套餐额度计费）",
                            accent,
                        )));
                    } else if status.status == crate::protocol::SiwcConnectionState::Connected {
                        lines.push(Line::from(Span::styled(
                            "   ○ 已登录但套餐未启用（不使用套餐额度）",
                            Style::new().fg(theme.semantic.warning),
                        )));
                    }
                }
            }

            // 账户列表（active 标记 + pending 段）。
            if let Some(profiles) = book.profiles.as_ref() {
                if !profiles.profiles.is_empty() {
                    section(&mut lines, "账户列表（Enter 切换）");
                    for (index, profile) in profiles.profiles.iter().enumerate() {
                        let active = profiles.active.as_deref() == Some(profile.id.as_str());
                        let marker = if index == state.selected { "▶" } else { " " };
                        let mut text = format!(
                            " {marker} {} {}{}",
                            if active { "●" } else { "○" },
                            profile.label,
                            if profile.sharing {
                                ""
                            } else {
                                " · 套餐未启用"
                            },
                        );
                        if let Some(email) = profile.email.as_ref() {
                            text.push_str(&format!(" ({email})"));
                        }
                        let action = A::SelectProfile(index);
                        let visual = account_visual(app, state, action, index == state.selected);
                        controls.push(AccountControl {
                            line: lines.len(),
                            column: 0,
                            width: width as u16,
                            action,
                        });
                        lines.push(Line::from(Span::styled(
                            fit_width(&text, width),
                            visual
                                .foreground(theme)
                                .patch(visual.surface_style(theme, theme.surface.highlight)),
                        )));
                    }
                }
                if !profiles.pending.is_empty() {
                    section(&mut lines, "注册未完成");
                    for profile in &profiles.pending {
                        lines.push(Line::from(Span::styled(
                            fit_width(
                                &format!("   ○ {}（选它没用：请重新登录）", profile.label),
                                width,
                            ),
                            dim,
                        )));
                    }
                }
            }
        }
        AccountKind::DeepSeekAccount => match book.ds.as_ref() {
            None => lines.push(Line::from(Span::styled(" 读取中…", dim))),
            Some(status) => {
                let view = ds_view(status);
                lines.push(Line::from(Span::styled(
                    format!(" ▶ {}", fit_width(&view.headline, body_width)),
                    if view.storage_broken {
                        Style::new().fg(theme.semantic.warning)
                    } else {
                        primary.add_modifier(Modifier::BOLD)
                    },
                )));
                if let Some(detail) = view.detail.as_ref() {
                    lines.push(Line::from(Span::styled(
                        format!("   {}", fit_width(detail, body_width)),
                        secondary,
                    )));
                }
                // 撤销结局只在本进程内存里（daemon 侧同款）：有话说，就诚实说。
                if status.revoke.state == "failed" {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "   ⚠ 远端撤销未确认（第 {} 次）{}",
                            status.revoke.attempts,
                            status.revoke.message.clone().unwrap_or_default()
                        ),
                        Style::new().fg(theme.semantic.warning),
                    )));
                }
            }
        },
    }

    // 余额：充值 / 赠金分开（促销额度不得冒充充值，spec §2.2）。
    if state.kind == AccountKind::DeepSeekAccount
        && let Some(balance) = book.balance.as_ref()
    {
        if !balance.recharge.is_empty() {
            section(&mut lines, "余额（充值）");
            for wallet in &balance.recharge {
                lines.push(Line::from(Span::styled(
                    format!(
                        "   {} {}（可用额度{}）",
                        wallet.currency,
                        wallet.balance,
                        if balance.has_usable_balance {
                            "充足"
                        } else {
                            "不足"
                        }
                    ),
                    if balance.has_usable_balance {
                        primary
                    } else {
                        Style::new().fg(theme.semantic.warning)
                    },
                )));
            }
        }
        if !balance.bonus.is_empty() {
            section(&mut lines, "赠金（不计入充值余额）");
            for wallet in &balance.bonus {
                lines.push(Line::from(Span::styled(
                    format!("   {} {}", wallet.currency, wallet.balance),
                    secondary,
                )));
            }
        }
        if !balance.total_cost.is_empty() {
            section(&mut lines, "累计消费");
            for cost in &balance.total_cost {
                lines.push(Line::from(Span::styled(
                    format!("   {} {}", cost.currency, cost.amount),
                    secondary,
                )));
            }
        }
    }

    // 权威模型列表：严格按后端返回的 siwc.models / dsaccount.models 渲染，绝不虚构。
    let models = book.models_for(state.kind);
    if !models.is_empty() {
        section(&mut lines, "可用模型（点击切换）");
        let cur_model = app
            .active_session()
            .and_then(|s| s.display_model())
            .or_else(|| {
                app.provider_catalog
                    .default_selection()
                    .map(|(_, model_id)| model_id)
            })
            .unwrap_or_default();
        for (index, opt) in models.iter().enumerate() {
            let is_active = cur_model == opt.value;
            let action = A::SelectModel(index);
            let visual = account_visual(app, state, action, is_active);
            controls.push(AccountControl {
                line: lines.len(),
                column: 0,
                width: width as u16,
                action,
            });
            let marker = if is_active { "●" } else { "○" };
            let line_text = format!("   {marker} {}", opt.label);
            lines.push(Line::from(Span::styled(
                fit_width(&line_text, width),
                visual
                    .foreground(theme)
                    .patch(visual.surface_style(theme, theme.surface.highlight)),
            )));
        }
    } else {
        section(&mut lines, "可用模型");
        let hint = match state.kind {
            AccountKind::ChatGptPlan => "未拉取到模型列表（可按 m 或点击「刷新模型」重试）",
            AccountKind::DeepSeekAccount => {
                if book.ds.as_ref().is_some_and(|s| s.signed_in) {
                    "未拉取到模型列表（可按 m 或点击「刷新模型」重试）"
                } else {
                    "登录完成后将拉取并展示官方模型列表"
                }
            }
        };
        lines.push(Line::from(Span::styled(format!("   {hint}"), dim)));
    }

    section(&mut lines, "登录流程");
    let (flow_text, flow_style) = match &state.flow {
        Flow::Idle => ("空闲（按 l 发起登录）".to_string(), dim),
        Flow::Starting => ("正在发起登录…".to_string(), secondary),
        Flow::Pending { .. } => (
            "等待浏览器授权…（按 c 取消；关掉标签页可按 o 重开授权页）".to_string(),
            Style::new().fg(theme.accent.user),
        ),
        Flow::Done => ("已完成".to_string(), Style::new().fg(theme.accent.success)),
        Flow::Superseded => (
            "已被新的登录流程取代（已停止等待）".to_string(),
            Style::new().fg(theme.semantic.warning),
        ),
        Flow::Failed { code, message } => (
            format!("{code}: {message}"),
            Style::new().fg(theme.accent.error),
        ),
    };
    lines.push(Line::from(Span::styled(
        format!("   {}", fit_width(&flow_text, body_width)),
        flow_style,
    )));

    (lines, controls)
}
