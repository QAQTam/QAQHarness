//! 「工具 → 插件」分栏:市场注册表 + 已装插件卡片 + 原子启停/卸载。
//!
//! Claude Code(`.claude-plugin`)与 Codex(`.codex-plugin`)双生态由后端并集消费,
//! 前端只呈现 `MarketplaceResponse` 的强类型回执,不猜清单形状。

use gpui_kit::component::Sizable;
use gpui_kit::component::alert::AlertVariant;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Div, FontWeight, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CHIP, alert_banner, button, card, pill};
use qaqh_gpui_kit::motion::stagger_enter;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{InstalledPluginView, MarketplaceSourceView};

use crate::daemon::DaemonStore;

fn contribution_pills<'a>(plugin: &InstalledPluginView, t: &Palette) -> Vec<Div> {
    let mut out = Vec::new();
    let skills = plugin.contributions.skills.len();
    if skills > 0 {
        out.push(pill(&format!("Skills ×{skills}"), t.dim, t));
    }
    if !plugin.contributions.commands.is_empty() {
        out.push(pill(
            &format!("Commands ×{}", plugin.contributions.commands.len()),
            t.dim,
            t,
        ));
    }
    if !plugin.contributions.mcp_servers.is_empty() {
        out.push(pill(
            &format!("MCP ×{}", plugin.contributions.mcp_servers.len()),
            t.dim,
            t,
        ));
    }
    if plugin.contributions.hooks > 0 {
        out.push(pill(
            &format!("Hooks ×{}", plugin.contributions.hooks),
            t.dim,
            t,
        ));
    }
    out
}

fn market_card(
    daemon: &DaemonStore,
    market: &MarketplaceSourceView,
    index: usize,
    total: usize,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let tx = daemon.requests.clone();
    let name = market.name.clone();

    let update_tx = tx.clone();
    let update_name = name.clone();
    let update = button(
        cx,
        BtnKind::Soft,
        format!("plugin-market-update-{name}"),
        "更新",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.update_marketplace(&update_tx, &update_name);
            cx.notify();
        }),
    );
    let remove_tx = tx.clone();
    let remove_name = name.clone();
    let remove = button(
        cx,
        BtnKind::Danger,
        format!("plugin-market-remove-{name}"),
        "移除",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.remove_marketplace(&remove_tx, &remove_name);
            cx.notify();
        }),
    );

    let readable = if market.plugin_count == 0 {
        pill("清单不可读", t.bad, t)
    } else {
        pill(&format!("{} 个插件", market.plugin_count), t.dim, t)
    };

    let row = card(t)
        .p_3p5()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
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
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(SharedString::from(name.clone())),
                        )
                        .child(readable)
                        .child(pill(
                            if market.is_local {
                                "本地目录"
                            } else {
                                "Git"
                            },
                            t.dim,
                            t,
                        )),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(RADIUS_CHIP))
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.dim)
                        .truncate()
                        .child(SharedString::from(market.location.clone())),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(update)
                .child(remove),
        );

    stagger_enter(
        format!("plugin-market-{index}-{name}"),
        index,
        total,
        row.into_any_element(),
        window,
        cx,
    )
}

fn plugin_card(
    daemon: &DaemonStore,
    plugin: &InstalledPluginView,
    index: usize,
    total: usize,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let tx = daemon.requests.clone();
    let marketplace = plugin.marketplace.clone();
    let name = plugin.plugin.clone();
    let enabled = plugin.enabled;

    let toggle_entity = cx.entity();
    let toggle_marketplace = marketplace.clone();
    let toggle_name = name.clone();
    let toggle = {
        let entity = toggle_entity;
        let marketplace = toggle_marketplace;
        let plugin_name = toggle_name;
        Switch::new(SharedString::from(format!(
            "plugin-toggle-{marketplace}-{name}"
        )))
        .checked(enabled)
        .on_change(move |next: &bool, _, cx: &mut gpui_kit::App| {
            let next = *next;
            let marketplace = marketplace.clone();
            let plugin_name = plugin_name.clone();
            entity.update(cx, |daemon, cx| {
                let tx = daemon.requests.clone();
                daemon
                    .mcp
                    .set_plugin_enabled(&tx, &marketplace, &plugin_name, next);
                cx.notify();
            });
        })
        .into_any_element()
    };

    let uninstall_tx = tx.clone();
    let uninstall_id = format!("{marketplace}/{name}");
    let uninstall_label = if enabled { "停用并卸载" } else { "卸载" };
    let uninstall = button(
        cx,
        BtnKind::Danger,
        format!("plugin-uninstall-{marketplace}-{name}"),
        uninstall_label,
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.uninstall_plugin(&uninstall_tx, &uninstall_id);
            cx.notify();
        }),
    );

    let mut head_right = div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(uninstall)
        .child(toggle);
    if !enabled {
        head_right = head_right.child(pill("已停用", t.dim, t));
    }

    let version = if plugin.version.is_empty() {
        "版本未知".to_owned()
    } else {
        format!("v{}", plugin.version)
    };
    let meta = format!("{version} · 市场 {}", plugin.marketplace);

    let row = card(t)
        .p_3p5()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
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
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(SharedString::from(name.clone())),
                        )
                        .child(pill(&version, t.dim, t)),
                )
                .child(head_right),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(plugin.description.clone())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1p5()
                .children(contribution_pills(plugin, t))
                .child(pill(&meta, t.dim, t)),
        );

    stagger_enter(
        format!("plugin-card-{index}-{name}"),
        index,
        total,
        row.into_any_element(),
        window,
        cx,
    )
}

fn section_title(text: &'static str, hint: impl Into<SharedString>, t: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.dim)
                .child(text),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(hint.into())),
        )
}

/// 渲染插件分栏。
pub(crate) fn render(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let tx = daemon.requests.clone();
    let refresh = button(
        cx,
        BtnKind::Soft,
        "plugin-refresh",
        "刷新市场",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.refresh_market(&tx);
            cx.notify();
        }),
    );
    let add_market = button(
        cx,
        BtnKind::Primary,
        "plugin-add-market",
        "添加市场",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, window, cx| {
            if daemon.mcp.market_form.is_some() {
                daemon.mcp.market_form = None;
            } else {
                daemon.mcp.open_market(window, cx);
            }
            cx.notify();
        }),
    );

    let header = card(t)
        .p_4()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child("插件市场"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!(
                            "{} 个市场 · {} 个已装插件(Claude Code / Codex 双生态并集)",
                            daemon.mcp.marketplaces.len(),
                            daemon.mcp.plugins.len()
                        ))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(daemon.mcp.market_loading.then(|| {
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child("加载中…")
                        .into_any_element()
                }))
                .child(add_market)
                .child(refresh),
        );

    let mut out = Vec::new();
    if let Some(form) = market_form(daemon, cx, t) {
        out.push(form);
    }
    out.push(stagger_enter(
        format!("plugin-header-{}", daemon.page_epoch),
        0,
        3,
        header.into_any_element(),
        window,
        cx,
    ));

    if let Some(error) = &daemon.mcp.market_error {
        out.push(
            alert_banner(
                "plugin-market-error",
                AlertVariant::Error,
                None,
                format!("市场请求失败:{error}"),
            )
            .text_xs()
            .on_close(cx.listener(|daemon, _, _, cx| {
                daemon.mcp.market_error = None;
                cx.notify();
            }))
            .into_any_element(),
        );
    }

    let markets = daemon.mcp.marketplaces.len();
    let mut market_cards = Vec::with_capacity(markets.max(1));
    if markets == 0 {
        market_cards.push(
            card(t)
                .p_3p5()
                .text_xs()
                .text_color(t.dim)
                .child("尚未注册市场(后端支持 .agents/plugins/marketplace.json 与 .claude-plugin/marketplace.json)。")
                .into_any_element(),
        );
    } else {
        for (index, market) in daemon.mcp.marketplaces.iter().enumerate() {
            market_cards.push(market_card(daemon, market, index, markets, window, cx, t));
        }
    }
    out.push(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("已注册市场", "", t))
            .children(market_cards)
            .into_any_element(),
    );

    let plugins = daemon.mcp.plugins.len();
    let mut plugin_cards = Vec::with_capacity(plugins.max(1));
    if plugins == 0 {
        plugin_cards.push(
            card(t)
                .p_3p5()
                .text_xs()
                .text_color(t.dim)
                .child("尚未安装插件(装好后可在此一键启停,联动其 Skills / MCP / Hooks)。")
                .into_any_element(),
        );
    } else {
        for (index, plugin) in daemon.mcp.plugins.iter().enumerate() {
            plugin_cards.push(plugin_card(daemon, plugin, index, plugins, window, cx, t));
        }
    }
    out.push(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("已装插件", "", t))
            .children(plugin_cards)
            .into_any_element(),
    );

    out
}

/// 市场注册表单:name + location + 是否本地目录。
fn market_form(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let form = daemon.mcp.market_form.as_ref()?;
    let entity = cx.entity();
    let is_local = form.is_local;
    let local_toggle = Switch::new("plugin-market-local")
        .checked(is_local)
        .small()
        .on_change(move |next: &bool, _, cx: &mut App| {
            let next = *next;
            entity.update(cx, |daemon, cx| {
                if let Some(form) = daemon.mcp.market_form.as_mut() {
                    form.is_local = next;
                }
                cx.notify();
            });
        })
        .into_any_element();
    let tx = daemon.requests.clone();
    let save = button(
        cx,
        BtnKind::Primary,
        "plugin-market-save",
        "注册市场",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            let outcome = daemon.mcp.submit_market(&tx, cx);
            crate::settings_ui::report(daemon, outcome);
            cx.notify();
        }),
    );
    let cancel = button(
        cx,
        BtnKind::Soft,
        "plugin-market-cancel",
        "取消",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.market_form = None;
            daemon.last_operation = None;
            cx.notify();
        }),
    );

    let body = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child("注册市场"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(t.dim).child("市场名(唯一)"))
                .child(Input::new(&form.name).small()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child("Git URL 或本地目录绝对路径"),
                )
                .child(Input::new(&form.location).small()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_xs().text_color(t.dim).child("本地目录"))
                .child(local_toggle),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(save)
                .child(cancel),
        );

    Some(
        card(t)
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(body)
            .into_any_element(),
    )
}
