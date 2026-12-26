//! MCP 页的辅助分栏:设置页同源开关、空闲回收行内输入、外部宿主候选导入。

use gpui_kit::component::Sizable;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Div, FontWeight, SharedString, div, px};
use qaqh_config_schema::profile::{ConfigPatch, McpPatch};
use qaqh_gpui_kit::kit::{BtnKind, button, card, pill};
use qaqh_gpui_kit::theme::Palette;

use crate::daemon::DaemonStore;

/// 设置页「工具集成」两枚开关(与「工具 → MCP」同源,避免两处口径分叉)。
pub(crate) fn settings_rows(
    enabled: bool,
    import_external: bool,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<Div> {
    vec![
        settings_switch(
            cx,
            t,
            "settings-mcp-enabled",
            "启用 MCP 服务",
            "关闭后立即断开全部连接并释放子进程；明细见「工具 → MCP」",
            enabled,
            |next| ConfigPatch {
                mcp: Some(McpPatch {
                    enabled: Some(next),
                    ..McpPatch::default()
                }),
                ..ConfigPatch::default()
            },
        ),
        settings_switch(
            cx,
            t,
            "settings-mcp-import",
            "自动复用 Claude / Codex 外部配置",
            "只读消费 ~/.codex/config.toml 与 ~/.claude.json，绝不回写",
            import_external,
            |next| ConfigPatch {
                mcp: Some(McpPatch {
                    import_external: Some(next),
                    ..McpPatch::default()
                }),
                ..ConfigPatch::default()
            },
        ),
    ]
}

fn settings_switch(
    cx: &mut Context<DaemonStore>,
    t: &Palette,
    id: &'static str,
    label: &'static str,
    desc: &'static str,
    checked: bool,
    patch: impl Fn(bool) -> ConfigPatch + 'static,
) -> Div {
    let entity = cx.entity();
    let control = gpui_kit::component::switch::Switch::new(SharedString::from(id))
        .checked(checked)
        .small()
        .on_change(move |next: &bool, _, cx: &mut App| {
            let next = *next;
            let patch_value = patch(next);
            entity.update(cx, |daemon, cx| {
                let outcome = crate::settings_ui::save(daemon, patch_value.clone());
                crate::settings_ui::report(daemon, outcome);
                cx.notify();
            });
        })
        .into_any_element();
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

/// 空闲回收时长行内输入(点「修改」才创建实体)。
pub fn idle_section(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let open = daemon.mcp.idle.is_some();
    let change = button(
        cx,
        BtnKind::Soft,
        "mcp-idle-edit",
        if open { "取消" } else { "修改空闲回收" },
        t,
        cx.listener(|daemon: &mut DaemonStore, _, window, cx| {
            if daemon.mcp.idle.is_some() {
                daemon.mcp.idle = None;
            } else {
                daemon.mcp.open_idle(window, cx);
            }
            cx.notify();
        }),
    );
    let mut row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_xs().text_color(t.dim).child("空闲回收"))
        .child(change);
    if let Some(field) = daemon.mcp.idle.as_ref() {
        let apply = button(
            cx,
            BtnKind::Primary,
            "mcp-idle-apply",
            "应用",
            t,
            cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
                let outcome = crate::mcp_state::apply_idle(daemon, cx);
                crate::settings_ui::report(daemon, outcome);
                cx.notify();
            }),
        );
        row = row
            .child(div().w(px(220.)).child(Input::new(field).small()))
            .child(apply);
    }
    row.into_any_element()
}

/// 外部宿主候选:逐条勾选后导入(空选集不发请求)。
pub fn external_section(
    daemon: &DaemonStore,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> Option<AnyElement> {
    if daemon.mcp.external.is_empty() {
        return None;
    }
    let mut rows = Vec::with_capacity(daemon.mcp.external.len());
    for candidate in &daemon.mcp.external {
        let selected = daemon.mcp.external_selected.contains(&candidate.name);
        let entity = cx.entity();
        let raw = candidate.name.clone();
        let toggle = gpui_kit::component::switch::Switch::new(SharedString::from(format!(
            "mcp-ext-{}",
            candidate.name
        )))
        .checked(selected)
        .small()
        .on_change(move |next: &bool, _, cx: &mut App| {
            let next = *next;
            let raw = raw.clone();
            entity.update(cx, |daemon, cx| {
                if next {
                    daemon.mcp.external_selected.insert(raw);
                } else {
                    daemon.mcp.external_selected.remove(&raw);
                }
                cx.notify();
            });
        })
        .into_any_element();
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .py_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.text)
                                .child(SharedString::from(candidate.name.clone())),
                        )
                        .child(pill(&format!("来源 {}", candidate.source), t.dim, t))
                        .children(
                            candidate
                                .already_present
                                .then(|| pill("已存在", t.warn, t)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .truncate()
                                .child(SharedString::from(candidate.summary.clone())),
                        ),
                )
                .child(toggle)
                .into_any_element(),
        );
    }

    let import = button(
        cx,
        BtnKind::Primary,
        "mcp-ext-import",
        "导入选中",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            let tx = daemon.requests.clone();
            let outcome = daemon.mcp.import_selected(&tx);
            crate::settings_ui::report(daemon, outcome);
            cx.notify();
        }),
    );

    Some(
        card(t)
            .p_3p5()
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
                            .text_color(t.dim)
                            .child("外部宿主候选"),
                    )
                    .child(import),
            )
            .children(rows)
            .into_any_element(),
    )
}
