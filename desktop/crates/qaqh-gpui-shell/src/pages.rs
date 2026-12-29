//! Overcoder v5.0 主导航页面(DESIGN LAW v3.0 · v5.0.0):
//! - `startup_page`: 内联 StartupView(Antigravity 极简四锚点 + 错峰滑入建议行 + 双层统一 Composer);
//! - `tools_page`: 「工具」页(daemon `skills.catalog` 分组诊断 + `accordion_reveal` + `MCP` 只读表);
//! - `team_page`: 「团队」页(会话切换 Popover + KPI 统计 + 任务板依赖分析 + 树形花名册与状态光点);
//! - `access_page`: 「接入」页(全局模型目录概览 + 复用 `settings_ui::accounts` SIWC / DeepSeek 账号管理)。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, Div, FontWeight, Hsla, InteractiveElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::{
    BtnKind, RADIUS_CARD, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_POPOVER, button, card, pill,
    shadow_popover, soft,
};
use qaqh_gpui_kit::motion::{effective_motion, live_dot, shimmer_label, stagger_enter};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::store::SettingsEditor;
use qaqh_gpui_wire::bridge::{BridgeRequest, ConnectionState};
use qaqh_protocol::{TaskState, TeamAgentStatus};

use crate::daemon::{DaemonStore, clean_session_title};

/// 「工具」页子分栏(Skills / 插件 / MCP / 工具目录)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolsTab {
    #[default]
    Skills,
    Plugins,
    Mcp,
    Hooks,
    Catalog,
}

pub(crate) fn popover_trigger(
    cx: &gpui_kit::App,
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    tooltip: &'static str,
    t: &Palette,
) -> Button {
    Button::new(id)
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .dropdown_caret(true)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(t.surface_subtle)
                .foreground(t.dim)
                .hover(t.hover)
                .active(t.selected),
        )
        .icon(Icon::new(icon).with_size(Size::XSmall).text_color(t.dim))
        .label(label)
        .tooltip(tooltip)
}

pub(crate) fn popover_card(t: &Palette, width: f32) -> Div {
    div()
        .w(px(width))
        .rounded(px(RADIUS_POPOVER))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .shadow(shadow_popover(t))
        .p_1p5()
        .flex()
        .flex_col()
        .gap_0p5()
}

pub(crate) fn popover_option_row(
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    selected: bool,
    t: &Palette,
    on_pick: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px_2()
        .py_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .when(selected, |row| row.bg(t.accent_soft).text_color(t.accent))
        .when(!selected, |row| {
            row.text_color(t.text).hover(|style| style.bg(t.hover))
        })
        .on_click(move |_, window, cx| on_pick(window, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .truncate()
                        .child(title),
                )
                .children(subtitle.map(|sub| {
                    div()
                        .text_xs()
                        .text_color(if selected {
                            soft(t.accent, 0.85)
                        } else {
                            t.faint
                        })
                        .truncate()
                        .child(sub)
                })),
        )
        .children(selected.then(|| {
            Icon::new(IconName::Check)
                .with_size(Size::XSmall)
                .text_color(t.accent)
        }))
        .into_any_element()
}

fn page_shell(
    scroll_id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    header_right: Vec<AnyElement>,
    body: Vec<AnyElement>,
    t: &Palette,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .px_6()
                .py_4()
                .border_b_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text)
                                .child(title),
                        )
                        .child(div().text_xs().text_color(t.dim).truncate().child(subtitle)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .children(header_right),
                ),
        )
        .child(
            div()
                .id(scroll_id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_6()
                .pt_5()
                .pb_10()
                .child(
                    div()
                        .w_full()
                        .max_w(px(860.))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .children(body),
                ),
        )
}

// ============================================================================
// 1. 内联 StartupView(主页空态 / 新对话)
// ============================================================================

const SUGGESTIONS: [(IconName, &str, &str); 3] = [
    (
        IconName::GitBranch,
        "分析当前项目的模块架构与核心调用流",
        "请系统性分析当前项目的代码架构、核心模块职责与依赖流向。",
    ),
    (
        IconName::Bug,
        "审查近期变更并排查潜在缺陷",
        "请检查最近的代码变更，排查潜在的边界条件漏洞或状态冲突。",
    ),
    (
        IconName::Gauge,
        "定位性能热点与内存开销并给出优化方案",
        "请分析项目的性能热点与资源占用，并给出针对性的优化方案。",
    ),
];

pub(crate) fn startup_page(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let conn_banner = match &daemon.connection {
        ConnectionState::Ready { .. } => None,
        ConnectionState::Connecting => Some(
            div()
                .px_3()
                .py_2()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.warn, 0.10))
                .border_1()
                .border_color(soft(t.warn, 0.25))
                .flex()
                .items_center()
                .gap_2()
                .child(live_dot(t.warn, effective_motion(cx) != MotionLevel::Off))
                .child(
                    div()
                        .text_xs()
                        .text_color(t.warn)
                        .child("正在连接本地 daemon…"),
                )
                .into_any_element(),
        ),
        ConnectionState::Failed { detail } => Some(
            div()
                .px_3()
                .py_2()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.bad, 0.08))
                .border_1()
                .border_color(soft(t.bad, 0.24))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(live_dot(t.bad, false))
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.bad)
                                .truncate()
                                .child(SharedString::from(detail.clone())),
                        ),
                )
                .child(button(
                    cx,
                    BtnKind::Soft,
                    "startup-reconnect",
                    "重试连接",
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        daemon.shell_error = None;
                        let _ = daemon.requests.unbounded_send(BridgeRequest::Reconnect);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        ),
    };

    let hero = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .size(px(34.))
                        .rounded(px(10.))
                        .bg(t.surface_subtle)
                        .border_1()
                        .border_color(t.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Sparkles)
                                .with_size(Size::Small)
                                .text_color(t.text),
                        ),
                )
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text)
                        .child("QAQHarness"),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(t.dim)
                .child("选定工作区，直接描述你的目标，立刻开启原生工程协作。"),
        );

    let mut suggestion_rows = Vec::with_capacity(SUGGESTIONS.len());
    for (idx, (icon, title, prompt)) in SUGGESTIONS.into_iter().enumerate() {
        let row = div()
            .id(SharedString::from(format!("startup-sug-{idx}")))
            .w_full()
            .px_2p5()
            .py_2()
            .rounded(px(RADIUS_CONTROL))
            .flex()
            .items_center()
            .gap_2p5()
            .cursor_pointer()
            .hover(|s| s.bg(t.hover))
            .on_click(cx.listener(move |daemon, _, window, cx| {
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.set_text(prompt, window, cx);
                    composer.focus(window, cx);
                });
                cx.notify();
            }))
            .child(Icon::new(icon).with_size(Size::XSmall).text_color(t.faint))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(t.dim)
                    .truncate()
                    .child(title),
            )
            .into_any_element();
        suggestion_rows.push(stagger_enter(
            format!("startup-sug-stagger-{}-{idx}", daemon.page_epoch),
            idx,
            SUGGESTIONS.len(),
            row,
            window,
            cx,
        ));
    }

    crate::startup_composer::sync_props(daemon, cx);
    let lightbox = daemon.startup_lightbox.as_ref().map(|(image, display_name)| {
        let bytes = daemon.blobs.get(&image.hash);
        let weak = cx.weak_entity();
        qaqh_gpui_session::attachments::render_lightbox(
            image,
            bytes,
            display_name.as_deref(),
            move |_, cx| {
                let _ = weak.update(cx, |daemon, cx| {
                    if daemon.startup_lightbox.take().is_some() {
                        cx.notify();
                    }
                });
            },
            t,
        )
    });

    div()
        .id("startup-stage")
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .on_drop::<gpui_kit::ExternalPaths>(cx.listener(
            |daemon, paths: &gpui_kit::ExternalPaths, window, cx| {
                crate::startup_composer::sync_props(daemon, cx);
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.handle_external_paths(&paths.0, window, cx);
                });
            },
        ))
        .child(
            div()
                .id("startup-scroll")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .px_6()
                .py_8()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(720.))
                        .flex()
                        .flex_col()
                        .gap_5()
                        .children(conn_banner)
                        .child(hero)
                        .child(div().flex().flex_col().gap_0p5().children(suggestion_rows))
                        .child(daemon.startup_composer.clone()),
                ),
        )
        .children(lightbox)
        .into_any_element()
}

// ============================================================================
// 2. 「工具」页 (Skills catalog + MCP 只读视图)
// ============================================================================

pub(crate) fn tools_page(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let tab_strip = crate::tab_motion::tools_strip(daemon, window, cx, t);

    let rescan_btn = button(
        cx,
        BtnKind::Soft,
        "tools-rescan",
        if daemon.skills_scanning {
            "扫描中…"
        } else {
            "重新扫描"
        },
        t,
        cx.listener(|daemon, _, _, cx| {
            daemon.refresh_skills();
            daemon.refresh_tool_catalog(cx);
            let _ = daemon.requests.unbounded_send(BridgeRequest::Config(
                qaqh_protocol::ConfigRequest::LoadFull,
            ));
            if daemon.tools_tab == ToolsTab::Hooks {
                let tx = daemon.requests.clone();
                let ws = daemon.hooks.selected_workspace.clone().or_else(|| {
                    daemon
                        .workspaces
                        .iter()
                        .find(|w| !w.missing_dir)
                        .map(|w| w.path.clone())
                });
                daemon.hooks.refresh(&tx, ws);
            }
            cx.notify();
        }),
    );

    let header_right = vec![tab_strip, rescan_btn.into_any_element()];

    let body = crate::tab_motion::tools_body(daemon, window, cx, t);

    page_shell(
        "tools-page-scroll",
        "工具",
        "会话可用的 Skills 与 MCP 工具能力，由本地 daemon 解析与校验。",
        header_right,
        body,
        t,
    )
    .into_any_element()
}

// ============================================================================
// 3. 「团队」页 (TaskBoard + Roster)
// ============================================================================

fn task_state_meta(state: TaskState, t: &Palette) -> (&'static str, Hsla) {
    match state {
        TaskState::Open => ("待认领", t.dim),
        TaskState::Claimed => ("进行中", t.accent),
        TaskState::Completed => ("已完结", t.ok),
        TaskState::Cancelled => ("已取消", t.bad),
    }
}

fn agent_status_meta(status: TeamAgentStatus, t: &Palette) -> (&'static str, Hsla, bool) {
    match status {
        TeamAgentStatus::PendingInit => ("初始化中", t.warn, true),
        TeamAgentStatus::Running => ("运行中", t.accent, true),
        TeamAgentStatus::Idle => ("空闲", t.dim, false),
        TeamAgentStatus::WaitingUser => ("等待用户", t.warn, true),
        TeamAgentStatus::Interrupted => ("已中断", t.warn, false),
        TeamAgentStatus::Completed => ("已完成", t.ok, false),
        TeamAgentStatus::Errored => ("异常", t.bad, false),
        TeamAgentStatus::Shutdown => ("已关停", t.faint, false),
        TeamAgentStatus::NotFound => ("未找到", t.bad, false),
    }
}

pub(crate) fn team_page(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let weak = cx.entity().downgrade();
    let t_copy = *t;

    let selected_seed = daemon.team_page_seed.clone();
    let active_label = selected_seed
        .as_ref()
        .and_then(|seed| daemon.sessions.iter().find(|s| &s.id == seed))
        .map(|row| clean_session_title(row, &daemon.workspaces).to_string())
        .unwrap_or_else(|| "选择会话".to_owned());
    let active_short: String = active_label.chars().take(26).collect();

    let session_opts: Vec<(qaqh_protocol::SessionId, String, Option<String>)> = daemon
        .sessions
        .iter()
        .filter(|s| !s.archived)
        .map(|row| {
            let title = clean_session_title(row, &daemon.workspaces).to_string();
            let ws = row
                .workspace_id
                .as_ref()
                .and_then(|wid| daemon.workspaces.iter().find(|w| &w.id == wid))
                .map(|w| w.title.clone());
            (row.id.clone(), title, ws)
        })
        .collect();

    let session_picker = Popover::new("team-session-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "team-session-btn",
            IconName::MessageSquare,
            active_short,
            "切换查看目标会话的团队与任务板",
            t,
        ))
        .content(move |_state, _window, cx| {
            let popover: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card_box = popover_card(&t_copy, 290.);
            card_box = card_box.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t_copy.faint)
                    .child("选择活跃会话"),
            );
            let mut scroll = div()
                .id("team-session-list")
                .max_h(px(280.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_0p5();
            if session_opts.is_empty() {
                scroll = scroll.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_xs()
                        .text_color(t_copy.dim)
                        .child("暂无活跃会话"),
                );
            } else {
                for (sid, title, ws) in &session_opts {
                    let is_sel = selected_seed.as_ref() == Some(sid);
                    let sid_owned = sid.clone();
                    let w = weak.clone();
                    let pop = popover.clone();
                    scroll = scroll.child(popover_option_row(
                        SharedString::from(format!("team-sess-{sid}")),
                        SharedString::from(title.clone()),
                        ws.clone().map(SharedString::from),
                        is_sel,
                        &t_copy,
                        move |window, cx| {
                            let sid = sid_owned.clone();
                            let _ = w.update(cx, |daemon, cx| {
                                daemon.team_page_seed = Some(sid);
                                daemon.page_epoch = daemon.page_epoch.wrapping_add(1);
                                daemon.refresh_team_page();
                                cx.notify();
                            });
                            let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                        },
                    ));
                }
            }
            card_box.child(scroll)
        })
        .into_any_element();

    let refresh_btn = button(
        cx,
        BtnKind::Soft,
        "team-refresh",
        if daemon.team_page_loading {
            "刷新中…"
        } else {
            "刷新"
        },
        t,
        cx.listener(|daemon, _, _, cx| {
            daemon.refresh_team_page();
            cx.notify();
        }),
    );

    let body = team_page_body(daemon, window, cx, t);
    page_shell(
        "team-page-scroll",
        "团队与任务板",
        "跨代理任务板（认领/依赖/产出）与实时花名册投影。",
        vec![session_picker, refresh_btn.into_any_element()],
        body,
        t,
    )
    .into_any_element()
}

fn team_page_body(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let Some(target_seed) = &daemon.team_page_seed else {
        return vec![
            card(t)
                .p_5()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Users)
                        .with_size(Size::Medium)
                        .text_color(t.faint),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text)
                        .child("暂无可查看的团队快照"),
                )
                .child(div().text_xs().text_color(t.dim).child(
                    "请先在主页创建或选择一个会话，然后在此查看多代理协同任务与成员花名册。",
                ))
                .into_any_element(),
        ];
    };

    let snapshot = daemon
        .team_page_snapshot
        .as_ref()
        .filter(|(seed, _)| seed == target_seed)
        .map(|(_, resp)| resp);

    let Some(resp) = snapshot else {
        return vec![
            card(t)
                .p_4()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Clock)
                        .with_size(Size::XSmall)
                        .text_color(t.dim),
                )
                .child(shimmer_label(
                    "team-loading-shimmer",
                    "正在拉取团队快照…",
                    t,
                ))
                .into_any_element(),
        ];
    };

    let tasks = &resp.tasks.tasks;
    let total_tasks = tasks.len();
    let in_progress = tasks
        .iter()
        .filter(|task| matches!(task.state, TaskState::Open | TaskState::Claimed))
        .count();
    let completed = tasks
        .iter()
        .filter(|task| matches!(task.state, TaskState::Completed))
        .count();
    let total_agents = resp.team.members.len();

    let kpi_strip = div()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(kpi_card("总任务", total_tasks.to_string(), t))
        .child(kpi_card("待办 / 进行中", in_progress.to_string(), t))
        .child(kpi_card("已完结", completed.to_string(), t))
        .child(kpi_card("团队成员", total_agents.to_string(), t))
        .into_any_element();

    let task_cards: Vec<AnyElement> =
        if tasks.is_empty() {
            vec![
                card(t)
                    .p_4()
                    .text_xs()
                    .text_color(t.dim)
                    .child("当前会话还没有任务板记录。")
                    .into_any_element(),
            ]
        } else {
            tasks
                .iter()
                .enumerate()
                .map(|(idx, task)| {
                    let (state_label, state_color) = task_state_meta(task.state, t);
                    let deps_satisfied = task.depends_on.iter().all(|dep_id| {
                        tasks
                            .iter()
                            .find(|other| &other.task_id == dep_id)
                            .is_some_and(|dep| matches!(dep.state, TaskState::Completed))
                    });
                    let blocked = !deps_satisfied
                        && matches!(task.state, TaskState::Open | TaskState::Claimed);
                    let owner_name = task
                        .owner
                        .as_deref()
                        .and_then(|o| o.rsplit('/').next())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("未认领")
                        .to_owned();

                    let dep_titles: Vec<String> = task
                        .depends_on
                        .iter()
                        .map(|dep_id| {
                            tasks
                                .iter()
                                .find(|other| &other.task_id == dep_id)
                                .map(|other| other.title.clone())
                                .unwrap_or_else(|| dep_id.clone())
                        })
                        .collect();

                    let mut el = card(t).p_3p5().flex().flex_col().gap_2();
                    el = el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .flex_1()
                                    .child(pill(state_label, state_color, t))
                                    .when(blocked, |row| row.child(pill("等待依赖", t.warn, t)))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text)
                                            .truncate()
                                            .child(task.title.clone()),
                                    ),
                            )
                            .child(div().flex_shrink_0().text_xs().text_color(t.faint).child(
                                SharedString::from(format!(
                                    "{owner_name} · epoch {}",
                                    task.claim_epoch
                                )),
                            )),
                    );

                    if !dep_titles.is_empty() {
                        el = el.child(div().text_xs().text_color(t.dim).child(SharedString::from(
                            format!("前置依赖：{}", dep_titles.join("、")),
                        )));
                    }
                    if !task.acceptance.is_empty() {
                        el = el.child(
                            div()
                                .pl_3()
                                .border_l_1()
                                .border_color(t.border_subtle)
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(task.acceptance.iter().map(|acc| {
                                    div()
                                        .text_xs()
                                        .text_color(t.dim)
                                        .child(SharedString::from(format!("• {acc}")))
                                })),
                        );
                    }
                    if !task.write_scope_warnings.is_empty() {
                        el =
                            el.child(div().text_xs().text_color(t.warn).child(SharedString::from(
                                format!("写冲突提示：{}", task.write_scope_warnings.join(" / ")),
                            )));
                    }
                    if !task.artifacts.is_empty() {
                        el = el.child(div().text_xs().text_color(t.faint).child(
                            SharedString::from(format!("{} 项产出附件", task.artifacts.len())),
                        ));
                    }
                    stagger_enter(
                        format!("team-task-{}-{idx}", daemon.page_epoch),
                        idx,
                        total_tasks,
                        el.into_any_element(),
                        window,
                        cx,
                    )
                })
                .collect()
        };

    let mut sorted_members = resp.team.members.clone();
    sorted_members.sort_by(|a, b| a.member_id.cmp(&b.member_id));
    let agent_cards: Vec<AnyElement> = if sorted_members.is_empty() {
        vec![
            card(t)
                .p_4()
                .text_xs()
                .text_color(t.dim)
                .child("当前会话还没有队友；让模型 spawn_teammate 召集即可出现在这里。")
                .into_any_element(),
        ]
    } else {
        let count = sorted_members.len();
        sorted_members
            .into_iter()
            .enumerate()
            .map(|(idx, member)| {
                let is_lead = member.role == "lead";
                let display = member.name.clone();
                let head_session_id = member.head_session_id.clone();
                let (status_label, status_color, active) = agent_status_meta(member.status, t);
                let residency_label = match member.residency {
                    qaqh_protocol::TeamAgentResidency::Loaded => "常驻",
                    qaqh_protocol::TeamAgentResidency::Unloaded => "已休眠",
                };
                let policy_label = match member.interaction_policy {
                    qaqh_protocol::InteractionPolicy::Interactive => "审批直连",
                    qaqh_protocol::InteractionPolicy::AutonomousSandbox => "自主沙箱",
                };
                let tip = format!(
                    "member {} \nhead {}",
                    member.member_id,
                    head_session_id.as_str()
                );

                let row = div()
                    .id(SharedString::from(format!("team-member-{idx}")))
                    .px_3p5()
                    .py_2p5()
                    .rounded(px(RADIUS_CARD))
                    .bg(t.card)
                    .border_1()
                    .border_color(t.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover))
                    .tooltip(move |win, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(win, cx)
                    })
                    .on_click(cx.listener(move |daemon, _, window, cx| {
                        // ADR-0053：面板直达任意队友会话（直聊按当前链头切流）。
                        daemon.select(head_session_id.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .flex_1()
                            .child(live_dot(status_color, active))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text)
                                    .truncate()
                                    .child(display),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.faint)
                                    .truncate()
                                    .child(if is_lead { "lead" } else { "teammate" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .child(div().text_xs().text_color(t.faint).child(policy_label))
                            .child(div().text_xs().text_color(t.faint).child(residency_label))
                            .child(pill(status_label, status_color, t)),
                    );

                stagger_enter(
                    format!("team-agent-stagger-{}-{idx}", daemon.page_epoch),
                    idx,
                    count,
                    row.into_any_element(),
                    window,
                    cx,
                )
            })
            .collect()
    };

    vec![
        stagger_enter(
            format!("team-kpi-{}", daemon.page_epoch),
            0,
            3,
            kpi_strip,
            window,
            cx,
        ),
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child("任务板"),
            )
            .children(task_cards)
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child("成员花名册"),
                    )
                    .child(stop_team_button(resp.team.team_id.as_deref(), t, cx)),
            )
            .children(agent_cards)
            .into_any_element(),
    ]
}

/// ADR-0053：显式 `StopTeam` 按钮——统一取消全队在飞回合；队友会话本身存续。
fn stop_team_button(
    team_id: Option<&str>,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> AnyElement {
    let Some(team_id) = team_id.map(str::to_owned) else {
        return div().into_any_element();
    };
    div()
        .id(SharedString::from("team-stop-button"))
        .cursor_pointer()
        .px_2p5()
        .py_1()
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(t.border_subtle)
        .text_xs()
        .text_color(t.warn)
        .hover(|s| s.bg(t.hover))
        .child("停止全队")
        .on_click(cx.listener(move |daemon, _, _window, _cx| {
            let _ = daemon.requests.unbounded_send(BridgeRequest::Command {
                command_id: qaqh_gpui_wire::ids::new_id("cmd"),
                request: qaqh_protocol::CommandRequest::StopTeam {
                    team_id: team_id.clone(),
                },
            });
        }))
        .into_any_element()
}

fn kpi_card(label: &'static str, value: String, t: &Palette) -> Div {
    card(t)
        .flex_1()
        .min_w(px(150.))
        .px_4()
        .py_3()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(t.dim).child(label))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(t.text)
                .child(value),
        )
}

// ============================================================================
// 4. 「接入」页 (模型目录概览 + OAuth/套餐账号额度管理)
// ============================================================================

pub(crate) fn access_page(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let refresh_btn = button(
        cx,
        BtnKind::Soft,
        "access-refresh",
        "刷新账号状态",
        t,
        cx.listener(|daemon, _, _, cx| {
            daemon.refresh_accounts();
            let _ = daemon.requests.unbounded_send(BridgeRequest::Config(
                qaqh_protocol::ConfigRequest::ListProviders,
            ));
            cx.notify();
        }),
    );
    let catalog_btn = button(
        cx,
        BtnKind::Primary,
        "access-open-catalog",
        "管理服务商与模型",
        t,
        cx.listener(|daemon, _, window, cx| {
            daemon.open_settings(SettingsEditor::Catalog, window, cx);
        }),
    );

    let (default_model_text, provider_count, model_count) = match &daemon.providers {
        Some(catalog) => {
            let def = catalog
                .default_model_selection
                .as_ref()
                .map(|m| format!("{} / {}", m.provider_id, m.model_id))
                .unwrap_or_else(|| "尚未设定默认模型".to_owned());
            let mut active_providers = 0usize;
            let mut active_models = 0usize;
            for (pid, provider) in &catalog.providers {
                let mut has_any = false;
                for mid in provider.models.keys() {
                    if qaqh_config_schema::profile::resolve_model_selection(
                        catalog,
                        &qaqh_config_schema::profile::ModelSelection {
                            provider_id: pid.clone(),
                            model_id: mid.clone(),
                            options: Default::default(),
                        },
                    )
                    .is_ok()
                    {
                        has_any = true;
                        active_models += 1;
                    }
                }
                if has_any {
                    active_providers += 1;
                }
            }
            (def, active_providers, active_models)
        }
        None => ("读取模型目录中…".to_owned(), 0, 0),
    };

    let overview = stagger_enter(
        format!("access-overview-{}", daemon.page_epoch),
        0,
        2,
        card(t)
            .p_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::KeyRound).with_size(Size::XSmall).text_color(t.dim))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text)
                                    .child("当前模型目录与默认来源"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(format!(
                                "全局默认：{default_model_text} · 已配置 {provider_count} 个服务商 / {model_count} 个可用模型"
                            ))),
                    ),
            )
            .child(button(
                cx,
                BtnKind::Ghost,
                "access-edit-byok",
                "管理服务商目录 →",
                t,
                cx.listener(|daemon, _, window, cx| {
                    daemon.open_settings(SettingsEditor::Catalog, window, cx);
                }),
            ))
            .into_any_element(),
        window,
        cx,
    );

    let accounts_el = stagger_enter(
        format!("access-accounts-{}", daemon.page_epoch),
        1,
        2,
        crate::settings_ui::accounts(daemon, cx, t).into_any_element(),
        window,
        cx,
    );

    page_shell(
        "access-page-scroll",
        "账号与接入",
        "统一管理订阅套餐浏览器授权与自带 API Key（BYOK）服务商目录。",
        vec![
            refresh_btn.into_any_element(),
            catalog_btn.into_any_element(),
        ],
        vec![overview, accounts_el],
        t,
    )
    .into_any_element()
}
