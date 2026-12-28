//! 「工具 → Hooks」分栏:
//! - 顶部说明 + 三来源状态 KPI + 告警与项目级 Hooks 信任审批;
//! - 外部只读来源清单（全局 JSON / 项目 JSON）;
//! - `config.toml` 全量可编辑分组（拦截门 5 / 观察 7 / 预留未接线 5）。

use gpui_kit::component::Sizable;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, px};
use qaqh_config_schema::hooks::event::MatcherPolicy;
use qaqh_config_schema::hooks::{FailurePolicy, HookEventName, HookHandler};
use qaqh_gpui_kit::kit::{
    BtnKind, RADIUS_CHIP, button, card, pill, segmented_item, segmented_strip,
};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{HookEntryView, HookSourceView, HooksOverviewView};

use crate::daemon::DaemonStore;
use crate::hooks_state::{
    DraftKind, GATE_EVENTS, HookDraft, OBSERVE_WIRED_EVENTS, RESERVED_EVENTS, event_meta,
};

fn short_digest(digest: &str) -> String {
    if digest.len() > 12 {
        format!("{}…", &digest[..12])
    } else {
        digest.to_string()
    }
}

pub fn render(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let wb = &daemon.hooks;
    let tx = daemon.requests.clone();
    let workspace_options: Vec<String> = daemon
        .workspaces
        .iter()
        .filter(|w| !w.missing_dir)
        .map(|w| w.path.clone())
        .collect();

    let mut root = div().flex().flex_col().gap_3();

    // 顶部说明 + 刷新
    let refresh_tx = tx.clone();
    let refresh_ws = wb
        .selected_workspace
        .clone()
        .or_else(|| workspace_options.first().cloned());
    root = root.child(
        card(t)
            .p_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child("生命周期 Hooks · 仅对新建会话生效（运行中会话不热重载）"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.dim)
                            .child("主配置 config.toml 与全局 JSON 默认可信；项目级 .qaqh/hooks/*.json 需按 SHA-256 摘要审批后才会执行。"),
                    ),
            )
            .child(button(
                cx,
                BtnKind::Soft,
                "hooks-refresh",
                if wb.loading { "刷新中…" } else { "刷新状态" },
                t,
                cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                    daemon.hooks.refresh(&refresh_tx, refresh_ws.clone());
                    cx.notify();
                }),
            )),
    );

    // 工作区选择器（多工作区时切换检查对象）
    if !workspace_options.is_empty() {
        let current_ws = wb
            .selected_workspace
            .as_deref()
            .or_else(|| workspace_options.first().map(String::as_str));
        let mut ws_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(div().text_xs().text_color(t.dim).child("检查工作区："));
        for (idx, path) in workspace_options.iter().enumerate() {
            let active = current_ws == Some(path.as_str());
            let label = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let pick_path = path.clone();
            let pick_tx = tx.clone();
            ws_row = ws_row.child(button(
                cx,
                if active {
                    BtnKind::Primary
                } else {
                    BtnKind::Ghost
                },
                format!("hooks-ws-{idx}"),
                label,
                t,
                cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                    daemon.hooks.refresh(&pick_tx, Some(pick_path.clone()));
                    cx.notify();
                }),
            ));
        }
        root = root.child(ws_row);
    }

    // 错误与提示
    if let Some(err) = &wb.error {
        root = root.child(
            card(t).p_2p5().border_color(t.bad).child(
                div()
                    .text_xs()
                    .text_color(t.bad)
                    .child(SharedString::from(err.clone())),
            ),
        );
    } else if let Some(notice) = &wb.notice {
        root = root.child(
            card(t).p_2p5().child(
                div()
                    .text_xs()
                    .text_color(t.ok)
                    .child(SharedString::from(notice.clone())),
            ),
        );
    }

    // KPI 概览条
    let config_count = wb.config.handler_count();
    let total_discovered = wb
        .overview
        .as_ref()
        .map(|o| o.entries.len())
        .unwrap_or(config_count);
    let warn_count = wb.overview.as_ref().map(|o| o.warnings.len()).unwrap_or(0);
    let trust_pill = match wb.overview.as_ref().and_then(|o| o.project_trust.as_ref()) {
        None => pill("未选工作区", t.dim, t),
        Some(tr) if tr.store_corrupt => pill("信任存储损坏", t.bad, t),
        Some(tr) if tr.current_digest.is_none() => pill("无项目级 Hooks", t.dim, t),
        Some(tr) if tr.trusted => pill("项目级已信任", t.ok, t),
        Some(_) => pill("项目级待审批", t.warn, t),
    };
    root = root.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(pill(
                &format!("config.toml 规则 ×{config_count}"),
                t.text,
                t,
            ))
            .child(pill(&format!("三来源总计 ×{total_discovered}"), t.dim, t))
            .child(pill(
                &format!("告警 ×{warn_count}"),
                if warn_count > 0 { t.warn } else { t.dim },
                t,
            ))
            .child(trust_pill),
    );

    // 三来源只读审计 + 信任审批
    if let Some(overview) = &wb.overview {
        root = root.child(overview_section(daemon, overview, cx, t));
    }

    // 主配置：拦截门（5）
    root = root.child(section_title(
        "拦截门（5 · 已接线）",
        "可阻断、改写输入/输出或触发续跑",
        t,
    ));
    for event in GATE_EVENTS {
        root = root.child(event_card(daemon, *event, window, cx, t));
    }

    // 主配置：观察事件（7）
    root = root.child(section_title(
        "观察事件（7 · 已接线）",
        "只读触发通知，不改变执行流程",
        t,
    ));
    for event in OBSERVE_WIRED_EVENTS {
        root = root.child(event_card(daemon, *event, window, cx, t));
    }

    // 主配置：预留事件（5，默认折叠）
    let reserved_count: usize = RESERVED_EVENTS
        .iter()
        .map(|e| {
            wb.config
                .groups_for(*e)
                .iter()
                .map(|g| g.hooks.len())
                .sum::<usize>()
        })
        .sum();
    root = root.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .pt_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.dim)
                            .child("预留事件（5 · 未接线）"),
                    )
                    .when(reserved_count > 0, |d| {
                        d.child(pill(&format!("已配 ×{reserved_count}"), t.warn, t))
                    }),
            )
            .child(button(
                cx,
                BtnKind::Ghost,
                "hooks-toggle-reserved",
                if wb.show_reserved {
                    "收起"
                } else {
                    "展开查看"
                },
                t,
                cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
                    daemon.hooks.show_reserved = !daemon.hooks.show_reserved;
                    cx.notify();
                }),
            )),
    );
    if wb.show_reserved {
        for event in RESERVED_EVENTS {
            root = root.child(event_card(daemon, *event, window, cx, t));
        }
    }

    vec![root.into_any_element()]
}

fn section_title(title: &'static str, desc: &'static str, t: &Palette) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap_2()
        .pt_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(title),
        )
        .child(div().text_xs().text_color(t.dim).child(desc))
}

fn overview_section(
    daemon: &DaemonStore,
    overview: &HooksOverviewView,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let tx = daemon.requests.clone();
    let mut box_ = card(t).p_3().flex().flex_col().gap_2p5();

    box_ = box_.child(
        div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.text)
            .child("外部文件与项目信任"),
    );

    box_ = box_.child(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(format!(
                        "全局 JSON 目录：{}",
                        overview.global_dir
                    ))),
            )
            .when_some(overview.project_dir.as_ref(), |d, dir| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!("项目 JSON 目录：{dir}"))),
                )
            }),
    );

    // 项目信任控制条
    if let Some(trust) = &overview.project_trust {
        let mut trust_row = div()
            .p_2()
            .rounded(px(RADIUS_CHIP))
            .bg(t.surface_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap_2();

        let mut info = div().flex().flex_col().gap_0p5();
        if trust.store_corrupt {
            info = info
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(t.bad).child("信任存储损坏（Fail-Closed）"))
                .child(div().text_xs().text_color(t.dim).child("已拒绝写入，且全部项目级 Hooks 视为未信任。请手动修复或备份移除 workspace-hook-trust-v1.json。"));
        } else if let Some(current) = &trust.current_digest {
            let status_text = if trust.trusted {
                format!("已信任当前项目 Hooks（摘要 {}）", short_digest(current))
            } else if trust.recorded_digest.is_some() {
                format!(
                    "项目 Hooks 已变更，需重新审批（新摘要 {}）",
                    short_digest(current)
                )
            } else {
                format!("项目 Hooks 尚未信任（摘要 {}）", short_digest(current))
            };
            info = info.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if trust.trusted { t.ok } else { t.warn })
                    .child(SharedString::from(status_text)),
            );
            if let Some(decided_at) = &trust.decided_at {
                info = info.child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!("上次决定：{decided_at}"))),
                );
            }
        } else {
            info = info.child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child("当前工作区未发现项目级 Hooks（.qaqh/hooks/*.json）。"),
            );
        }
        trust_row = trust_row.child(info);

        if !trust.store_corrupt {
            if let Some(current) = &trust.current_digest {
                if trust.trusted {
                    let ws = trust.workspace_root.clone();
                    let dig = current.clone();
                    let rtx = tx.clone();
                    trust_row = trust_row.child(button(
                        cx,
                        BtnKind::Danger,
                        "hooks-trust-revoke",
                        "撤销信任",
                        t,
                        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                            daemon
                                .hooks
                                .set_project_trust(&rtx, ws.clone(), false, dig.clone());
                            cx.notify();
                        }),
                    ));
                } else {
                    let ws = trust.workspace_root.clone();
                    let dig = current.clone();
                    let atx = tx.clone();
                    trust_row = trust_row.child(button(
                        cx,
                        BtnKind::Primary,
                        "hooks-trust-approve",
                        "信任当前摘要",
                        t,
                        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                            daemon
                                .hooks
                                .set_project_trust(&atx, ws.clone(), true, dig.clone());
                            cx.notify();
                        }),
                    ));
                }
            }
        }

        box_ = box_.child(trust_row);
    }

    // 告警
    if !overview.warnings.is_empty() {
        let mut warns = div()
            .p_2()
            .rounded(px(RADIUS_CHIP))
            .bg(t.surface_subtle)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.warn)
                    .child(SharedString::from(format!(
                        "发现告警（{}）",
                        overview.warnings.len()
                    ))),
            );
        for w in &overview.warnings {
            warns = warns.child(
                div()
                    .text_xs()
                    .text_color(t.warn)
                    .child(SharedString::from(w.clone())),
            );
        }
        box_ = box_.child(warns);
    }

    // 外部文件条目（只读）
    let external: Vec<&HookEntryView> = overview
        .entries
        .iter()
        .filter(|e| !matches!(e.source, HookSourceView::Config))
        .collect();
    if !external.is_empty() {
        let mut list = div().flex().flex_col().gap_1p5();
        list = list.child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.dim)
                .child(SharedString::from(format!(
                    "只读外部条目（{}）",
                    external.len()
                ))),
        );
        for entry in external {
            let source_badge = match &entry.source {
                HookSourceView::GlobalFile { .. } => pill("全局 JSON", t.dim, t),
                HookSourceView::ProjectFile { .. } => pill("项目 JSON", t.warn, t),
                HookSourceView::Config => pill("config.toml", t.dim, t),
            };
            list = list.child(
                div()
                    .px_2()
                    .py_1p5()
                    .rounded(px(RADIUS_CHIP))
                    .bg(t.surface_subtle)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(source_badge)
                    .child(pill(&entry.event, t.text, t))
                    .child(pill(&entry.kind, t.dim, t))
                    .when_some(entry.matcher.as_ref(), |d, m| {
                        d.child(pill(&format!("matcher:{m}"), t.dim, t))
                    })
                    .child(
                        div()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.text)
                            .child(SharedString::from(entry.target.clone())),
                    )
                    .when(entry.block_on_failure, |d| {
                        d.child(pill("失败阻断", t.bad, t))
                    })
                    .when(entry.async_run, |d| d.child(pill("异步", t.dim, t)))
                    .when(entry.env_count > 0, |d| {
                        d.child(pill(&format!("env ×{}", entry.env_count), t.dim, t))
                    }),
            );
        }
        box_ = box_.child(list);
    }

    box_
}

fn event_card(
    daemon: &DaemonStore,
    event: HookEventName,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let wb = &daemon.hooks;
    let meta = event_meta(event);
    let groups = wb.config.groups_for(event);
    let count: usize = groups.iter().map(|g| g.hooks.len()).sum();
    let expanded = wb.expanded_events.contains(&event);
    let editing_here = wb.draft.as_ref().is_some_and(|d| d.event == event);

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if meta.wired { t.text } else { t.dim })
                        .child(event.key()),
                )
                .child(div().text_xs().text_color(t.dim).child(meta.label))
                .child(if meta.wired {
                    if meta.is_gate() {
                        pill("门控", t.accent, t)
                    } else {
                        pill("观察", t.dim, t)
                    }
                } else {
                    pill("未接线", t.warn, t)
                })
                .when(count > 0, |d| d.child(pill(&format!("×{count}"), t.ok, t))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(button(
                    cx,
                    BtnKind::Soft,
                    format!("hooks-add-{}", event.key()),
                    "新增",
                    t,
                    cx.listener(move |daemon: &mut DaemonStore, _, window, cx| {
                        daemon.hooks.open_add(event, window, cx);
                        cx.notify();
                    }),
                ))
                .when(count > 0, |d| {
                    d.child(button(
                        cx,
                        BtnKind::Ghost,
                        format!("hooks-toggle-{}", event.key()),
                        if expanded { "收起" } else { "展开" },
                        t,
                        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                            if !daemon.hooks.expanded_events.remove(&event) {
                                daemon.hooks.expanded_events.insert(event);
                            }
                            cx.notify();
                        }),
                    ))
                }),
        );

    let mut card_div = card(t)
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .child(header)
        .child(div().text_xs().text_color(t.dim).child(meta.summary));

    if editing_here {
        if let Some(draft) = &wb.draft {
            card_div = card_div.child(draft_form(draft, daemon.requests.clone(), window, cx, t));
        }
    }

    if expanded && count > 0 {
        let mut rows = div().flex().flex_col().gap_1p5();
        for (group_idx, group) in groups.iter().enumerate() {
            for (handler_idx, handler) in group.hooks.iter().enumerate() {
                rows = rows.child(handler_row(
                    daemon,
                    event,
                    group_idx,
                    handler_idx,
                    group.matcher.as_deref(),
                    handler,
                    cx,
                    t,
                ));
            }
        }
        card_div = card_div.child(rows);
    }

    card_div
}

#[allow(clippy::too_many_arguments)]
fn handler_row(
    daemon: &DaemonStore,
    event: HookEventName,
    group_idx: usize,
    handler_idx: usize,
    matcher: Option<&str>,
    handler: &HookHandler,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let tx = daemon.requests.clone();
    let target = if handler.kind == "http" {
        handler.url.as_deref().unwrap_or("")
    } else {
        handler.command.as_deref().unwrap_or("")
    };
    let confirming = daemon.hooks.pending_delete == Some((event, group_idx, handler_idx));

    div()
        .px_2p5()
        .py_2()
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(pill(&handler.kind, t.dim, t))
                .child(pill(
                    &matcher
                        .map(|m| format!("matcher:{m}"))
                        .unwrap_or_else(|| "全部".to_string()),
                    t.dim,
                    t,
                ))
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.text)
                        .child(SharedString::from(target.to_string())),
                )
                .when_some(handler.timeout, |d, s| {
                    d.child(pill(&format!("{s}s"), t.dim, t))
                })
                .when(handler.async_run, |d| d.child(pill("异步", t.dim, t)))
                .when(handler.on_failure == FailurePolicy::Block, |d| {
                    d.child(pill("失败阻断", t.bad, t))
                })
                .when(!handler.env.is_empty(), |d| {
                    d.child(pill(&format!("env ×{}", handler.env.len()), t.dim, t))
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(button(
                    cx,
                    BtnKind::Ghost,
                    format!("hooks-edit-{}-{group_idx}-{handler_idx}", event.key()),
                    "编辑",
                    t,
                    cx.listener(move |daemon: &mut DaemonStore, _, window, cx| {
                        daemon
                            .hooks
                            .open_edit(event, group_idx, handler_idx, window, cx);
                        cx.notify();
                    }),
                ))
                .child(button(
                    cx,
                    if confirming {
                        BtnKind::Danger
                    } else {
                        BtnKind::Ghost
                    },
                    format!("hooks-del-{}-{group_idx}-{handler_idx}", event.key()),
                    if confirming { "确认删除" } else { "删除" },
                    t,
                    cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                        daemon
                            .hooks
                            .delete_handler(&tx, event, group_idx, handler_idx);
                        cx.notify();
                    }),
                )),
        )
}

fn draft_form(
    draft: &HookDraft,
    tx: futures::channel::mpsc::UnboundedSender<qaqh_gpui_wire::bridge::BridgeRequest>,
    _window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let meta = event_meta(draft.event);
    let entity_async = cx.entity();
    let entity_block = cx.entity();

    let kind_toggle = segmented_strip(
        vec![
            segmented_item(
                "hooks-kind-command",
                "command",
                draft.kind == DraftKind::Command,
                t,
                cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
                    if let Some(d) = daemon.hooks.draft.as_mut() {
                        d.kind = DraftKind::Command;
                        d.form_error = None;
                    }
                    cx.notify();
                }),
            ),
            segmented_item(
                "hooks-kind-http",
                "http",
                draft.kind == DraftKind::Http,
                t,
                cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
                    if let Some(d) = daemon.hooks.draft.as_mut() {
                        d.kind = DraftKind::Http;
                        d.form_error = None;
                    }
                    cx.notify();
                }),
            ),
        ],
        t,
    );

    let mut form = div()
        .p_3()
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(if draft.editing.is_some() {
                            "编辑 Hook 规则"
                        } else {
                            "新增 Hook 规则"
                        }),
                )
                .child(kind_toggle),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(t.dim).child(
                    if draft.kind == DraftKind::Command {
                        "命令（command）"
                    } else {
                        "URL（http:// 或 https://）"
                    },
                ))
                .child(Input::new(&draft.target).small()),
        );

    if meta.matcher_policy == MatcherPolicy::Tested {
        form = form.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child("Matcher 正则（可选）"),
                )
                .child(Input::new(&draft.matcher).small()),
        );
    } else {
        form = form.child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child("该事件忽略 matcher（无需填写）。"),
        );
    }

    form = form
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().text_color(t.dim).child("超时秒数（可选）"))
                        .child(Input::new(&draft.timeout).small()),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .child("环境变量（可选，K=V; K2=V2）"),
                        )
                        .child(Input::new(&draft.env_text).small()),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Switch::new("hooks-draft-async")
                                .checked(draft.async_run)
                                .small()
                                .on_change(move |next: &bool, _, cx: &mut gpui_kit::App| {
                                    let next = *next;
                                    entity_async.update(cx, |daemon, cx| {
                                        if let Some(d) = daemon.hooks.draft.as_mut() {
                                            d.async_run = next;
                                        }
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(div().text_xs().text_color(t.text).child("异步执行")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Switch::new("hooks-draft-block")
                                .checked(draft.block_on_failure)
                                .small()
                                .on_change(move |next: &bool, _, cx: &mut gpui_kit::App| {
                                    let next = *next;
                                    entity_block.update(cx, |daemon, cx| {
                                        if let Some(d) = daemon.hooks.draft.as_mut() {
                                            d.block_on_failure = next;
                                        }
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.text)
                                .child("失败时阻断（onFailure=block）"),
                        ),
                ),
        );

    if let Some(err) = &draft.form_error {
        form = form.child(
            div()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.clone())),
        );
    }

    form.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(button(
                cx,
                BtnKind::Primary,
                "hooks-draft-save",
                "保存",
                t,
                cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                    daemon.hooks.save_draft(&tx, cx);
                    cx.notify();
                }),
            ))
            .child(button(
                cx,
                BtnKind::Ghost,
                "hooks-draft-cancel",
                "取消",
                t,
                cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
                    daemon.hooks.draft = None;
                    cx.notify();
                }),
            )),
    )
}
