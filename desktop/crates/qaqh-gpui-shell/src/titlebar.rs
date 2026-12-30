//! 融合自定义 TitleBar(42px,透出 Win11 Mica):
//! 左侧 = 侧栏弹簧切换钮 + 当前会话面包屑(工作区 / 清洗标题 / Goal / 封箱);
//! 右侧 = 概览 + GitHub 独立抽屉 + 任务板 + 终端 + 主题(紧接系统三键)。

#[cfg(target_os = "windows")]
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::TitleBar;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Context, FontWeight, MouseButton, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::soft;
use qaqh_gpui_kit::primitives::titlebar_pill;
use qaqh_gpui_kit::settings;
use qaqh_gpui_kit::theme::{Palette, ThemeMode};
use qaqh_gpui_session::github::GitHubStatusIndicator;

use crate::daemon::{DaemonStore, PrimarySection};

pub(crate) fn render(
    daemon: &DaemonStore,
    window: &Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> impl IntoElement {
    let anchors = daemon.handoff_anchors.clone();
    let sidebar_btn = div()
        .relative()
        .child(titlebar_pill(
            "tb-sidebar",
            IconName::PanelLeft,
            None,
            None,
            daemon.sidebar_open,
            if daemon.sidebar_open {
                "收起侧栏"
            } else {
                "展开侧栏"
            },
            t,
            cx.listener(|daemon, _, _, cx| {
                daemon.toggle_sidebar_manual(None, cx);
            }),
        ))
        .child(qaqh_gpui_session::handoff::anchor_probe(move |bounds| {
            anchors.record_titlebar_toggle(bounds);
        }));

    let mut left = div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .overflow_hidden()
        .child(sidebar_btn);

    if daemon.settings_open {
        left = left.child(brand_crumb(Some("设置"), t));
    } else if daemon.section == PrimarySection::Tools {
        left = left.child(brand_crumb(Some("工具"), t));
    } else if daemon.section == PrimarySection::Team {
        left = left.child(brand_crumb(Some("团队"), t));
    } else if daemon.section == PrimarySection::Access {
        left = left.child(brand_crumb(Some("接入"), t));
    } else if daemon.section == PrimarySection::GitHub {
        left = left.child(brand_crumb(Some("GitHub"), t));
    } else if daemon.new_session_open {
        left = left.child(brand_crumb(Some("新对话"), t));
    } else if let Some(session_entity) = &daemon.current {
        let (workspace, plain_title, goal, seal, crumb) = {
            let store = session_entity.read(cx);
            let session_id = store.session_id.clone();
            let crumb = crate::team_roster::crumb(&session_id, &daemon.sessions, |row| {
                crate::daemon::clean_session_title(row, &daemon.workspaces)
            });
            (
                store.workspace_tail(),
                store.display_title(),
                store.goal.clone(),
                store.handoff_seal.clone(),
                crumb,
            )
        };
        left = left
            .children(workspace.map(|ws| {
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_xs().text_color(t.dim).child(ws))
                    .child(div().text_xs().text_color(t.faint).child("/"))
            }))
            .child(match crumb {
                Some(crumb) => teammate_crumb(crumb, t, cx),
                None => div()
                    .max_w(px(340.))
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child(plain_title)
                    .into_any_element(),
            })
            .children(goal.map(|goal| {
                qaqh_gpui_session::goal::goal_badge(&goal, session_entity, t).into_any_element()
            }))
            .children(seal.as_ref().map(|seal| {
                let target = session_entity.clone();
                div()
                    .id("tb-handoff-seal")
                    .h(px(24.))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .rounded_full()
                    .bg(soft(t.ok, 0.12))
                    .border_1()
                    .border_color(soft(t.ok, 0.24))
                    .text_xs()
                    .text_color(t.ok)
                    .cursor_pointer()
                    .hover(|style| style.bg(soft(t.ok, 0.2)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        let _ = target.update(cx, |store, cx| {
                            store.open_handoff_successor(cx);
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::PackageCheck)
                            .with_size(Size::XSmall)
                            .text_color(t.ok),
                    )
                    .child(SharedString::from(format!(
                        "已封箱 · {}",
                        seal.work_summary
                    )))
                    .into_any_element()
            }));
    } else {
        left = left.child(brand_crumb(None, t));
    }

    let current_seed = daemon
        .current
        .as_ref()
        .map(|current| current.read(cx).session_id.clone());
    let team_counts = match (&daemon.team, &current_seed) {
        (Some((seed, resp)), Some(cur)) if seed == cur && !resp.tasks.tasks.is_empty() => {
            let tasks = &resp.tasks.tasks;
            let done = tasks
                .iter()
                .filter(|task| matches!(task.state, qaqh_protocol::TaskState::Completed))
                .count();
            Some((done, tasks.len()))
        }
        _ => None,
    };

    let in_session = daemon.section == PrimarySection::Home
        && !daemon.settings_open
        && !daemon.new_session_open
        && daemon.current.is_some();

    let (overview_active, github_active, overview_badge, github_status) = daemon
        .current
        .as_ref()
        .map(|current| {
            let store = current.read(cx);
            let badge = store.git_state.status.as_ref().and_then(|st| {
                if !st.dirty {
                    return None;
                }
                if !st.files.is_empty() {
                    Some(SharedString::from(st.files.len().to_string()))
                } else {
                    Some(SharedString::from("•"))
                }
            });
            let (overview_active, github_active) = drawer_flags(store);
            let github_status = store.github_status_indicator();
            (overview_active, github_active, badge, github_status)
        })
        .unwrap_or((false, false, None, None));
    let overview_btn = in_session.then(|| {
        titlebar_pill(
            "tb-overview",
            IconName::GitCompare,
            Some("概览".into()),
            overview_badge,
            overview_active,
            "打开/收起 Git、文件与代码预览概览面板",
            t,
            cx.listener(|daemon, _, _, cx| {
                toggle_overview(daemon, cx);
            }),
        )
    });
    let github_btn = in_session.then(|| {
        let tip = match github_status {
            Some(GitHubStatusIndicator::Running) => "GitHub · CI 运行中（点击查看实时流）",
            Some(GitHubStatusIndicator::Failed) => "GitHub · CI 存在失败检查（点击查看日志）",
            Some(GitHubStatusIndicator::Passed) => "GitHub · CI 已全部通过",
            None => "GitHub：当前分支的 PR 与检查",
        };
        let dot_color = match github_status {
            Some(GitHubStatusIndicator::Running) => Some(t.warn),
            Some(GitHubStatusIndicator::Failed) => Some(t.bad),
            Some(GitHubStatusIndicator::Passed) => Some(t.ok),
            None => None,
        };
        div()
            .relative()
            .child(titlebar_pill(
                "tb-github",
                IconName::Github,
                None,
                None,
                github_active,
                tip,
                t,
                cx.listener(|daemon, _, _, cx| {
                    toggle_github(daemon, cx);
                }),
            ))
            .children(dot_color.map(|color| {
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(color)
                    .border_1()
                    .border_color(t.stage)
            }))
    });

    let team_btn = (in_session && team_counts.is_some()).then(|| {
        let (done, total) = team_counts.unwrap();
        let pct = if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32) * 100.0
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(qaqh_gpui_kit::kit::progress_ring(
                "tb-team-ring",
                pct,
                if done == total { t.ok } else { t.accent },
                Size::XSmall,
            ))
            .child(titlebar_pill(
                "tb-inspector",
                IconName::Users,
                Some("团队".into()),
                Some(SharedString::from(format!("{done}/{total}"))),
                daemon.inspector_open,
                "收起/展开团队任务面板",
                t,
                cx.listener(|daemon, _, _, cx| {
                    let opening = !daemon.inspector_open;
                    daemon.inspector_open = opening;
                    if opening && let Some(current) = daemon.current.clone() {
                        current.update(cx, |store, cx| {
                            if store.code_panel.is_open() {
                                qaqh_gpui_session::code_panel::close(store, cx);
                            }
                            if store.github.drawer_open {
                                qaqh_gpui_session::github::drawer::close(store, cx);
                            }
                        });
                    }
                    cx.notify();
                }),
            ))
    });

    let shell_count = daemon.shells.len();
    let terminal_btn = titlebar_pill(
        "tb-terminal",
        IconName::SquareTerminal,
        Some("终端".into()),
        (shell_count > 0).then(|| SharedString::from(shell_count.to_string())),
        daemon.shell_dock_open,
        "切换底部交互终端",
        t,
        cx.listener(|daemon, _, window, cx| {
            crate::shell_panel::toggle(daemon, window, cx);
        }),
    );

    let mode = settings::get(cx).appearance.theme_mode;
    let theme_icon = match mode {
        ThemeMode::System => IconName::Monitor,
        ThemeMode::Light => IconName::Sun,
        ThemeMode::Dark => IconName::Moon,
    };
    let theme_tip = format!("主题：{}（点击切换）", mode.label());
    let theme_btn = titlebar_pill(
        "tb-theme",
        theme_icon,
        None,
        None,
        false,
        theme_tip,
        t,
        cx.listener(|_, _, _, cx| {
            let next = settings::get(cx).appearance.theme_mode.next();
            settings::update(cx, |content| content.appearance.theme_mode = next);
        }),
    );

    let right = div()
        .flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .when(cfg!(target_os = "windows"), |el| el.pr_1p5())
        .when(!cfg!(target_os = "windows"), |el| el.pr_2())
        .child(crate::command_palette::titlebar_trigger(cx, t))
        .children(overview_btn)
        .children(github_btn)
        .children(team_btn)
        .child(terminal_btn)
        .child(theme_btn);

    let bar = TitleBar::new()
        .h(px(42.))
        .overflow_hidden()
        .bg(gpui_kit::transparent_black())
        .border_b_0()
        .child(left)
        .child(right);
    // Keep custom caption buttons as a sibling outside TitleBar's Drag hitbox:
    // gpui iterates window_control_hitboxes forward (parent first), so nesting
    // Min/Max/Close inside `bar` makes WM_NCHITTEST always return HTCAPTION.
    #[cfg(target_os = "windows")]
    {
        compose_windows_bar(bar, window.is_maximized(), t).into_any_element()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        bar.into_any_element()
    }
}

#[cfg(target_os = "windows")]
fn compose_windows_bar(
    bar: TitleBar,
    maximized: bool,
    t: &Palette,
) -> impl gpui_kit::IntoElement {
    div()
        .w_full()
        .h(px(42.))
        .flex()
        .flex_row()
        .items_stretch()
        .flex_shrink_0()
        .child(div().flex_1().min_w_0().child(bar.window_controls(false)))
        .child(caption_buttons(maximized, t))
}

#[cfg(target_os = "windows")]
fn win32_hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(windows::Win32::Foundation::HWND(
            handle.hwnd.get() as *mut core::ffi::c_void,
        )),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
fn restore_or_maximize_cmd(
    maximized: bool,
) -> windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_NORMAL};
    if maximized { SW_NORMAL } else { SW_MAXIMIZE }
}

#[cfg(target_os = "windows")]
fn caption_buttons(maximized: bool, t: &Palette) -> impl gpui_kit::IntoElement {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_MINIMIZE, ShowWindowAsync, WM_CLOSE};

    let (max_id, max_label, max_icon) = if maximized {
        ("win-restore", "还原", IconName::WindowRestore)
    } else {
        ("win-maximize", "最大化", IconName::WindowMaximize)
    };
    div()
        .id("win-caption-buttons")
        .h(px(42.))
        .flex()
        .flex_shrink_0()
        .items_stretch()
        .child(caption_button(
            "win-minimize",
            "最小化",
            IconName::WindowMinimize,
            gpui_kit::WindowControlArea::Min,
            false,
            t,
            |_, window, _| {
                if let Some(hwnd) = win32_hwnd(window) {
                    // Return value indicates previous visibility, not failure.
                    let _ = unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) };
                } else {
                    window.minimize_window();
                }
            },
        ))
        .child(caption_button(
            max_id,
            max_label,
            max_icon,
            gpui_kit::WindowControlArea::Max,
            false,
            t,
            |_, window, _| {
                // gpui_platform_windows::zoom() only sends SW_MAXIMIZE and never restores.
                if let Some(hwnd) = win32_hwnd(window) {
                    let cmd = restore_or_maximize_cmd(window.is_maximized());
                    let _ = unsafe { ShowWindowAsync(hwnd, cmd) };
                } else {
                    window.zoom_window();
                }
            },
        ))
        .child(caption_button(
            "win-close",
            "关闭",
            IconName::WindowClose,
            gpui_kit::WindowControlArea::Close,
            true,
            t,
            |_, window, _| {
                // Post WM_CLOSE so on_window_should_close runs and persists window state.
                if let Some(hwnd) = win32_hwnd(window) {
                    if let Err(err) = unsafe {
                        PostMessageW(Some(hwnd), WM_CLOSE, WPARAM::default(), LPARAM::default())
                    } {
                        eprintln!("caption close failed: {err}");
                    }
                } else {
                    window.remove_window();
                }
            },
        ))
}

#[cfg(target_os = "windows")]
fn caption_button(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    area: gpui_kit::WindowControlArea,
    close: bool,
    t: &Palette,
    listener: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl gpui_kit::IntoElement {
    let hover_bg = if close { t.bad } else { t.hover };
    let hover_fg = if close { t.on_accent } else { t.text };
    div()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .w(px(46.))
        .h(px(42.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .text_color(t.text)
        .window_control_area(area)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .on_click(move |event, window, cx| {
            // Prevent handle_nc_mouse_up_msg from running the native action a second time.
            cx.stop_propagation();
            listener(event, window, cx);
        })
        .child(Icon::new(icon).with_size(Size::XSmall))
}

fn teammate_crumb(
    crumb: crate::team_roster::Crumb,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> gpui_kit::AnyElement {
    let lead = crumb.lead_head.clone();
    let teammate = crumb.teammate_head.clone();
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .min_w(px(0.))
        .child(crumb_jump(crumb.lead_title, lead, t, cx))
        .child(div().text_xs().text_color(t.faint).child("/"))
        .child(crumb_jump(crumb.teammate_name, teammate, t, cx))
        .into_any_element()
}

fn crumb_jump(
    label: SharedString,
    target: qaqh_protocol::SessionId,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("tb-crumb-{}", target.as_str())))
        .max_w(px(220.))
        .min_w(px(0.))
        .truncate()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text)
        .cursor_pointer()
        .on_click(cx.listener(move |daemon, _, window, cx| {
            daemon.select(target.clone(), window, cx);
        }))
        .child(label)
}

fn drawer_flags(store: &qaqh_gpui_session::store::SessionStore) -> (bool, bool) {
    (store.code_panel.is_open(), store.github.drawer_open)
}

fn toggle_overview(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let Some(current) = daemon.current.clone() else {
        return;
    };
    if current.read(cx).code_panel.is_open() {
        current.update(cx, |store, cx| {
            qaqh_gpui_session::code_panel::close(store, cx);
        });
    } else {
        daemon.inspector_open = false;
        current.update(cx, |store, cx| {
            qaqh_gpui_session::code_panel::open_tab(
                store,
                qaqh_gpui_session::code_panel::DrawerTab::Git,
                cx,
            );
        });
    }
    cx.notify();
}

fn toggle_github(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let Some(current) = daemon.current.clone() else {
        return;
    };
    if !current.read(cx).github.drawer_open {
        daemon.inspector_open = false;
    }
    current.update(cx, |store, cx| {
        qaqh_gpui_session::github::drawer::toggle(store, cx);
    });
    cx.notify();
}

fn brand_crumb(sub: Option<&'static str>, t: &Palette) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            Icon::new(IconName::Sparkles)
                .with_size(Size::XSmall)
                .text_color(t.text),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child("QAQHarness"),
        )
        .children(sub.map(|name| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().text_xs().text_color(t.faint).child("/"))
                .child(div().text_xs().text_color(t.dim).child(name))
        }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{Render, TestAppContext, px};
    use qaqh_gpui_kit::theme::ActiveTheme as _;
    use qaqh_protocol::{ActivityState, MemberBackend, SessionId};

    use super::*;

    struct ChromeHarness;

    impl Render for ChromeHarness {
        fn render(
            &mut self,
            window: &mut gpui_kit::Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            let t = *cx.colors();
            let row = qaqh_gpui_session::store::SessionRow {
                id: SessionId::new("ses_a11y_row").expect("sid"),
                title: "无障碍会话".into(),
                created_at_ms: 1,
                updated_at_ms: 2,
                activity: ActivityState::Idle,
                workspace_id: None,
                cwd: None,
                archived: false,
                handoff_from: None,
                backend: MemberBackend::NativeSession,
                roster: None,
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .p_2()
                .child(crate::views::sidebar_row(
                    &row,
                    "无障碍会话",
                    None,
                    qaqh_gpui_session::handoff::HandoffAnchors::default(),
                    true,
                    None,
                    &t,
                    false,
                    |_, _, _| {},
                    |_, _, _| {},
                ))
                .child(caption_cluster(window, &t))
        }
    }

    fn caption_cluster(window: &gpui_kit::Window, t: &Palette) -> gpui_kit::AnyElement {
        #[cfg(target_os = "windows")]
        {
            let _ = window;
            let bar = TitleBar::new()
                .h(px(42.))
                .overflow_hidden()
                .bg(gpui_kit::transparent_black())
                .border_b_0()
                .child(div().flex_1().min_w_0());
            compose_windows_bar(bar, false, t).into_any_element()
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (window, t);
            div().into_any_element()
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn restore_or_maximize_cmd_toggles_state() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_NORMAL};
        assert_eq!(restore_or_maximize_cmd(false), SW_MAXIMIZE);
        assert_eq!(restore_or_maximize_cmd(true), SW_NORMAL);
    }

    #[gpui_kit::test]
    fn sidebar_row_and_window_caption_are_named(cx: &mut TestAppContext) {
        cx.update(|cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);
        });
        let (_root, cx) = cx.add_window_view(|_window, _cx| ChromeHarness);
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.render_frame(cx);
            let raw = window.debug_a11y_tree_json().expect("debug a11y tree");
            let tree: serde_json::Value = serde_json::from_str(&raw).expect("a11y json");
            let nodes = tree["nodes"].as_object().expect("nodes");
            let row = nodes.values().find(|node| {
                node["aria"]["role"] == "ListItem" && node["aria"]["label"] == "无障碍会话"
            });
            assert!(row.is_some(), "sidebar row missing from a11y tree: {tree}");
            assert_eq!(row.unwrap()["aria"]["selected"], true);
            let hit = window.find_by_label("无障碍会话");
            assert!(hit.visible());
            assert!(hit.bounds().size.width > px(0.));
            assert!(hit.bounds().size.height > px(0.));

            #[cfg(target_os = "windows")]
            {
                let bar_bounds = window.find("title-bar").bounds();
                assert!(bar_bounds.size.width > px(0.), "title-bar zero width");
                for label in ["最小化", "最大化", "关闭"] {
                    let node = nodes.values().find(|node| {
                        node["aria"]["role"] == "Button" && node["aria"]["label"] == label
                    });
                    let node = node.unwrap_or_else(|| panic!("missing caption {label}: {tree}"));
                    let actions = node["aria"]["on_action"]
                        .as_array()
                        .unwrap_or_else(|| panic!("{label} has no actions: {node}"));
                    assert!(
                        actions.iter().any(|action| action == "Click"),
                        "{label} is not UIA-invokable: {node}"
                    );
                    let button = window.find_by_label(label);
                    assert!(button.visible(), "{label} not visible");
                    assert!(button.bounds().size.width > px(0.), "{label} zero width");
                    assert!(button.bounds().size.height > px(0.), "{label} zero height");
                    assert!(
                        bar_bounds.right() <= button.bounds().left(),
                        "{label} overlaps TitleBar drag region: bar={bar_bounds:?} btn={:?}",
                        button.bounds()
                    );
                }
            }
        });
    }
}
