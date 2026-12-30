//! 设置页「外部 ACP」栏（`SettingsEditor::Acp`）。
//!
//! - 顶部动作栏：重新扫描本机 CLI / 添加自定义 ACP。
//! - Agent 列表：展示名称、id、命令、来源标签、可用性徽章与上次握手信息。
//! - 行内表单：新增/编辑（名称、ID、可执行文件路径、参数、环境变量、启用）。
//! - 操作：测试握手、启用/停用、编辑、删除（内置 `agy` 不可删除，只能编辑/停用）。

use gpui_kit::component::alert::AlertVariant;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, px};
use qaqh_gpui_kit::kit::{
    BtnKind, RADIUS_CARD, alert_banner, button, card_padded, pill, soft,
};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    AcpAgentOrigin, AcpAgentView, AcpAvailability, AcpProbeResultView, ConfigRequest,
};

use crate::daemon::DaemonStore;

fn availability_badge(agent: &AcpAgentView, t: &Palette) -> Div {
    let (label, color) = match &agent.availability {
        AcpAvailability::Ready { resolved_path } => (format!("已就绪 · {resolved_path}"), t.accent),
        AcpAvailability::NotFound => ("未检测到".to_string(), t.warn),
        AcpAvailability::Disabled => ("已禁用".to_string(), t.faint),
        AcpAvailability::ProbeFailed { reason } => (format!("握手失败 · {reason}"), t.bad),
    };
    pill(&label, color, t)
}

fn probe_summary(probe: &AcpProbeResultView) -> String {
    let name = probe.agent_name.as_deref().unwrap_or("未知 Agent");
    let version = probe
        .agent_version
        .as_deref()
        .map(|v| format!(" v{v}"))
        .unwrap_or_default();
    let auth = if probe.auth_methods.is_empty() {
        "无需认证".to_string()
    } else {
        format!("认证：{}", probe.auth_methods.join(" / "))
    };
    format!(
        "协议 v{} · {name}{version} · {} · {auth}",
        probe.protocol_version,
        if probe.supports_load_session {
            "支持 session/load"
        } else {
            "不支持 session/load"
        }
    )
}

fn send_config(daemon: &DaemonStore, request: ConfigRequest) {
    let _ = daemon
        .requests
        .unbounded_send(BridgeRequest::Config(request));
}

fn rescan(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    send_config(daemon, ConfigRequest::ScanAcpAgents);
    daemon.acp_settings.notice = Some("正在扫描本机 ACP CLI…".into());
    cx.notify();
}

fn probe(daemon: &mut DaemonStore, agent_id: String, cx: &mut Context<DaemonStore>) {
    daemon.acp_settings.pending_probe(agent_id.clone());
    send_config(daemon, ConfigRequest::ProbeAcpAgent { agent_id });
    cx.notify();
}

fn read_inputs(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    if let Some(input) = &daemon.acp_settings.id_input {
        daemon.acp_settings.id = input.read(cx).value().to_string();
    }
    if let Some(input) = &daemon.acp_settings.name_input {
        daemon.acp_settings.display_name = input.read(cx).value().to_string();
    }
    if let Some(input) = &daemon.acp_settings.command_input {
        daemon.acp_settings.command = input.read(cx).value().to_string();
    }
    if let Some(input) = &daemon.acp_settings.args_input {
        daemon.acp_settings.args = input.read(cx).value().to_string();
    }
    if let Some(input) = &daemon.acp_settings.env_input {
        daemon.acp_settings.env = input.read(cx).value().to_string();
    }
}

fn save_form(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    match daemon.acp_settings.draft() {
        Ok(agent) => {
            let id = agent.id.clone();
            send_config(daemon, ConfigRequest::UpsertAcpAgent { agent });
            daemon.acp_settings.notice =
                Some(format!("已保存 ACP Agent `{id}`，请测试握手确认可用性"));
            daemon.acp_settings.cancel();
        }
        Err(error) => {
            daemon.acp_settings.notice = Some(error);
        }
    }
    cx.notify();
}

fn row_actions(
    agent: &AcpAgentView,
    probing: bool,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> Div {
    let id = agent.id.clone();
    let id_for_probe = agent.id.clone();
    let test_row = div().child(button(
        cx,
        BtnKind::Soft,
        "acp-probe",
        if probing {
            "探测中…"
        } else {
            "测试握手"
        },
        t,
        cx.listener(move |daemon, _, _, cx| {
            probe(daemon, id_for_probe.clone(), cx);
        }),
    ));

    let toggle_row = {
        let agent_id = agent.id.clone();
        let enabled = agent.enabled;
        let display_name = agent.display_name.clone();
        let command = agent.command.clone();
        let args = agent.args.clone();
        let env = agent
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>();
        div().child(button(
            cx,
            BtnKind::Soft,
            "acp-toggle",
            if enabled { "停用" } else { "启用" },
            t,
            cx.listener(move |daemon, _, _, cx| {
                send_config(
                    daemon,
                    ConfigRequest::UpsertAcpAgent {
                        agent: qaqh_protocol::AcpAgentDraft {
                            id: agent_id.clone(),
                            display_name: display_name.clone(),
                            command: command.clone(),
                            args: args.clone(),
                            env: env.clone(),
                            enabled: !enabled,
                        },
                    },
                );
                daemon.acp_settings.notice = Some(format!(
                    "已{} ACP Agent `{}`",
                    if enabled { "停用" } else { "启用" },
                    agent_id
                ));
                cx.notify();
            }),
        ))
    };

    let edit_row = div().child(button(
        cx,
        BtnKind::Soft,
        "acp-edit",
        "编辑",
        t,
        cx.listener(move |daemon, _, window, cx| {
            daemon.acp_settings.begin_edit(&agent_for_edit(daemon, &id));
            daemon.acp_settings.sync_inputs(window, cx);
            cx.notify();
        }),
    ));

    let delete_row = (agent.origin == AcpAgentOrigin::Custom).then(|| {
        let agent_id = agent.id.clone();
        div().child(button(
            cx,
            BtnKind::Danger,
            "acp-delete",
            "删除",
            t,
            cx.listener(move |daemon, _, _, cx| {
                send_config(
                    daemon,
                    ConfigRequest::DeleteAcpAgent {
                        agent_id: agent_id.clone(),
                    },
                );
                daemon.acp_settings.notice = Some(format!("已删除 ACP Agent `{agent_id}`"));
                if daemon.acp_settings.editing_id.as_deref() == Some(agent_id.as_str()) {
                    daemon.acp_settings.cancel();
                }
                cx.notify();
            }),
        ))
    });

    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(test_row)
        .child(toggle_row)
        .child(edit_row)
        .children(delete_row)
}

fn agent_for_edit(daemon: &DaemonStore, agent_id: &str) -> AcpAgentView {
    daemon
        .acp_agents
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
        .unwrap_or_else(|| AcpAgentView {
            id: agent_id.to_string(),
            display_name: agent_id.to_string(),
            command: agent_id.to_string(),
            args: Vec::new(),
            env: Vec::new(),
            enabled: true,
            origin: AcpAgentOrigin::Custom,
            availability: AcpAvailability::NotFound,
            last_probe: None,
        })
}

fn agent_card(
    agent: &AcpAgentView,
    probing: bool,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> AnyElement {
    let origin_label = match agent.origin {
        AcpAgentOrigin::Preset => "预设",
        AcpAgentOrigin::Custom => "自定义",
    };
    let command_line = if agent.args.is_empty() {
        agent.command.clone()
    } else {
        format!("{} {}", agent.command, agent.args.join(" "))
    };
    let env_summary = (!agent.env.is_empty()).then(|| {
        format!(
            "环境变量：{}",
            agent
                .env
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    let probe_line = agent.last_probe.as_ref().map(probe_summary);
    let card_id = SharedString::from(format!("acp-agent-{}", agent.id));
    card_padded(t)
        .id(card_id)
        .flex()
        .flex_col()
        .gap_2()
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
                                .child(agent.display_name.clone()),
                        )
                        .child(pill(
                            origin_label,
                            if agent.origin == AcpAgentOrigin::Preset {
                                t.accent
                            } else {
                                t.dim
                            },
                            t,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.faint)
                                .child(format!("id: {}", agent.id)),
                        ),
                )
                .child(availability_badge(agent, t)),
        )
        .child(div().text_xs().text_color(t.dim).child(command_line))
        .children(env_summary.map(|text| div().text_xs().text_color(t.faint).child(text)))
        .children(probe_line.map(|text| div().text_xs().text_color(t.dim).child(text)))
        .child(row_actions(agent, probing, t, cx))
        .into_any_element()
}

fn text_field(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    kind: FormField,
    label: &'static str,
    enabled: bool,
    t: &Palette,
) -> AnyElement {
    let state = daemon.acp_settings.input(kind, window, cx);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.dim)
                .child(label),
        )
        .child(Input::new(&state))
        .when(!enabled, |row| row.opacity(0.6))
        .into_any_element()
}

use crate::acp_state::FormField;

fn form_view(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let creating = daemon.acp_settings.creating;
    let enabled = daemon.acp_settings.enabled;
    // 渲染期禁止把草稿回写进输入框：set_value 会覆盖用户刚输入的文字并重置光标，
    // 且无条件 notify 会驱动重复重绘。同步只在打开表单的按钮回调里做。

    let id_input = text_field(
        daemon,
        window,
        cx,
        FormField::Id,
        "Agent ID（slug，如 my-acp）",
        creating,
        t,
    );
    let name_input = text_field(daemon, window, cx, FormField::Name, "展示名称", true, t);
    let command_input = text_field(
        daemon,
        window,
        cx,
        FormField::Command,
        "可执行文件路径或命令名",
        true,
        t,
    );
    let args_input = text_field(
        daemon,
        window,
        cx,
        FormField::Args,
        "启动参数（空白或换行分隔）",
        true,
        t,
    );
    let env_input = text_field(
        daemon,
        window,
        cx,
        FormField::Env,
        "环境变量（每行 KEY=VALUE）",
        true,
        t,
    );
    let command_row = div()
        .flex()
        .items_end()
        .gap_2()
        .child(command_input)
        .child(button(
            cx,
            BtnKind::Soft,
            "acp-browse-bin",
            "浏览…",
            t,
            cx.listener(|_daemon, _, window, cx| {
                let picker = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("选择 ACP 可执行文件".into()),
                });
                let win = window.window_handle();
                let entity = cx.entity();
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(paths))) = picker.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        let text = path.to_string_lossy().into_owned();
                        let _ = win.update(cx, |_, window, cx| {
                            let _ = entity.update(cx, |daemon, cx| {
                                daemon.acp_settings.command = text.clone();
                                if let Some(input) = daemon.acp_settings.command_input.clone() {
                                    input
                                        .update(cx, |input, cx| input.set_value(&text, window, cx));
                                }
                                cx.notify();
                            });
                            let _ = (window, cx);
                        });
                    }
                })
                .detach();
            }),
        ));
    let enabled_btn = button(
        cx,
        if enabled {
            BtnKind::Soft
        } else {
            BtnKind::Ghost
        },
        "acp-form-enabled",
        if enabled { "已启用" } else { "已停用" },
        t,
        cx.listener(|daemon, _, _, cx| {
            daemon.acp_settings.enabled = !daemon.acp_settings.enabled;
            cx.notify();
        }),
    );
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(RADIUS_CARD))
        .bg(soft(t.accent, 0.05))
        .border_1()
        .border_color(t.border)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(if creating {
                    "添加自定义 ACP Agent"
                } else {
                    "编辑 ACP Agent"
                }),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .items_start()
                .child(id_input)
                .child(name_input),
        )
        .child(command_row)
        .child(args_input)
        .child(env_input)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(enabled_btn)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(button(
                            cx,
                            BtnKind::Ghost,
                            "acp-form-cancel",
                            "取消",
                            t,
                            cx.listener(|daemon, _, _, cx| {
                                daemon.acp_settings.cancel();
                                cx.notify();
                            }),
                        ))
                        .child(button(
                            cx,
                            BtnKind::Primary,
                            "acp-form-save",
                            "保存",
                            t,
                            cx.listener(|daemon, _, _, cx| {
                                read_inputs(daemon, cx);
                                save_form(daemon, cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
}

pub fn render(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let agents = daemon.acp_agents.clone();
    let probing = daemon.acp_settings.probing_id.clone();
    let notice = daemon.acp_settings.notice.clone();
    let form_open = daemon.acp_settings.form_open();

    let header =
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pb_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child("外部 ACP Agent"),
                    )
                    .child(div().text_xs().text_color(t.dim).child(
                        "管理本机或自定义的 ACP CLI；每个 Agent 可单独测试握手、启停与编辑。",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(button(
                        cx,
                        BtnKind::Soft,
                        "acp-rescan",
                        "重新扫描本机 CLI",
                        t,
                        cx.listener(|daemon, _, _, cx| rescan(daemon, cx)),
                    ))
                    .child(button(
                        cx,
                        BtnKind::Primary,
                        "acp-add",
                        "添加自定义 ACP",
                        t,
                        cx.listener(|daemon, _, window, cx| {
                            daemon.acp_settings.begin_create();
                            daemon.acp_settings.sync_inputs(window, cx);
                            cx.notify();
                        }),
                    )),
            );

    let mut body = div().flex().flex_col().gap_2().child(header);

    if let Some(notice) = notice {
        body = body.child(
            alert_banner("acp-notice", AlertVariant::Info, None, notice)
                .text_xs()
                .on_close(cx.listener(|daemon, _, _, cx| {
                    daemon.acp_settings.notice = None;
                    cx.notify();
                })),
        );
    }

    if form_open {
        body = body.child(form_view(daemon, window, cx, t));
    }

    if agents.is_empty() {
        body = body.child(
            card_padded(t)
                .flex()
                .items_center()
                .justify_center()
                .py_6()
                .text_sm()
                .text_color(t.dim)
                .child("尚未探测到 ACP Agent；点击「重新扫描本机 CLI」或「添加自定义 ACP」。"),
        );
    } else {
        let probing_ref = probing.as_deref();
        for agent in &agents {
            let is_probing = probing_ref == Some(agent.id.as_str());
            body = body.child(agent_card(agent, is_probing, t, cx));
        }
    }

    body
}

#[cfg(test)]
mod tests {
    /// 红→绿反证：旧 `form_view` 每次渲染都调用 `sync_inputs`，把用户输入的文字
    /// 用旧草稿覆盖（且 `InputState::set_value` 无条件 notify），必红；移除后变绿。
    #[test]
    fn form_view_never_syncs_inputs_during_render() {
        let source = include_str!("acp_settings_ui.rs");
        let body = source
            .split_once("fn form_view(")
            .and_then(|(_, rest)| rest.split_once("\npub fn render("))
            .map(|(body, _)| body)
            .expect("form_view source");
        assert!(
            !body.contains("sync_inputs"),
            "form_view renders every frame; sync_inputs would overwrite user-typed text"
        );
    }
}
