//! 「工具 → MCP」分栏:全局开关 + 运行快照列表 + 单服启停/探活/断开/删除 + 工具与诊断展开。
//!
//! 数据只读 `DaemonStore::mcp`(`McpWorkbench`);渲染期不发请求,动作全部走按钮监听。

use gpui_kit::component::Sizable;
use gpui_kit::component::alert::AlertVariant;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, Window, div, px};
use qaqh_config_schema::profile::{ConfigPatch, McpPatch};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CHIP, alert_banner, button, card, pill};
use qaqh_gpui_kit::motion::stagger_enter;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{McpConnState, McpServerRuntimeView, McpTransportView};

use crate::daemon::DaemonStore;
use crate::settings_ui::{report, save};

/// 连接状态 → (文案, 颜色)。
fn state_meta(state: McpConnState, t: &Palette) -> (&'static str, Hsla) {
    match state {
        McpConnState::Disabled => ("已停用", t.dim),
        McpConnState::Idle => ("未连接", t.dim),
        McpConnState::Connecting => ("握手…", t.warn),
        McpConnState::Ready => ("已连接", t.ok),
        McpConnState::Cooldown => ("冷却中", t.warn),
        McpConnState::Error => ("连接失败", t.bad),
    }
}

/// 来源标签(`local` / `external:<src>` / `plugin:<mp>:<pl>`)。
fn origin_label(origin: &str) -> String {
    if origin == "local" {
        return "本地".to_owned();
    }
    if let Some(source) = origin.strip_prefix("external:") {
        return format!("自动导入:{source}");
    }
    if let Some(rest) = origin.strip_prefix("plugin:") {
        return format!("插件:{rest}");
    }
    origin.to_owned()
}

fn transport_label(transport: McpTransportView) -> &'static str {
    match transport {
        McpTransportView::Stdio => "stdio",
        McpTransportView::Http => "http",
    }
}

fn endpoint_of(server: &McpServerRuntimeView) -> String {
    if !server.command.is_empty() {
        if server.args.is_empty() {
            return server.command.clone();
        }
        return format!("{} {}", server.command, server.args.join(" "));
    }
    server.url.clone()
}

fn switch_box(
    id: &str,
    checked: bool,
    cx: &mut Context<DaemonStore>,
    apply: impl Fn(&mut DaemonStore, bool) + 'static,
) -> AnyElement {
    let entity = cx.entity();
    Switch::new(SharedString::from(id.to_owned()))
        .checked(checked)
        .small()
        .on_change(move |next: &bool, _, cx: &mut gpui_kit::App| {
            let next = *next;
            entity.update(cx, |daemon, cx| {
                apply(daemon, next);
                cx.notify();
            });
        })
        .into_any_element()
}

fn switch_row(
    cx: &mut Context<DaemonStore>,
    t: &Palette,
    id: &'static str,
    label: &'static str,
    desc: &'static str,
    checked: bool,
    patch: impl Fn(bool) -> ConfigPatch + 'static,
) -> Div {
    let control = switch_box(id, checked, cx, move |daemon, next| {
        let result = save(daemon, patch(next));
        report(daemon, result);
    });
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1p5()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_sm().text_color(t.text).child(label))
                .child(div().text_xs().text_color(t.dim).child(desc)),
        )
        .child(control)
}

fn global_card(daemon: &DaemonStore, cx: &mut Context<DaemonStore>, t: &Palette) -> AnyElement {
    let snapshot = daemon.mcp.snapshot.as_ref();
    let enabled = snapshot.map(|s| s.enabled).unwrap_or(false);
    let import_external = snapshot.map(|s| s.import_external).unwrap_or(true);
    let idle = snapshot.map(|s| s.idle_shutdown_secs).unwrap_or(0);
    let server_count = snapshot.map(|s| s.servers.len()).unwrap_or(0);
    let tx = daemon.requests.clone();

    let header = div()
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
                        .child("MCP 客户端"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!(
                            "{server_count} 个服务 · 空闲 {idle}s 回收(0 = 永不回收)"
                        ))),
                ),
        )
        .child(pill(
            if enabled { "已启用" } else { "已停用" },
            if enabled { t.ok } else { t.dim },
            t,
        ));

    let refresh_tx = tx.clone();
    let refresh = button(
        cx,
        BtnKind::Soft,
        "mcp-refresh",
        "刷新状态",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.refresh(&refresh_tx);
            cx.notify();
        }),
    );
    let scan_tx = tx.clone();
    let scan = button(
        cx,
        BtnKind::Soft,
        "mcp-scan",
        "扫描外部配置",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.scan_external(&scan_tx);
            cx.notify();
        }),
    );

    let mut body = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(header)
        .child(switch_row(
            cx,
            t,
            "mcp-global-enabled",
            "启用 MCP 服务",
            "关闭后立即断开全部连接并释放子进程",
            enabled,
            |next| ConfigPatch {
                mcp: Some(McpPatch {
                    enabled: Some(next),
                    ..McpPatch::default()
                }),
                ..ConfigPatch::default()
            },
        ))
        .child(switch_row(
            cx,
            t,
            "mcp-import-external",
            "自动复用 Claude / Codex 外部配置",
            "只读消费 ~/.codex/config.toml 与 ~/.claude.json,绝不回写",
            import_external,
            |next| ConfigPatch {
                mcp: Some(McpPatch {
                    import_external: Some(next),
                    ..McpPatch::default()
                }),
                ..ConfigPatch::default()
            },
        ));

    let add = button(
        cx,
        BtnKind::Primary,
        "mcp-add-server",
        "添加服务",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, window, cx| {
            crate::mcp_form::open_create(daemon, window, cx);
            cx.notify();
        }),
    );
    let mut footer = div()
        .flex()
        .items_center()
        .gap_2()
        .child(refresh)
        .child(scan)
        .child(add);
    if daemon.mcp.loading {
        footer = footer.child(div().text_xs().text_color(t.dim).child("读取中…"));
    }
    body = body.child(footer);

    if let Some(error) = &daemon.mcp.error {
        body = body.child(
            alert_banner("mcp-error", AlertVariant::Error, None, format!("MCP 请求失败:{error}"))
                .text_xs()
                .on_close(cx.listener(|daemon, _, _, cx| {
                    daemon.mcp.error = None;
                    cx.notify();
                })),
        );
    }
    if let Some(probe) = &daemon.mcp.probe {
        let variant = if probe.ok {
            AlertVariant::Success
        } else {
            AlertVariant::Error
        };
        let text = if probe.ok {
            format!(
                "探活 {} 成功:{} 个工具 · {}ms",
                probe.server, probe.tool_count, probe.elapsed_ms
            )
        } else {
            let reason = probe.error.clone().unwrap_or_else(|| "未知原因".to_owned());
            if probe.stderr_tail.is_empty() {
                format!("探活 {} 失败:{reason}", probe.server)
            } else {
                format!(
                    "探活 {} 失败:{reason} · stderr: {}",
                    probe.server, probe.stderr_tail
                )
            }
        };
        body = body.child(
            alert_banner("mcp-probe", variant, None, text)
                .text_xs()
                .on_close(cx.listener(|daemon, _, _, cx| {
                    daemon.mcp.probe = None;
                    cx.notify();
                })),
        );
    }
    if let Some(line) = &daemon.mcp.import_line {
        body = body.child(
            alert_banner("mcp-import", AlertVariant::Info, None, line.clone())
                .text_xs()
                .on_close(cx.listener(|daemon, _, _, cx| {
                    daemon.mcp.import_line = None;
                    cx.notify();
                })),
        );
    }
    if !daemon.mcp.scanned_paths.is_empty() {
        let text = format!(
            "扫描到 {} 个外部候选(路径:{})",
            daemon.mcp.external.len(),
            daemon.mcp.scanned_paths.join("、")
        );
        body = body.child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(text)),
        );
    }

    card(t)
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .child(body)
        .into_any_element()
}

fn server_card(
    daemon: &DaemonStore,
    server: &McpServerRuntimeView,
    index: usize,
    total: usize,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let (state_label, state_color) = state_meta(server.state, t);
    let name = server.name.clone();
    let enabled = server.enabled;
    let expanded = daemon.mcp.expanded.contains(&name);
    let tx = daemon.requests.clone();

    let toggle_tx = tx.clone();
    let toggle_name = name.clone();
    let toggle = switch_box(
        &format!("mcp-toggle-{name}"),
        enabled,
        cx,
        move |daemon, next| {
            daemon
                .mcp
                .set_server_enabled(&toggle_tx, &toggle_name, next);
        },
    );

    let probe_tx = tx.clone();
    let probe_name = name.clone();
    let probe = button(
        cx,
        BtnKind::Soft,
        format!("mcp-probe-{name}"),
        "测试连接",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.probe(&probe_tx, &probe_name);
            cx.notify();
        }),
    );
    let disconnect_tx = tx.clone();
    let disconnect_name = name.clone();
    let disconnect = button(
        cx,
        BtnKind::Soft,
        format!("mcp-disconnect-{name}"),
        "断开",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.disconnect(&disconnect_tx, &disconnect_name);
            cx.notify();
        }),
    );
    let confirming = daemon.mcp.pending_delete.as_deref() == Some(name.as_str());
    let delete_tx = tx.clone();
    let delete_name = name.clone();
    let delete = button(
        cx,
        if confirming {
            BtnKind::Primary
        } else {
            BtnKind::Danger
        },
        format!("mcp-delete-{name}"),
        if confirming { "确认删除" } else { "删除" },
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            if daemon.mcp.confirm_delete(&delete_name) {
                daemon.mcp.delete(&delete_tx, &delete_name);
            }
            cx.notify();
        }),
    );
    let edit_config = daemon.config.clone();
    let edit_name = name.clone();
    let edit = button(
        cx,
        BtnKind::Soft,
        format!("mcp-edit-{name}"),
        "编辑",
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, window, cx| {
            let outcome =
                crate::mcp_form::open_edit(daemon, edit_config.as_ref(), &edit_name, window, cx);
            crate::settings_ui::report(daemon, outcome);
            cx.notify();
        }),
    );

    let expand_name = name.clone();
    let expand = button(
        cx,
        BtnKind::Soft,
        format!("mcp-expand-{name}"),
        if expanded { "收起" } else { "工具" },
        t,
        cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
            if !daemon.mcp.expanded.remove(&expand_name) {
                daemon.mcp.expanded.insert(expand_name.clone());
            }
            cx.notify();
        }),
    );

    let head = div()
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
                .child(pill(transport_label(server.transport), t.dim, t))
                .child(pill(&origin_label(&server.origin), t.dim, t))
                .child(pill(state_label, state_color, t)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(expand)
                .child(probe)
                .child(disconnect)
                .child(edit)
                .child(delete)
                .child(toggle),
        );

    let allowlist = match server.tools.as_ref() {
        None => String::new(),
        Some(list) if list.is_empty() => " · 白名单空(全拒)".to_owned(),
        Some(list) => format!(" · 白名单 {} 项", list.len()),
    };
    let idle_left = match server.idle_secs_left {
        Some(secs) => format!(" · {secs}s 后回收"),
        None => String::new(),
    };
    let detail = format!(
        "{} · 超时 {}s · 并发 {}{allowlist}{idle_left}",
        endpoint_of(server),
        server.default_timeout_secs,
        server.max_concurrent_calls
    );

    let mut body = div().flex().flex_col().gap_1p5().child(head).child(
        div()
            .px_2()
            .py_1()
            .rounded(px(RADIUS_CHIP))
            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
            .text_xs()
            .text_color(t.dim)
            .truncate()
            .child(SharedString::from(detail)),
    );

    if let Some(error) = &server.last_error {
        body = body.child(
            div()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(error.clone())),
        );
    }

    if expanded {
        let mut tools = div().flex().flex_col().gap_1();
        if server.cached_tools.is_empty() {
            tools = tools.child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child("尚无缓存工具(点「测试连接」握手后缓存)"),
            );
        } else {
            for tool in &server.cached_tools {
                tools = tools.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .py_1()
                        .child(
                            div()
                                .text_xs()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .text_color(t.text)
                                .child(SharedString::from(tool.name.clone())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .child(SharedString::from(tool.description.clone())),
                        ),
                );
            }
        }
        body = body.child(div().pl_2().child(tools));
    }

    let card_el = card(t).p_3p5().flex().flex_col().gap_1p5().child(body);
    stagger_enter(
        format!("mcp-srv-{index}-{name}"),
        index,
        total,
        card_el.into_any_element(),
        window,
        cx,
    )
}

/// 渲染 MCP 分栏。
pub(crate) fn render(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if let Some(form) = crate::mcp_form::render(daemon, cx, t) {
        out.push(form);
    }
    out.push(stagger_enter(
        format!("mcp-global-{}", daemon.page_epoch),
        0,
        2,
        global_card(daemon, cx, t),
        window,
        cx,
    ));
    out.push(crate::mcp_panel::idle_section(daemon, cx, t));
    if let Some(external) = crate::mcp_panel::external_section(daemon, t, cx) {
        out.push(external);
    }

    let Some(snapshot) = daemon.mcp.snapshot.as_ref() else {
        let hint = if daemon.mcp.loading {
            "正在读取 daemon MCP 运行快照…"
        } else {
            "尚未读取 MCP 快照(点「刷新状态」)。"
        };
        out.push(
            card(t)
                .p_3p5()
                .text_xs()
                .text_color(t.dim)
                .child(hint)
                .into_any_element(),
        );
        return out;
    };

    let total = snapshot.servers.len();
    let mut cards = Vec::with_capacity(total.max(1));
    if total == 0 {
        cards.push(
            card(t)
                .p_3p5()
                .text_xs()
                .text_color(t.dim)
                .child("未配置 MCP Server(可在 ~/.qaqh/config.toml 的 [mcp.servers.<name>] 下配置,或用「扫描外部配置」导入)。")
                .into_any_element(),
        );
    } else {
        for (index, server) in snapshot.servers.iter().enumerate() {
            cards.push(server_card(daemon, server, index, total, window, cx, t));
        }
    }

    out.push(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.dim)
                    .child("MCP Servers"),
            )
            .children(cards)
            .into_any_element(),
    );
    out
}
