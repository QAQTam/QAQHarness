//! Git ↔ Forge OAuth 连接授权卡片与前端授权槽位（MD3E 底部停靠，零全屏遮罩）：
//! - 把「GitHub/Gitee OAuth 登录态」与「允许用于 Git 仓库传输鉴权」显式解耦；
//! - 三态决策：`仅这次允许`（仅内存单次）/ `始终允许`（按仓库或 host 落盘 `~/.qaqh/git/grants.json`）/ `拒绝`；
//! - 当前为前端授权槽位 + 独立持久化账本，等待后端 `GitxRequest::Push/Fetch/Pull` 接入后直连消费。

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, Window, div, px};
use qaqh_github::auth::default_qaqh_data_dir;
use qaqh_gpui_kit::consent::{
    ConsentAction, ConsentBadge, ConsentTone, connected_pill_group, consent_badge_view,
    consent_details_panel, consent_details_toggle, consent_sheet, consent_tag,
};
use qaqh_gpui_kit::kit::{CONSENT_WIDE_BREAKPOINT, RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;
use serde::{Deserialize, Serialize};

use crate::store::{SessionStore, now_ms};

/// 授权作用域：默认收窄到单仓库，用户可显式切为整个 host。
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitGrantScope {
    Repo { host: String, slug: String },
    Host { host: String },
}

impl GitGrantScope {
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

/// 单条持久化的 Git ↔ Forge 授权/拒绝记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitGrantRecord {
    pub provider: String,
    pub host: String,
    pub scope: GitGrantScope,
    pub login: Option<String>,
    pub allow: bool,
    pub updated_at_ms: u64,
}

/// 用户在授权卡上做出的三态决策。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitGrantDecision {
    AllowOnce,
    AllowAlways(GitGrantScope),
    Deny { remember: bool },
}

/// 查询当前仓库与远端 host 的有效授权状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitGrantLookup {
    Unknown,
    AllowedOnce,
    AllowedAlways(GitGrantScope),
    DeniedRemembered(GitGrantScope),
}

/// 待确认的 Git ↔ Forge 连接授权请求（前端槽位，亦对齐未来后端 `AuthGrantRequired` 语义）。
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
            inline_in_git_tab,
        }
    }

    pub fn scope_for(&self, whole_host: bool) -> GitGrantScope {
        if !whole_host
            && let Some(slug) = self.repo_slug.clone().filter(|s| !s.trim().is_empty())
        {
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

/// 前端 Git ↔ Forge 授权账本与当前弹出的授权槽位。
pub struct GitGrantSlot {
    store_path: Option<PathBuf>,
    loaded: bool,
    pub records: Vec<GitGrantRecord>,
    /// 仅当前进程/会话内存态的单次放行标记（不落盘）。
    pub pending_once: Option<String>,
    pub active: Option<GitConsentRequest>,
    pub scope_whole_host: bool,
    pub details_expanded: bool,
    pub last_notice: Option<String>,
    pub persist_error: Option<String>,
}

impl Default for GitGrantSlot {
    fn default() -> Self {
        Self::with_path(Some(default_grants_path()))
    }
}

pub fn default_grants_path() -> PathBuf {
    default_qaqh_data_dir().join("git").join("grants.json")
}

impl GitGrantSlot {
    pub fn with_path(store_path: Option<PathBuf>) -> Self {
        Self {
            store_path,
            loaded: false,
            records: Vec::new(),
            pending_once: None,
            active: None,
            scope_whole_host: false,
            details_expanded: false,
            last_notice: None,
            persist_error: None,
        }
    }

    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(path) = self.store_path.as_deref() else {
            return;
        };
        if !path.exists() {
            return;
        }
        match std::fs::read_to_string(path)
            .map_err(|e| format!("读取 Git 授权记录失败：{e}"))
            .and_then(|raw| {
                serde_json::from_str::<Vec<GitGrantRecord>>(&raw)
                    .map_err(|e| format!("解析 Git 授权记录失败：{e}"))
            }) {
            Ok(records) => {
                self.records = records;
                self.persist_error = None;
            }
            Err(err) => {
                // Fail-Closed：损坏文件绝不静默伪造 Allow。
                self.records.clear();
                self.persist_error = Some(err);
            }
        }
    }

    pub fn lookup(&mut self, host: &str, slug: Option<&str>) -> GitGrantLookup {
        self.ensure_loaded();
        let req_key = format!("{}/{}", host, slug.unwrap_or("*"));
        if self.pending_once.as_deref() == Some(req_key.as_str()) {
            return GitGrantLookup::AllowedOnce;
        }
        // 仓库级规则优先于 host 级规则。
        if let Some(record) = self
            .records
            .iter()
            .find(|r| matches!(&r.scope, GitGrantScope::Repo { .. }) && r.scope.matches(host, slug))
            .or_else(|| {
                self.records
                    .iter()
                    .find(|r| matches!(&r.scope, GitGrantScope::Host { .. }) && r.scope.matches(host, slug))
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
        self.ensure_loaded();
        self.scope_whole_host = req.repo_slug.is_none();
        self.details_expanded = false;
        self.active = Some(req);
    }

    pub fn apply_decision(&mut self, decision: GitGrantDecision) -> Option<String> {
        self.ensure_loaded();
        let req = self.active.take()?;
        let msg = match decision {
            GitGrantDecision::AllowOnce => {
                let key = format!("{}/{}", req.host, req.repo_slug.as_deref().unwrap_or("*"));
                self.pending_once = Some(key);
                format!("已仅本次允许 {} 连接当前 Git 仓库", req.provider)
            }
            GitGrantDecision::AllowAlways(scope) => {
                self.pending_once = None;
                let label = scope.label();
                self.upsert_record(GitGrantRecord {
                    provider: req.provider.clone(),
                    host: req.host.clone(),
                    scope,
                    login: req.login.clone(),
                    allow: true,
                    updated_at_ms: now_ms(),
                });
                format!("已始终允许 {} · {label}", req.provider)
            }
            GitGrantDecision::Deny { remember } => {
                self.pending_once = None;
                if remember {
                    let scope = req.scope_for(self.scope_whole_host);
                    let label = scope.label();
                    self.upsert_record(GitGrantRecord {
                        provider: req.provider.clone(),
                        host: req.host.clone(),
                        scope,
                        login: req.login.clone(),
                        allow: false,
                        updated_at_ms: now_ms(),
                    });
                    format!("已拒绝并记住（{label}）")
                } else {
                    format!("已拒绝本次 {} Git 连接请求", req.provider)
                }
            }
        };
        self.last_notice = Some(msg.clone());
        Some(msg)
    }

    pub fn revoke(&mut self, host: &str, slug: Option<&str>) {
        self.ensure_loaded();
        let before = self.records.len();
        self.records.retain(|r| !r.scope.matches(host, slug));
        if self.records.len() != before {
            self.persist_now();
            self.last_notice = Some(format!("已撤销 {host} 的持久 Git 授权"));
        }
    }

    fn upsert_record(&mut self, record: GitGrantRecord) {
        self.records.retain(|r| r.scope != record.scope);
        self.records.push(record);
        self.persist_now();
    }

    fn persist_now(&mut self) {
        let Some(path) = self.store_path.clone() else {
            return;
        };
        match write_json_atomic(&path, &self.records) {
            Ok(()) => self.persist_error = None,
            Err(err) => self.persist_error = Some(err),
        }
    }
}

fn write_json_atomic(path: &Path, records: &[GitGrantRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建授权目录失败：{e}"))?;
    }
    let json = serde_json::to_vec_pretty(records).map_err(|e| format!("序列化授权失败：{e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json).map_err(|e| format!("写入授权临时文件失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换授权文件失败：{e}"))?;
    Ok(())
}

fn provider_icon(provider: &str) -> IconName {
    if provider.eq_ignore_ascii_case("github") {
        IconName::Github
    } else {
        IconName::Globe
    }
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
    let wide = slot_width >= CONSENT_WIDE_BREAKPOINT;
    let stacked = !wide;
    let accent = if req.is_ssh_remote { t.warn } else { t.accent };
    let has_repo = req.repo_slug.is_some();
    let target_line = match (req.repo_slug.as_deref(), req.login.as_deref()) {
        (Some(slug), Some(login)) => format!("{}/{} · @{login} · {}", req.host, slug, if req.is_ssh_remote { "SSH" } else { "HTTPS" }),
        (Some(slug), None) => format!("{}/{} · {}", req.host, slug, if req.is_ssh_remote { "SSH" } else { "HTTPS" }),
        (None, Some(login)) => format!("{} · @{login} · {}", req.host, if req.is_ssh_remote { "SSH" } else { "HTTPS" }),
        (None, None) => format!("{} · {}", req.host, if req.is_ssh_remote { "SSH" } else { "HTTPS" }),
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
        if expanded { "收起边界" } else { "权限边界" },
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
                "Token 范围：{} · 当前为前端授权槽位，远端 push/pull 待后端 Gitx 同步契约接线。",
                if req.scopes.is_empty() {
                    "默认范围".to_owned()
                } else {
                    req.scopes.join(" · ")
                }
            )))
            .into_any_element(),
    ];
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
        store.git_grants.apply_decision(GitGrantDecision::AllowOnce);
        cx.notify();
    });
    let scope_for_always = scope_target;
    let on_always = cx.listener(move |store, _, _, cx| {
        store
            .git_grants
            .apply_decision(GitGrantDecision::AllowAlways(scope_for_always.clone()));
        cx.notify();
    });
    let on_deny = cx.listener(|store, _, _, cx| {
        store
            .git_grants
            .apply_decision(GitGrantDecision::Deny { remember: false });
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
    let auth_login = store
        .github
        .auth_status
        .as_ref()
        .and_then(|st| match st {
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
            format!("Git 已授权使用 GitHub OAuth（{}）· 点击查看或撤销", scope.label()),
        ),
        (GitGrantLookup::AllowedOnce, true) => (
            IconName::Link,
            t.accent,
            "Git 已仅本次允许使用 GitHub OAuth · 点击管理".to_owned(),
        ),
        (GitGrantLookup::DeniedRemembered(scope), _) => (
            IconName::Unlink,
            t.bad,
            format!("Git 已拒绝绑定 GitHub OAuth（{}）· 点击重新授权", scope.label()),
        ),
        (_, true) => (
            IconName::Github,
            t.dim,
            "GitHub OAuth 已登录 · 点击授权连接此 Git 仓库（槽位）".to_owned(),
        ),
        (_, false) => (
            IconName::Unlink,
            t.faint,
            "GitHub OAuth 未登录 · 点击查看授权槽位".to_owned(),
        ),
    };

    let slug_for_click = repo_slug;
    let login_for_click = auth_login.flatten();
    div()
        .id("git-oauth-link-btn")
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
                store.git_grants.open_request(GitConsentRequest::for_github_repo(
                    slug_for_click.clone(),
                    login_for_click.clone(),
                    false,
                    true,
                ));
            }
            cx.notify();
        }))
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qaqh-git-grants-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("grants.json")
    }

    #[test]
    fn repo_scope_precedes_host_scope_and_allow_once_never_persists() {
        let path = temp_test_path("scope");
        let mut slot = GitGrantSlot::with_path(Some(path.clone()));

        assert_eq!(
            slot.lookup("github.com", Some("QAQTam/QAQHarness")),
            GitGrantLookup::Unknown
        );

        slot.open_request(GitConsentRequest::for_github_repo(
            Some("QAQTam/QAQHarness".into()),
            Some("QAQTam".into()),
            false,
            false,
        ));
        slot.apply_decision(GitGrantDecision::AllowOnce);
        assert_eq!(
            slot.lookup("github.com", Some("QAQTam/QAQHarness")),
            GitGrantLookup::AllowedOnce
        );
        assert!(!path.exists(), "AllowOnce must never write to disk");

        slot.open_request(GitConsentRequest::for_github_repo(
            Some("QAQTam/QAQHarness".into()),
            Some("QAQTam".into()),
            false,
            false,
        ));
        slot.apply_decision(GitGrantDecision::AllowAlways(GitGrantScope::Host {
            host: "github.com".into(),
        }));
        assert!(path.exists(), "AllowAlways must persist");
        assert!(matches!(
            slot.lookup("github.com", Some("other/repo")),
            GitGrantLookup::AllowedAlways(GitGrantScope::Host { .. })
        ));

        slot.open_request(GitConsentRequest::for_github_repo(
            Some("corp/secret".into()),
            Some("QAQTam".into()),
            false,
            false,
        ));
        slot.apply_decision(GitGrantDecision::Deny { remember: true });
        assert!(matches!(
            slot.lookup("github.com", Some("corp/secret")),
            GitGrantLookup::DeniedRemembered(GitGrantScope::Repo { .. })
        ));
        assert!(matches!(
            slot.lookup("github.com", Some("QAQTam/QAQHarness")),
            GitGrantLookup::AllowedAlways(GitGrantScope::Host { .. })
        ));

        let mut reloaded = GitGrantSlot::with_path(Some(path.clone()));
        assert!(matches!(
            reloaded.lookup("github.com", Some("corp/secret")),
            GitGrantLookup::DeniedRemembered(GitGrantScope::Repo { .. })
        ));
        reloaded.revoke("github.com", Some("corp/secret"));
        assert_eq!(
            reloaded.lookup("github.com", Some("corp/secret")),
            GitGrantLookup::Unknown
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn corrupted_grants_file_fails_closed() {
        let path = temp_test_path("corrupt");
        std::fs::write(&path, "{broken").expect("write");
        let mut slot = GitGrantSlot::with_path(Some(path.clone()));
        assert_eq!(
            slot.lookup("github.com", Some("a/b")),
            GitGrantLookup::Unknown
        );
        assert!(slot.persist_error.is_some());
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
