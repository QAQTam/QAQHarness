//! Git ↔ Forge OAuth 连接授权卡片（MD3E 底部停靠，零全屏遮罩）：
//! - 后端 `grants.json` 为唯一权威源，本模块仅做 `GitxRequest::AuthGrants` 的薄投影；
//! - 三态决策：`仅这次允许`（回放 `AllowOnce`，不落盘）/ `始终允许`（回放 `AllowAndRemember` 或 `SetAuthGrant`）/ `拒绝`；
//! - 若授权卡由后端 `GitxResponse::AuthGrantRequired` 触发，授权后自动回放原 `Fetch`/`Pull`/`Push` 请求。

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, Window, div, px};
use qaqh_gpui_kit::consent::{
    ConsentAction, ConsentBadge, ConsentTone, connected_pill_group, consent_badge_view,
    consent_details_panel, consent_details_toggle, consent_sheet, consent_tag,
};
use qaqh_gpui_kit::kit::{CONSENT_WIDE_BREAKPOINT, RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{GitAuthGrantChallenge, GitAuthGrantMode, GitAuthGrantScope, GitAuthGrantView};

use crate::store::SessionStore;

/// 授权作用域：默认收窄到单仓库，用户可显式切为整个 host。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitGrantScope {
    Repo { host: String, slug: String },
    Host { host: String },
}

impl GitGrantScope {
    pub fn from_wire(scope: &GitAuthGrantScope) -> Self {
        match scope {
            GitAuthGrantScope::Repo { host, slug } => Self::Repo {
                host: host.clone(),
                slug: slug.clone(),
            },
            GitAuthGrantScope::Host { host } => Self::Host { host: host.clone() },
        }
    }

    pub fn to_wire(&self) -> GitAuthGrantScope {
        match self {
            Self::Repo { host, slug } => GitAuthGrantScope::Repo {
                host: host.clone(),
                slug: slug.clone(),
            },
            Self::Host { host } => GitAuthGrantScope::Host { host: host.clone() },
        }
    }

    pub fn matches(&self, host: &str, slug: Option<&str>) -> bool {
        let host_eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        match self {
            Self::Host { host: h } => host_eq(h, host),
            Self::Repo { host: h, slug: s } => {
                host_eq(h, host) && slug.is_some_and(|target| s.eq_ignore_ascii_case(target))
            }
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Repo { slug, .. } => format!("仅此仓库 ({slug})"),
            Self::Host { host } => format!("全部 {host}"),
        }
    }
}

/// 单条后端授权记录投影。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitGrantRecord {
    pub provider: String,
    pub host: String,
    pub scope: GitGrantScope,
    pub login: Option<String>,
    pub allow: bool,
    pub updated_at_ms: u64,
}

impl GitGrantRecord {
    pub fn from_wire(view: &GitAuthGrantView) -> Self {
        Self {
            provider: view.provider.clone(),
            host: view.host.clone(),
            scope: GitGrantScope::from_wire(&view.scope),
            login: view.login.clone(),
            allow: view.allow,
            updated_at_ms: view.updated_at_ms,
        }
    }
}

/// 查询当前仓库与远端 host 的有效授权状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitGrantLookup {
    Unknown,
    AllowedAlways(GitGrantScope),
    DeniedRemembered(GitGrantScope),
}

/// 待确认的 Git ↔ Forge 连接授权请求（直接对齐后端 `GitAuthGrantChallenge`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitConsentRequest {
    pub id: String,
    pub provider: String,
    pub host: String,
    pub repo_slug: Option<String>,
    pub login: Option<String>,
    pub action_label: String,
    pub scopes: Vec<String>,
    pub is_ssh_remote: bool,
    pub denied_remembered: bool,
    pub inline_in_git_tab: bool,
}

impl GitConsentRequest {
    pub fn for_github_repo(
        repo_slug: Option<String>,
        login: Option<String>,
        is_ssh_remote: bool,
        inline_in_git_tab: bool,
    ) -> Self {
        let slug_key = repo_slug.as_deref().unwrap_or("workspace");
        Self {
            id: format!("git-consent-github-{slug_key}"),
            provider: "GitHub".to_owned(),
            host: "github.com".to_owned(),
            repo_slug,
            login,
            action_label: "推送 / 拉取".to_owned(),
            scopes: vec!["repo".into(), "workflow".into()],
            is_ssh_remote,
            denied_remembered: false,
            inline_in_git_tab,
        }
    }

    pub fn from_challenge(challenge: GitAuthGrantChallenge, inline_in_git_tab: bool) -> Self {
        let slug_key = challenge.repo_slug.as_deref().unwrap_or("workspace");
        Self {
            id: format!("git-consent-{}-{slug_key}", challenge.host),
            provider: challenge.provider,
            host: challenge.host,
            repo_slug: challenge.repo_slug,
            login: challenge.login,
            action_label: challenge.action_label,
            scopes: challenge.scopes,
            is_ssh_remote: challenge.is_ssh_remote,
            denied_remembered: challenge.denied_remembered,
            inline_in_git_tab,
        }
    }

    pub fn scope_for(&self, whole_host: bool) -> GitGrantScope {
        if !whole_host && let Some(slug) = self.repo_slug.clone().filter(|s| !s.trim().is_empty()) {
            return GitGrantScope::Repo {
                host: self.host.clone(),
                slug,
            };
        }
        GitGrantScope::Host {
            host: self.host.clone(),
        }
    }
}

/// 后端 `AuthGrants` 的前端只读投影与当前弹出的授权卡片槽位。
#[derive(Default)]
pub struct GitGrantSlot {
    pub records: Vec<GitGrantRecord>,
    pub active: Option<GitConsentRequest>,
    pub scope_whole_host: bool,
    pub details_expanded: bool,
    pub last_notice: Option<String>,
    pub persist_error: Option<String>,
}

impl GitGrantSlot {
    pub fn sync_from_backend(&mut self, views: &[GitAuthGrantView]) {
        self.records = views.iter().map(GitGrantRecord::from_wire).collect();
        self.persist_error = None;
    }

    pub fn upsert_from_backend(&mut self, view: &GitAuthGrantView) {
        let rec = GitGrantRecord::from_wire(view);
        self.records.retain(|r| r.scope != rec.scope);
        self.records.push(rec);
    }

    pub fn remove_scope(&mut self, scope: &GitAuthGrantScope) {
        let target = GitGrantScope::from_wire(scope);
        self.records.retain(|r| r.scope != target);
    }

    pub fn lookup(&self, host: &str, slug: Option<&str>) -> GitGrantLookup {
        // 仓库级规则优先于 host 级规则。
        if let Some(record) = self
            .records
            .iter()
            .find(|r| matches!(&r.scope, GitGrantScope::Repo { .. }) && r.scope.matches(host, slug))
            .or_else(|| {
                self.records.iter().find(|r| {
                    matches!(&r.scope, GitGrantScope::Host { .. }) && r.scope.matches(host, slug)
                })
            })
        {
            return if record.allow {
                GitGrantLookup::AllowedAlways(record.scope.clone())
            } else {
                GitGrantLookup::DeniedRemembered(record.scope.clone())
            };
        }
        GitGrantLookup::Unknown
    }

    pub fn open_request(&mut self, req: GitConsentRequest) {
        self.scope_whole_host = req.repo_slug.is_none();
        self.details_expanded = false;
        self.active = Some(req);
    }

    pub fn open_challenge(&mut self, challenge: GitAuthGrantChallenge, inline_in_git_tab: bool) {
        self.open_request(GitConsentRequest::from_challenge(
            challenge,
            inline_in_git_tab,
        ));
    }

    pub fn dismiss(&mut self, notice: Option<String>) {
        self.active = None;
        if notice.is_some() {
            self.last_notice = notice;
        }
    }
}

fn provider_icon(provider: &str) -> IconName {
    if provider.eq_ignore_ascii_case("github") {
        IconName::Github
    } else {
        IconName::Globe
    }
}

pub(crate) fn render_card_with_records(
    req: &GitConsentRequest,
    records: &[GitGrantRecord],
    scope_whole_host: bool,
    expanded: bool,
    slot_width: f32,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    render_card_inner(
        req,
        records,
        scope_whole_host,
        expanded,
        slot_width,
        t,
        window,
        cx,
    )
}

/// 渲染 MD3E 底部停靠 Git ↔ Forge 连接授权卡（宽/窄自适应）。
pub(crate) fn render_card(
    req: &GitConsentRequest,
    scope_whole_host: bool,
    expanded: bool,
    slot_width: f32,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    render_card_inner(
        req,
        &[],
        scope_whole_host,
        expanded,
        slot_width,
        t,
        window,
        cx,
    )
}

fn render_card_inner(
    req: &GitConsentRequest,
    records: &[GitGrantRecord],
    scope_whole_host: bool,
    expanded: bool,
    slot_width: f32,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let wide = slot_width >= CONSENT_WIDE_BREAKPOINT;
    let stacked = !wide;
    let accent = if req.is_ssh_remote { t.warn } else { t.accent };
    let has_repo = req.repo_slug.is_some();
    let target_line = match (req.repo_slug.as_deref(), req.login.as_deref()) {
        (Some(slug), Some(login)) => format!(
            "{}/{} · @{login} · {}",
            req.host,
            slug,
            if req.is_ssh_remote { "SSH" } else { "HTTPS" }
        ),
        (Some(slug), None) => format!(
            "{}/{} · {}",
            req.host,
            slug,
            if req.is_ssh_remote { "SSH" } else { "HTTPS" }
        ),
        (None, Some(login)) => format!(
            "{} · @{login} · {}",
            req.host,
            if req.is_ssh_remote { "SSH" } else { "HTTPS" }
        ),
        (None, None) => format!(
            "{} · {}",
            req.host,
            if req.is_ssh_remote { "SSH" } else { "HTTPS" }
        ),
    };

    let scope_target = req.scope_for(scope_whole_host);
    let always_label = if scope_whole_host || !has_repo {
        format!("始终允许 {}", req.host)
    } else {
        "始终允许此仓库".to_owned()
    };

    let badge = ConsentBadge::Bridge {
        left_icon: provider_icon(&req.provider),
        right_icon: IconName::GitBranch,
        accent,
    };

    let title = format!("允许使用 {} OAuth 连接 Git 仓库吗？", req.provider);

    let toggle = consent_details_toggle(
        SharedString::from(format!("{}-details-toggle", req.id)),
        if expanded {
            "收起边界"
        } else {
            "权限边界"
        },
        expanded,
        t,
        cx.listener(|store, _, _, cx| {
            store.git_grants.details_expanded = !store.git_grants.details_expanded;
            cx.notify();
        }),
    );

    let scope_chip = has_repo.then(|| {
        let label = if scope_whole_host {
            format!("范围：全部 {}", req.host)
        } else {
            "范围：仅此仓库".to_owned()
        };
        div()
            .id(SharedString::from(format!("{}-scope-chip", req.id)))
            .role(gpui_kit::Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .h(px(22.))
            .px_2()
            .rounded_full()
            .bg(t.tonal)
            .border_1()
            .border_color(t.border_subtle)
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .text_size(px(10.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.tonal_fg)
            .hover(|s| s.bg(t.tonal_hover))
            .tooltip(|window, cx| {
                Tooltip::new("点击切换「始终允许」的作用域（单仓库 / 整个 host）").build(window, cx)
            })
            .on_click(cx.listener(|store, _, _, cx| {
                store.git_grants.scope_whole_host = !store.git_grants.scope_whole_host;
                cx.notify();
            }))
            .child(label)
    });

    let mut detail_rows: Vec<AnyElement> = vec![
        div()
            .text_xs()
            .text_color(t.text)
            .child(SharedString::from(format!(
                "作用对象：{}（仅用于 {}）",
                scope_target.label(),
                req.action_label
            )))
            .into_any_element(),
        div()
            .text_xs()
            .text_color(t.dim)
            .child("认证方式：仅对单次 Git 子进程注入临时 HTTPS 凭据助手，不写入 .git/config 或全局 ~/.gitconfig。")
            .into_any_element(),
        div()
            .text_xs()
            .text_color(t.dim)
            .child("不会修改：本地 git user.name / user.email 与 SSH 密钥配置。")
            .into_any_element(),
        div()
            .text_xs()
            .text_color(t.faint)
            .child(SharedString::from(format!(
                "Token 范围：{} · 授权由后端 ~/.qaqh/git/grants.json 统一管理。",
                if req.scopes.is_empty() {
                    "默认范围".to_owned()
                } else {
                    req.scopes.join(" · ")
                }
            )))
            .into_any_element(),
    ];
    if req.denied_remembered {
        detail_rows.insert(
            0,
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .bg(soft(t.bad, 0.12))
                .text_xs()
                .text_color(t.bad)
                .child("此前已记住拒绝此作用域；如需本次放行请点「仅这次允许」，或点「始终允许」覆盖。")
                .into_any_element(),
        );
    }
    if !records.is_empty() {
        let mut grants_list = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(t.border_subtle)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.dim)
                    .child("已记住授权（点击垃圾桶撤销）"),
            );
        for (idx, rec) in records.iter().enumerate() {
            let scope_for_revoke = rec.scope.to_wire();
            let state_text = if rec.allow { "允许" } else { "拒绝" };
            let state_color = if rec.allow { t.ok } else { t.bad };
            grants_list = grants_list.child(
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
                            .child(div().text_xs().text_color(state_color).child(state_text))
                            .child(div().truncate().text_xs().text_color(t.text).child(
                                SharedString::from(format!(
                                    "{} · {}",
                                    rec.provider,
                                    rec.scope.label()
                                )),
                            )),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("git-grant-revoke-{idx}")))
                            .role(gpui_kit::Role::Button)
                            .aria_label("撤销此授权记录")
                            .size(px(20.))
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.hover))
                            .tooltip(|w, cx| Tooltip::new("撤销此授权记录").build(w, cx))
                            .on_click(cx.listener(move |store, _, _, cx| {
                                store.git_sync.revoke_auth_grant(
                                    &store.session_id,
                                    scope_for_revoke.clone(),
                                    &store.requests,
                                );
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::Trash)
                                    .with_size(Size::XSmall)
                                    .text_color(t.bad),
                            ),
                    ),
            );
        }
        detail_rows.push(grants_list.into_any_element());
    }
    if req.is_ssh_remote {
        detail_rows.insert(
            0,
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .bg(soft(t.warn, 0.14))
                .text_xs()
                .text_color(t.warn)
                .child("检测到当前远端为 SSH 地址；OAuth Token 仅适用于 HTTPS 远端，授权后不会静默改写 remote URL。")
                .into_any_element(),
        );
    }

    let details_panel = consent_details_panel(
        SharedString::from(format!("{}-details-panel", req.id)),
        expanded,
        detail_rows,
        t,
        window,
        cx,
    );

    let on_once = cx.listener(|store, _, _, cx| {
        let replayed = store.git_sync.replay_pending(
            &store.session_id,
            GitAuthGrantMode::AllowOnce,
            &store.requests,
        );
        let notice = if replayed {
            "已仅本次允许并继续执行同步"
        } else {
            "已关闭授权提示（无挂起同步请求）"
        };
        store.git_grants.dismiss(Some(notice.to_owned()));
        cx.notify();
    });
    let scope_for_always = scope_target;
    let provider_for_always = req.provider.clone();
    let on_always = cx.listener(move |store, _, _, cx| {
        let wire_scope = scope_for_always.to_wire();
        let replayed = store.git_sync.replay_pending(
            &store.session_id,
            GitAuthGrantMode::AllowAndRemember {
                scope: wire_scope.clone(),
            },
            &store.requests,
        );
        if !replayed {
            store.git_sync.set_auth_grant(
                &store.session_id,
                wire_scope,
                provider_for_always.clone(),
                true,
                &store.requests,
            );
        }
        store.git_grants.dismiss(Some(format!(
            "已始终允许 {} · {}",
            provider_for_always,
            scope_for_always.label()
        )));
        cx.notify();
    });
    let on_deny = cx.listener(|store, _, _, cx| {
        store.git_sync.clear_pending_retry();
        store
            .git_grants
            .dismiss(Some("已拒绝本次 Git ↔ Forge 连接请求".to_owned()));
        cx.notify();
    });

    let actions = connected_pill_group(
        vec![
            ConsentAction {
                id: SharedString::from(format!("{}-allow-once", req.id)),
                label: "仅这次允许".into(),
                icon: Some(IconName::Check),
                tone: ConsentTone::Primary,
                disabled: false,
                tooltip: Some("仅本次操作使用该 OAuth 身份，不落盘".into()),
                on_click: Box::new(on_once),
            },
            ConsentAction {
                id: SharedString::from(format!("{}-allow-always", req.id)),
                label: SharedString::from(always_label),
                icon: Some(IconName::Shield),
                tone: ConsentTone::Tonal,
                disabled: false,
                tooltip: Some("持久化保存授权至 ~/.qaqh/git/grants.json，可随时撤销".into()),
                on_click: Box::new(on_always),
            },
            ConsentAction {
                id: SharedString::from(format!("{}-deny", req.id)),
                label: "拒绝".into(),
                icon: Some(IconName::X),
                tone: ConsentTone::Danger,
                disabled: false,
                tooltip: Some("保持本地 Git 与 OAuth 分离，不影响 GitHub 页面浏览".into()),
                on_click: Box::new(on_deny),
            },
        ],
        stacked,
        t,
    );

    let header = if wide {
        div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(consent_badge_view(badge, true, t))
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
                                    .gap_2()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text)
                                            .child(SharedString::from(title)),
                                    )
                                    .child(consent_tag("槽位预览", t.dim)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                    .text_xs()
                                    .text_color(t.dim)
                                    .child(SharedString::from(target_line)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(scope_chip)
                    .child(toggle),
            )
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap_1p5()
            .child(consent_badge_view(badge, false, t))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child(SharedString::from(title)),
            )
            .child(
                div()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(target_line)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(scope_chip)
                    .child(toggle),
            )
    };

    consent_sheet(t, req.is_ssh_remote.then_some(t.warn))
        .p_3()
        .gap_2p5()
        .child(header)
        .children(details_panel)
        .child(actions)
        .into_any_element()
}

/// Git 页签顶栏紧凑图标按钮：显示 Git ↔ GitHub OAuth 授权状态，点击打开/管理底部授权卡。
pub(crate) fn render_git_link_chip(
    store: &mut SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let auth_login = store.github.auth_status.as_ref().and_then(|st| match st {
        crate::github::GhAuthStatus::Ready { login, .. } => Some(login.clone()),
        _ => None,
    });
    let auth_ready = auth_login.is_some();
    let repo_slug = store
        .github
        .pulse
        .snapshot
        .as_ref()
        .map(|s| s.repo.name_with_owner.clone());
    let lookup = store.git_grants.lookup("github.com", repo_slug.as_deref());

    let (icon, color, tip) = match (&lookup, auth_ready) {
        (GitGrantLookup::AllowedAlways(scope), true) => (
            IconName::Link,
            t.ok,
            format!(
                "Git 已授权使用 GitHub OAuth（{}）· 点击查看或撤销",
                scope.label()
            ),
        ),
        (GitGrantLookup::DeniedRemembered(scope), _) => (
            IconName::Unlink,
            t.bad,
            format!(
                "Git 已拒绝绑定 GitHub OAuth（{}）· 点击重新授权",
                scope.label()
            ),
        ),
        (_, true) => (
            IconName::Github,
            t.dim,
            "GitHub OAuth 已登录 · 点击授权连接此 Git 仓库".to_owned(),
        ),
        (_, false) => (
            IconName::Unlink,
            t.faint,
            "GitHub OAuth 未登录 · 点击查看授权状态".to_owned(),
        ),
    };

    let slug_for_click = repo_slug;
    let login_for_click = auth_login.flatten();
    div()
        .id("git-oauth-link-btn")
        .role(gpui_kit::Role::Button)
        .aria_label(SharedString::from(tip.clone()))
        .size(px(24.))
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|el| el.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |store, _, _, cx| {
            if store.git_grants.active.is_some() {
                store.git_grants.active = None;
            } else {
                store
                    .git_sync
                    .refresh_auth_grants(&store.session_id, &store.requests);
                let has_records = !store.git_grants.records.is_empty();
                store
                    .git_grants
                    .open_request(GitConsentRequest::for_github_repo(
                        slug_for_click.clone(),
                        login_for_click.clone(),
                        false,
                        true,
                    ));
                if has_records {
                    store.git_grants.details_expanded = true;
                }
            }
            cx.notify();
        }))
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_scope_precedes_host_scope_in_backend_projection() {
        let mut slot = GitGrantSlot::default();
        assert_eq!(
            slot.lookup("github.com", Some("QAQTam/QAQHarness")),
            GitGrantLookup::Unknown
        );

        slot.sync_from_backend(&[
            GitAuthGrantView {
                provider: "GitHub".into(),
                host: "github.com".into(),
                scope: GitAuthGrantScope::Host {
                    host: "github.com".into(),
                },
                login: Some("QAQTam".into()),
                allow: true,
                updated_at_ms: 1,
            },
            GitAuthGrantView {
                provider: "GitHub".into(),
                host: "github.com".into(),
                scope: GitAuthGrantScope::Repo {
                    host: "github.com".into(),
                    slug: "corp/secret".into(),
                },
                login: Some("QAQTam".into()),
                allow: false,
                updated_at_ms: 2,
            },
        ]);

        assert!(matches!(
            slot.lookup("github.com", Some("corp/secret")),
            GitGrantLookup::DeniedRemembered(GitGrantScope::Repo { .. })
        ));
        assert!(matches!(
            slot.lookup("github.com", Some("QAQTam/QAQHarness")),
            GitGrantLookup::AllowedAlways(GitGrantScope::Host { .. })
        ));
    }

    #[test]
    fn open_challenge_preserves_ssh_and_denied_flags() {
        let mut slot = GitGrantSlot::default();
        slot.open_challenge(
            GitAuthGrantChallenge {
                provider: "GitHub".into(),
                host: "github.com".into(),
                repo_slug: Some("a/b".into()),
                login: Some("octocat".into()),
                action_label: "推送提交".into(),
                scopes: vec!["repo".into()],
                is_ssh_remote: true,
                denied_remembered: true,
            },
            true,
        );
        let req = slot.active.as_ref().expect("active");
        assert!(req.is_ssh_remote);
        assert!(req.denied_remembered);
        assert!(!slot.scope_whole_host);
    }
}
