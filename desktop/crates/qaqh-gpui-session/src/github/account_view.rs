//! 账号级 GitHub 工作台渲染层（`ADR-0104`）：
//! 零工作区可登录、筛选登录者仓库、纯远端预览（Actions/PRs/Issues/Releases）、
//! 底部克隆确认条与 MD3E 授权卡片。严守 `DESIGN-LAW.md` Token 与 icon-first 规则。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Div, Entity, FontWeight, Hsla, SharedString, Window, div, px,
};
use qaqh_github::types::{
    IssueSummary, PullListItem, PullState, ReleaseDetail, RepoListAffiliation, RepoListItem,
    RunConclusion, RunStatus, WorkflowRunSummary,
};
use qaqh_gpui_kit::consent::{
    ConsentAction, ConsentBadge, ConsentTone, connected_pill_group, consent_badge_view,
    consent_sheet,
};
use qaqh_gpui_kit::fonts::mono_font_family;
use qaqh_gpui_kit::kit::{RADIUS_CARD, RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{
    GitAuthGrantMode, GitAuthGrantScope, WorkspaceCloneState, WorkspaceCloneView, WorkspaceEntry,
};

use super::account::{CloneDraft, GitHubAccountStore, PendingCloneChallenge, matching_workspace};
use super::card::spin_icon;
use super::repo_data::GitHubWorkbenchTab;
use super::repo_tabs::icon_action;
use super::runner::GhAuthStatus;

/// 壳层回调：将克隆、目录选择、授权回复与打开工作区路由回 `DaemonStore`。
pub struct AccountPageHooks {
    pub on_request_clone: Rc<dyn Fn(RepoListItem, &mut Window, &mut App)>,
    pub on_browse_clone_dir: Rc<dyn Fn(RepoListItem, &mut Window, &mut App)>,
    pub on_confirm_clone: Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>,
    pub on_cancel_clone_draft: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_resolve_challenge: Rc<dyn Fn(Option<GitAuthGrantMode>, bool, &mut Window, &mut App)>,
    pub on_cancel_running_clone: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_open_workspace: Rc<dyn Fn(WorkspaceEntry, &mut Window, &mut App)>,
}

pub fn render_account_page(
    account: &Entity<GitHubAccountStore>,
    workspaces: &[WorkspaceEntry],
    hooks: AccountPageHooks,
    t: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    account.update(cx, |store, cx| {
        store.ensure_search_input(window, cx);
        store.sync_search_query(cx);
    });
    let state = account.read(cx);
    if !state.is_ready() {
        return render_login_stage(account, state, t, cx);
    }

    let login = state.login_label().map(ToOwned::to_owned);
    let affiliation = state.affiliation;
    let loading = state.repos_loading;
    let fault = state.repos_fault.clone();
    let notice = state.notice.clone();
    let search_input = state.search_input.clone();
    let filtered: Vec<RepoListItem> = state.filtered_repos().into_iter().cloned().collect();
    let selected_slug = state.selected_remote.as_ref().map(|r| r.slug.clone());
    let selected_remote = state.selected_remote.clone();
    let remote_tab = state.remote_tab;
    let remote_loading = state.remote_loading;
    let remote_fault = state.remote_fault.clone();
    let remote_runs = state.remote_runs.clone();
    let remote_pulls = state.remote_pulls.clone();
    let remote_issues = state.remote_issues.clone();
    let remote_releases = state.remote_releases.clone();
    let active_clones = state.active_clones.clone();
    let clone_draft = state.clone_draft.clone();
    let clone_challenge = state.clone_challenge.clone();

    let header = render_account_bar(account, login.as_deref(), affiliation, loading, t, cx);
    let clones_strip = render_active_clones(&active_clones, &hooks, t);

    let list_pane = render_repo_list(
        account,
        search_input,
        &filtered,
        selected_slug.as_ref().map(|s| s.name_with_owner()),
        workspaces,
        &hooks,
        loading,
        fault.as_deref(),
        t,
        cx,
    );
    let detail_pane = render_remote_detail(
        account,
        selected_remote.as_ref(),
        workspaces,
        remote_tab,
        remote_loading,
        remote_fault.as_deref(),
        &remote_runs,
        &remote_pulls,
        &remote_issues,
        &remote_releases,
        &hooks,
        t,
        cx,
    );

    let bottom_dock = if let Some(pending) = clone_challenge {
        Some(render_consent_dock(pending, &hooks, t))
    } else {
        clone_draft.map(|draft| render_clone_draft_dock(draft, &hooks, t))
    };

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .children(notice.map(|msg| {
            div()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(t.border_subtle)
                .bg(t.surface_subtle)
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(msg))
        }))
        .children(clones_strip)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(list_pane)
                .child(detail_pane),
        )
        .children(bottom_dock.map(|dock| div().p_3().border_t_1().border_color(t.border_subtle).child(dock)))
        .into_any_element()
}

fn render_login_stage(
    account: &Entity<GitHubAccountStore>,
    state: &GitHubAccountStore,
    t: &Palette,
    _cx: &mut App,
) -> AnyElement {
    let acc_login = account.clone();
    let acc_recheck = account.clone();
    let acc_cancel = account.clone();

    let body = if let Some(dev) = &state.device_login {
        let code = dev.user_code.clone();
        let code_copy = code.clone();
        let uri = dev.verification_uri.clone();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(spin_icon(SharedString::from("gh-acc-dev-spin"), t.accent, true))
                    .child(
                        div()
                            .font_family(mono_font_family())
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.text)
                            .child(SharedString::from(code)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child("在已打开的 GitHub 授权页输入上述验证码完成登录。"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon_action(
                        "gh-acc-copy-code",
                        IconName::Copy,
                        "复制验证码",
                        t.accent,
                        t,
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code_copy.clone()));
                        },
                    ))
                    .child(icon_action(
                        "gh-acc-open-uri",
                        IconName::ExternalLink,
                        "打开 GitHub 授权页",
                        t.accent,
                        t,
                        move |_, _, cx| cx.open_url(&uri),
                    ))
                    .child(icon_action(
                        "gh-acc-cancel-login",
                        IconName::X,
                        "取消登录",
                        t.dim,
                        t,
                        move |_, _, cx| {
                            acc_cancel.update(cx, |s, cx| s.cancel_device_login(cx));
                        },
                    )),
            )
            .into_any_element()
    } else {
        let subtitle = match state.auth_status.as_ref() {
            Some(GhAuthStatus::Unavailable(reason)) => reason.clone(),
            None => "正在检查 ~/.qaqh/github 凭据…".to_owned(),
            _ if state.device_login_starting => "正在申请 GitHub 设备码…".to_owned(),
            _ if state.device_login_error.is_some() => {
                format!("登录失败：{}", state.device_login_error.as_deref().unwrap_or(""))
            }
            _ => "无需先添加工作区：登录后即可浏览名下仓库，并一键 Clone 成为工作区。".to_owned(),
        };
        let has_err = state.device_login_error.is_some()
            || matches!(state.auth_status.as_ref(), Some(GhAuthStatus::Unavailable(_)));
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(if has_err { t.bad } else { t.dim })
                    .child(SharedString::from(subtitle)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("gh-acc-start-login")
                            .px_4()
                            .py_2()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(t.accent)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.on_accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.accent_hover))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .on_click(move |_, _, cx| {
                                acc_login.update(cx, |s, cx| s.start_device_login(cx));
                            })
                            .child(Icon::new(IconName::KeyRound).with_size(Size::XSmall).text_color(t.on_accent))
                            .child("登录 GitHub"),
                    )
                    .child(icon_action(
                        "gh-acc-recheck",
                        IconName::RefreshCw,
                        "重新读取本地凭据",
                        t.dim,
                        t,
                        move |_, _, cx| {
                            acc_recheck.update(cx, |s, cx| s.check_auth(true, cx));
                        },
                    )),
            )
            .into_any_element()
    };

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .child(
            div()
                .w_full()
                .max_w(px(420.))
                .p_6()
                .rounded(px(RADIUS_CARD))
                .bg(t.card)
                .border_1()
                .border_color(t.border_subtle)
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(
                    Icon::new(IconName::Github)
                        .with_size(Size::Medium)
                        .text_color(t.text),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text)
                        .child("我的 GitHub"),
                )
                .child(body),
        )
        .into_any_element()
}

fn render_account_bar(
    account: &Entity<GitHubAccountStore>,
    login: Option<&str>,
    active_aff: RepoListAffiliation,
    loading: bool,
    t: &Palette,
    _cx: &mut App,
) -> Div {
    let acc_refresh = account.clone();
    let acc_logout = account.clone();
    let affs = [
        RepoListAffiliation::All,
        RepoListAffiliation::Owner,
        RepoListAffiliation::Collaborator,
        RepoListAffiliation::OrganizationMember,
    ];
    div()
        .h(px(36.))
        .px_3()
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::UserRound)
                                .with_size(Size::XSmall)
                                .text_color(t.ok),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .child(SharedString::from(
                                    login.map(|u| format!("@{u}")).unwrap_or_else(|| "已登录".into()),
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .children(affs.into_iter().map(|aff| {
                            let active = active_aff == aff;
                            let acc = account.clone();
                            div()
                                .id(SharedString::from(format!("gh-aff-{}", aff.as_query_str())))
                                .px_2()
                                .py_0p5()
                                .rounded(px(RADIUS_CHIP))
                                .text_xs()
                                .cursor_pointer()
                                .when(active, |el| el.bg(t.accent_soft).text_color(t.accent))
                                .when(!active, |el| {
                                    el.text_color(t.dim).hover(|s| s.bg(t.hover).text_color(t.text))
                                })
                                .on_click(move |_, _, cx| {
                                    acc.update(cx, |s, cx| s.set_affiliation(aff, cx));
                                })
                                .child(aff.label())
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(if loading {
                    spin_icon(SharedString::from("gh-acc-repo-spin"), t.accent, true)
                } else {
                    icon_action(
                        "gh-acc-refresh-repos",
                        IconName::RefreshCw,
                        "刷新仓库列表",
                        t.dim,
                        t,
                        move |_, _, cx| {
                            acc_refresh.update(cx, |s, cx| s.refresh_repos(cx));
                        },
                    )
                })
                .child(icon_action(
                    "gh-acc-logout",
                    IconName::KeyRound,
                    "退出 GitHub 登录",
                    t.faint,
                    t,
                    move |_, _, cx| {
                        acc_logout.update(cx, |s, cx| s.logout(cx));
                    },
                )),
        )
}

fn render_active_clones(
    clones: &[WorkspaceCloneView],
    hooks: &AccountPageHooks,
    t: &Palette,
) -> Option<Div> {
    let visible: Vec<&WorkspaceCloneView> = clones
        .iter()
        .filter(|c| {
            !matches!(
                c.state,
                WorkspaceCloneState::Succeeded { .. } | WorkspaceCloneState::Cancelled
            )
        })
        .collect();
    if visible.is_empty() {
        return None;
    }
    let mut wrap = div()
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(soft(t.accent, 0.06))
        .flex()
        .flex_col();
    for clone in visible {
        let cid = clone.clone_id.clone();
        let on_cancel = Rc::clone(&hooks.on_cancel_running_clone);
        let (label, color, can_cancel) = match &clone.state {
            WorkspaceCloneState::Starting => ("正在准备克隆…".to_owned(), t.accent, true),
            WorkspaceCloneState::Receiving { percent, stage } => (
                match percent {
                    Some(p) => format!("{stage} {p}%"),
                    None => stage.clone(),
                },
                t.accent,
                true,
            ),
            WorkspaceCloneState::Registering => ("正在注册工作区…".to_owned(), t.ok, false),
            WorkspaceCloneState::Failed { message, .. } => (format!("克隆失败：{message}"), t.bad, false),
            WorkspaceCloneState::Succeeded { .. } | WorkspaceCloneState::Cancelled => continue,
        };
        wrap = wrap.child(
            div()
                .px_3()
                .py_1p5()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(can_cancel.then(|| {
                            spin_icon(
                                SharedString::from(format!("gh-clone-spin-{}", clone.clone_id)),
                                color,
                                true,
                            )
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(color)
                                .child(SharedString::from(format!("{} · {label}", clone.target_dir))),
                        ),
                )
                .children(can_cancel.then(|| {
                    icon_action(
                        SharedString::from(format!("gh-clone-cancel-{}", clone.clone_id)),
                        IconName::CircleStop,
                        "取消克隆",
                        t.bad,
                        t,
                        move |_, window, cx| on_cancel(cid.clone(), window, cx),
                    )
                })),
        );
    }
    Some(wrap)
}

#[allow(clippy::too_many_arguments)]
fn render_repo_list(
    account: &Entity<GitHubAccountStore>,
    search_input: Option<Entity<gpui_kit::component::input::InputState>>,
    repos: &[RepoListItem],
    selected_slug: Option<String>,
    workspaces: &[WorkspaceEntry],
    hooks: &AccountPageHooks,
    loading: bool,
    fault: Option<&str>,
    t: &Palette,
    _cx: &mut App,
) -> AnyElement {
    let mut list = div()
        .id("gh-acc-repo-list")
        .flex_1()
        .min_h_0()
        .p_1p5()
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll();

    if let Some(err) = fault {
        list = list.child(
            div()
                .p_3()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载仓库失败：{err}"))),
        );
    } else if loading && repos.is_empty() {
        list = list.child(
            div()
                .p_3()
                .text_xs()
                .text_color(t.dim)
                .child("正在拉取仓库列表…"),
        );
    } else if repos.is_empty() {
        list = list.child(
            div()
                .p_3()
                .text_xs()
                .text_color(t.dim)
                .child("没有匹配的仓库"),
        );
    } else {
        for repo in repos {
            let full = repo.slug.name_with_owner();
            let active = selected_slug.as_deref() == Some(full.as_str());
            let matched = matching_workspace(workspaces, repo.slug.repo()).cloned();
            let acc = account.clone();
            let repo_select = repo.clone();
            let repo_clone = repo.clone();
            let on_clone = Rc::clone(&hooks.on_request_clone);
            let on_open = Rc::clone(&hooks.on_open_workspace);

            let trailing = if let Some(ws) = matched {
                icon_action(
                    SharedString::from(format!("gh-repo-open-{full}")),
                    IconName::FolderOpen,
                    "打开已有本地工作区",
                    t.ok,
                    t,
                    move |_, window, cx| {
                        cx.stop_propagation();
                        on_open(ws.clone(), window, cx);
                    },
                )
            } else {
                icon_action(
                    SharedString::from(format!("gh-repo-clone-{full}")),
                    IconName::GitBranch,
                    "Clone 并设为工作区",
                    t.accent,
                    t,
                    move |_, window, cx| {
                        cx.stop_propagation();
                        on_clone(repo_clone.clone(), window, cx);
                    },
                )
            };

            let mut meta = Vec::new();
            if let Some(lang) = &repo.language {
                meta.push(lang.clone());
            }
            if repo.stargazers_count > 0 {
                meta.push(format!("★ {}", repo.stargazers_count));
            }
            if repo.archived {
                meta.push("归档".into());
            } else if repo.fork {
                meta.push("Fork".into());
            }

            list = list.child(
                div()
                    .id(SharedString::from(format!("gh-repo-row-{full}")))
                    .px_2p5()
                    .py_2()
                    .rounded(px(RADIUS_CONTROL))
                    .cursor_pointer()
                    .when(active, |el| el.bg(t.accent_soft))
                    .when(!active, |el| el.hover(|s| s.bg(t.hover)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(move |_, _, cx| {
                        acc.update(cx, |s, cx| s.select_remote_repo(repo_select.clone(), cx));
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .children(repo.private.then(|| {
                                        Icon::new(IconName::Shield)
                                            .with_size(Size::XSmall)
                                            .text_color(t.warn)
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.text)
                                            .child(SharedString::from(full)),
                                    ),
                            )
                            .when(!repo.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(t.dim)
                                        .child(SharedString::from(repo.description.clone())),
                                )
                            })
                            .when(!meta.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(t.faint)
                                        .child(SharedString::from(meta.join(" · "))),
                                )
                            }),
                    )
                    .child(trailing),
            );
        }
    }

    div()
        .w(px(320.))
        .flex_shrink_0()
        .min_h_0()
        .border_r_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .overflow_hidden()
        .children(search_input.map(|input| {
            div()
                .p_2()
                .border_b_1()
                .border_color(t.border_subtle)
                .child(Input::new(&input).small())
        }))
        .child(list)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_remote_detail(
    account: &Entity<GitHubAccountStore>,
    selected: Option<&RepoListItem>,
    workspaces: &[WorkspaceEntry],
    active_tab: GitHubWorkbenchTab,
    loading: bool,
    fault: Option<&str>,
    runs: &[WorkflowRunSummary],
    pulls: &[PullListItem],
    issues: &[IssueSummary],
    releases: &[ReleaseDetail],
    hooks: &AccountPageHooks,
    t: &Palette,
    _cx: &mut App,
) -> AnyElement {
    let Some(repo) = selected else {
        return div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_6()
            .child(
                Icon::new(IconName::Github)
                    .with_size(Size::Medium)
                    .text_color(t.faint),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child("从左侧选择一个仓库直接浏览 Actions / PRs / Issues / Releases，或点击克隆成为工作区。"),
            )
            .into_any_element();
    };

    let full = repo.slug.name_with_owner();
    let html_url = repo.html_url.clone();
    let matched = matching_workspace(workspaces, repo.slug.repo()).cloned();
    let repo_clone = repo.clone();
    let on_clone = Rc::clone(&hooks.on_request_clone);
    let on_open = Rc::clone(&hooks.on_open_workspace);
    let acc_refresh = account.clone();

    let primary_btn = if let Some(ws) = matched {
        div()
            .id("gh-remote-open-ws")
            .px_2p5()
            .py_1()
            .rounded(px(RADIUS_CHIP))
            .bg(soft(t.ok, 0.14))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.ok)
            .cursor_pointer()
            .hover(|s| s.bg(t.hover))
            .flex()
            .items_center()
            .gap_1()
            .on_click(move |_, window, cx| on_open(ws.clone(), window, cx))
            .child(Icon::new(IconName::FolderOpen).with_size(Size::XSmall).text_color(t.ok))
            .child("打开工作区")
            .into_any_element()
    } else {
        div()
            .id("gh-remote-clone-ws")
            .px_2p5()
            .py_1()
            .rounded(px(RADIUS_CHIP))
            .bg(t.accent)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.on_accent)
            .cursor_pointer()
            .hover(|s| s.bg(t.accent_hover))
            .flex()
            .items_center()
            .gap_1()
            .on_click(move |_, window, cx| on_clone(repo_clone.clone(), window, cx))
            .child(Icon::new(IconName::GitBranch).with_size(Size::XSmall).text_color(t.on_accent))
            .child("Clone 并创建会话")
            .into_any_element()
    };

    let tab_bar = div()
        .h(px(34.))
        .px_3()
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(GitHubWorkbenchTab::ALL.into_iter().map(|tab| {
                    let active = active_tab == tab;
                    let acc = account.clone();
                    div()
                        .id(SharedString::from(format!("gh-remote-tab-{}", tab.label())))
                        .px_2p5()
                        .py_1()
                        .rounded(px(RADIUS_CHIP))
                        .text_xs()
                        .cursor_pointer()
                        .when(active, |el| el.bg(t.accent_soft).text_color(t.accent))
                        .when(!active, |el| {
                            el.text_color(t.dim).hover(|s| s.bg(t.hover).text_color(t.text))
                        })
                        .on_click(move |_, _, cx| {
                            acc.update(cx, |s, cx| s.set_remote_tab(tab, cx));
                        })
                        .child(tab.label())
                })),
        )
        .child(if loading {
            spin_icon(SharedString::from("gh-remote-tab-spin"), t.accent, true)
        } else {
            icon_action(
                "gh-remote-tab-refresh",
                IconName::RefreshCw,
                "刷新当前页签",
                t.dim,
                t,
                move |_, _, cx| {
                    acc_refresh.update(cx, |s, cx| s.refresh_remote_tab(cx));
                },
            )
        });

    let mut content = div()
        .id("gh-remote-content")
        .flex_1()
        .min_h_0()
        .p_3()
        .flex()
        .flex_col()
        .gap_1p5()
        .overflow_y_scroll();

    if let Some(err) = fault {
        content = content.child(
            div()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("读取失败：{err}"))),
        );
    } else if loading {
        content = content.child(div().text_xs().text_color(t.dim).child("正在加载…"));
    } else {
        match active_tab {
            GitHubWorkbenchTab::Actions if runs.is_empty() => {
                content = content.child(div().text_xs().text_color(t.dim).child("暂无 Actions 运行记录"));
            }
            GitHubWorkbenchTab::Actions => {
                for r in runs {
                    let url = r.html_url.clone();
                    let color = match (r.status, r.conclusion) {
                        (RunStatus::Queued | RunStatus::InProgress | RunStatus::Waiting, _) => t.warn,
                        (_, Some(RunConclusion::Success)) => t.ok,
                        (_, Some(RunConclusion::Failure | RunConclusion::TimedOut)) => t.bad,
                        _ => t.dim,
                    };
                    content = content.child(simple_remote_row(
                        format!("gh-r-run-{}", r.id),
                        r.display_title.clone(),
                        format!(
                            "{} · {}",
                            r.workflow_name,
                            r.head_branch.as_deref().unwrap_or("-")
                        ),
                        color,
                        url,
                        t,
                    ));
                }
            }
            GitHubWorkbenchTab::Pulls if pulls.is_empty() => {
                content = content.child(div().text_xs().text_color(t.dim).child("暂无 Open PR"));
            }
            GitHubWorkbenchTab::Pulls => {
                for p in pulls {
                    let color = match p.state {
                        PullState::Merged => t.syn_keyword,
                        PullState::Closed => t.bad,
                        PullState::Draft => t.dim,
                        PullState::Open => t.ok,
                    };
                    content = content.child(simple_remote_row(
                        format!("gh-r-pr-{}", p.number),
                        format!("#{} {}", p.number, p.title),
                        format!("{} → {} · @{}", p.head_ref, p.base_ref, p.author),
                        color,
                        p.html_url.clone(),
                        t,
                    ));
                }
            }
            GitHubWorkbenchTab::Issues if issues.is_empty() => {
                content = content.child(div().text_xs().text_color(t.dim).child("暂无 Open Issue"));
            }
            GitHubWorkbenchTab::Issues => {
                for i in issues {
                    content = content.child(simple_remote_row(
                        format!("gh-r-issue-{}", i.number),
                        format!("#{} {}", i.number, i.title),
                        format!("@{} · {} 评论", i.author, i.comments_count),
                        t.ok,
                        i.html_url.clone(),
                        t,
                    ));
                }
            }
            GitHubWorkbenchTab::Releases if releases.is_empty() => {
                content = content.child(div().text_xs().text_color(t.dim).child("暂无 Release"));
            }
            GitHubWorkbenchTab::Releases => {
                for rel in releases {
                    content = content.child(simple_remote_row(
                        format!("gh-r-rel-{}", rel.id),
                        rel.name.clone().unwrap_or_else(|| rel.tag_name.clone()),
                        format!("{} · {} 个资产", rel.tag_name, rel.assets.len()),
                        if rel.is_prerelease { t.warn } else { t.accent },
                        rel.html_url.clone(),
                        t,
                    ));
                }
            }
        }
    }

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .px_3()
                .py_2p5()
                .border_b_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text)
                                .truncate()
                                .child(SharedString::from(full)),
                        )
                        .when_some(repo.default_branch.clone(), |el, branch| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(t.faint)
                                    .child(SharedString::from(format!("默认分支：{branch}"))),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(primary_btn)
                        .child(icon_action(
                            "gh-remote-open-browser",
                            IconName::ExternalLink,
                            "在浏览器中打开仓库",
                            t.dim,
                            t,
                            move |_, _, cx| cx.open_url(&html_url),
                        )),
                ),
        )
        .child(tab_bar)
        .child(content)
        .into_any_element()
}

fn simple_remote_row(
    id: String,
    title: String,
    meta: String,
    dot_color: Hsla,
    url: String,
    t: &Palette,
) -> AnyElement {
    let open_id = format!("open-{id}");
    div()
        .id(SharedString::from(id))
        .px_2p5()
        .py_2()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .hover(|s| s.bg(t.hover))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(dot_color))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .child(SharedString::from(title)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(t.faint)
                                .child(SharedString::from(meta)),
                        ),
                ),
        )
        .child(icon_action(
            SharedString::from(open_id),
            IconName::ExternalLink,
            "在浏览器中打开",
            t.faint,
            t,
            move |_, _, cx| cx.open_url(&url),
        ))
        .into_any_element()
}

fn render_clone_draft_dock(
    draft: CloneDraft,
    hooks: &AccountPageHooks,
    t: &Palette,
) -> AnyElement {
    let repo_for_browse = draft.repo.clone();
    let on_browse = Rc::clone(&hooks.on_browse_clone_dir);
    let on_confirm = Rc::clone(&hooks.on_confirm_clone);
    let on_cancel = Rc::clone(&hooks.on_cancel_clone_draft);
    let input_opt = draft.target_input.clone();
    let fallback_target = draft.target_dir.clone();
    let shallow = draft.shallow;

    consent_sheet(t, Some(t.accent))
        .p_3()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::GitBranch)
                                .with_size(Size::XSmall)
                                .text_color(t.accent),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(SharedString::from(format!(
                                    "克隆 {} 并创建工作区与会话",
                                    draft.repo.slug.name_with_owner()
                                ))),
                        ),
                )
                .child(icon_action(
                    "gh-clone-draft-close",
                    IconName::X,
                    "取消",
                    t.dim,
                    t,
                    move |_, window, cx| on_cancel(window, cx),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(input_opt.clone().map(|input| {
                    div().flex_1().min_w_0().child(Input::new(&input).small())
                }))
                .child(icon_action(
                    "gh-clone-draft-browse",
                    IconName::FolderOpen,
                    "选择父目录（将记住上次选择）",
                    t.dim,
                    t,
                    move |_, window, cx| on_browse(repo_for_browse.clone(), window, cx),
                ))
                .child(
                    div()
                        .id("gh-clone-draft-confirm")
                        .px_3()
                        .py_1p5()
                        .rounded(px(RADIUS_CHIP))
                        .bg(t.accent)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.on_accent)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.accent_hover))
                        .on_click(move |_, window, cx| {
                            let target = input_opt
                                .as_ref()
                                .map(|i| i.read(cx).value().trim().to_string())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| fallback_target.clone());
                            let depth = if shallow { Some(1) } else { None };
                            on_confirm(target, depth, window, cx);
                        })
                        .child("开始克隆"),
                ),
        )
        .into_any_element()
}

fn render_consent_dock(
    pending: PendingCloneChallenge,
    hooks: &AccountPageHooks,
    t: &Palette,
) -> AnyElement {
    let ch = &pending.challenge;
    let host = ch.host.clone();
    let repo_slug = ch.repo_slug.clone();
    let on_once = Rc::clone(&hooks.on_resolve_challenge);
    let on_repo = Rc::clone(&hooks.on_resolve_challenge);
    let on_host = Rc::clone(&hooks.on_resolve_challenge);
    let on_deny = Rc::clone(&hooks.on_resolve_challenge);
    let on_cancel = Rc::clone(&hooks.on_resolve_challenge);

    let mut actions = vec![ConsentAction {
        id: "gh-clone-consent-once".into(),
        label: "仅这次允许".into(),
        icon: Some(IconName::Check),
        tone: ConsentTone::Primary,
        disabled: false,
        tooltip: Some("仅本次克隆使用该凭据，不写入 grants.json".into()),
        on_click: Box::new(move |_, window, cx| {
            on_once(Some(GitAuthGrantMode::AllowOnce), false, window, cx);
        }),
    }];
    if let Some(slug) = repo_slug.clone() {
        let h = host.clone();
        actions.push(ConsentAction {
            id: "gh-clone-consent-repo".into(),
            label: "始终允许此仓库".into(),
            icon: None,
            tone: ConsentTone::Tonal,
            disabled: false,
            tooltip: None,
            on_click: Box::new(move |_, window, cx| {
                on_repo(
                    Some(GitAuthGrantMode::AllowAndRemember {
                        scope: GitAuthGrantScope::Repo {
                            host: h.clone(),
                            slug: slug.clone(),
                        },
                    }),
                    false,
                    window,
                    cx,
                );
            }),
        });
    }
    let h_all = host.clone();
    actions.push(ConsentAction {
        id: "gh-clone-consent-host".into(),
        label: SharedString::from(format!("始终允许 {host}")),
        icon: None,
        tone: ConsentTone::Tonal,
        disabled: false,
        tooltip: None,
        on_click: Box::new(move |_, window, cx| {
            on_host(
                Some(GitAuthGrantMode::AllowAndRemember {
                    scope: GitAuthGrantScope::Host {
                        host: h_all.clone(),
                    },
                }),
                false,
                window,
                cx,
            );
        }),
    });
    actions.push(ConsentAction {
        id: "gh-clone-consent-deny".into(),
        label: "拒绝".into(),
        icon: None,
        tone: ConsentTone::Danger,
        disabled: false,
        tooltip: None,
        on_click: Box::new(move |_, window, cx| {
            on_deny(None, true, window, cx);
        }),
    });
    actions.push(ConsentAction {
        id: "gh-clone-consent-cancel".into(),
        label: "取消".into(),
        icon: None,
        tone: ConsentTone::Subtle,
        disabled: false,
        tooltip: None,
        on_click: Box::new(move |_, window, cx| {
            on_cancel(None, false, window, cx);
        }),
    });

    let title = format!("允许 Git 使用 {} 凭据{}", ch.provider, ch.action_label);
    let desc = if ch.denied_remembered {
        format!("此前已拒绝访问 {}，请重新确认是否仅本次放行。", ch.repo_slug.as_deref().unwrap_or(&ch.host))
    } else {
        format!(
            "目标：{} · 账号：{}",
            ch.repo_slug.as_deref().unwrap_or(&ch.host),
            ch.login.as_deref().unwrap_or("未登录")
        )
    };

    consent_sheet(t, Some(t.accent))
        .p_3()
        .gap_2p5()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .child(consent_badge_view(
                    ConsentBadge::Bridge {
                        left_icon: IconName::Github,
                        right_icon: IconName::GitBranch,
                        accent: t.accent,
                    },
                    true,
                    t,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(SharedString::from(title)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .child(SharedString::from(desc)),
                        ),
                ),
        )
        .child(connected_pill_group(actions, false, t))
        .into_any_element()
}
