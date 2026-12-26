use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, FontWeight, SharedString, Window, div, px};
use qaqh_config_schema::profile::ModelDef;
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CHIP, RADIUS_CONTROL, button, card_padded, pill};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{ConfigRequest, JsonText, ProbedModelView};

use crate::daemon::DaemonStore;

pub struct ModelProbeState {
    pub provider_id: String,
    pub provider_name: String,
    pub revision: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub models: Vec<ProbedModelView>,
    pub selected: BTreeSet<String>,
    pub filter: Entity<InputState>,
}

impl ModelProbeState {
    pub fn apply_response(&mut self, provider_id: String, models: Vec<ProbedModelView>) {
        if self.provider_id != provider_id {
            return;
        }
        self.loading = false;
        self.error = None;
        self.selected.clear();
        for m in &models {
            if !m.already_configured {
                self.selected.insert(m.id.clone());
            }
        }
        self.models = models;
    }

    pub fn apply_error(&mut self, error: String) {
        self.loading = false;
        self.error = Some(error);
    }
}

pub fn open(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    revision: u64,
    provider_id: String,
    provider_name: String,
) {
    let filter = cx.new(|cx| InputState::new(window, cx).placeholder("筛选模型 ID 或名称…"));
    cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify())
        .detach();
    daemon.last_operation = None;
    daemon.settings_form = None;
    daemon.model_probe = Some(ModelProbeState {
        provider_id: provider_id.clone(),
        provider_name,
        revision,
        loading: true,
        error: None,
        models: Vec::new(),
        selected: BTreeSet::new(),
        filter,
    });
    let _ = daemon
        .requests
        .unbounded_send(BridgeRequest::Config(ConfigRequest::ProbeProviderModels {
            provider_id,
        }));
}

fn retry(daemon: &mut DaemonStore) {
    let Some(state) = daemon.model_probe.as_mut() else {
        return;
    };
    state.loading = true;
    state.error = None;
    let provider_id = state.provider_id.clone();
    let _ = daemon
        .requests
        .unbounded_send(BridgeRequest::Config(ConfigRequest::ProbeProviderModels {
            provider_id,
        }));
}

fn probed_to_model_payload(view: &ProbedModelView) -> serde_json::Value {
    let mut model = ModelDef::default();
    model.display_name = view.display_name.clone();
    if let Some(ctx) = view.context_window {
        model.context_window = ctx;
    }
    if let Some(max_out) = view.max_output_tokens {
        model.max_output_tokens = max_out;
    }
    model.enabled = true;
    if let Some(tool_calls) = view.tool_calls {
        model.capabilities.tool_calls = tool_calls;
    }
    if let Some(image_input) = view.image_input {
        model.capabilities.image_input = image_input;
    }
    if let Some(reasoning) = view.reasoning {
        model.capabilities.reasoning = reasoning;
    }
    if !view.reasoning_levels.is_empty() {
        model.reasoning_levels = view.reasoning_levels.clone();
        model.capabilities.reasoning = true;
    }
    if let Some(default_effort) = &view.default_reasoning_effort {
        model.defaults.reasoning_effort = Some(default_effort.clone());
        model.capabilities.reasoning = true;
    }
    let mut payload = serde_json::to_value(&model).expect("ModelDef 序列化不可能失败");
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("id".into(), serde_json::Value::String(view.id.clone()));
    }
    payload
}

fn token_label(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

pub fn render(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let Some(state) = daemon.model_probe.as_ref() else {
        return div();
    };
    let query = state.filter.read(cx).value().trim().to_ascii_lowercase();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .pb_3()
        .border_b_1()
        .border_color(t.border_subtle)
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
                        .child(SharedString::from(format!(
                            "探测模型 · {}",
                            state.provider_name
                        ))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.faint)
                        .child(SharedString::from(state.provider_id.clone())),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id("model-probe-retry")
                        .p_1p5()
                        .rounded(px(RADIUS_CHIP))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .tooltip(|win, cx| Tooltip::new("重新探测").build(win, cx))
                        .on_click(cx.listener(|daemon, _, _, cx| {
                            retry(daemon);
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        ),
                )
                .child(button(
                    cx,
                    BtnKind::Ghost,
                    "model-probe-back",
                    "返回",
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        daemon.model_probe = None;
                        cx.notify();
                    }),
                )),
        );

    let mut body = div().flex().flex_col().gap_3().child(header);

    if state.loading {
        body = body.child(
            div()
                .py_6()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(t.dim)
                .child("正在请求上游 /models…"),
        );
        return card_padded(t).child(body);
    }

    if let Some(error) = &state.error {
        body = body
            .child(
                div()
                    .p_3()
                    .rounded(px(RADIUS_CONTROL))
                    .border_1()
                    .border_color(t.border_subtle)
                    .bg(t.surface_subtle)
                    .text_xs()
                    .text_color(t.bad)
                    .child(SharedString::from(error.clone())),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button(
                        cx,
                        BtnKind::Soft,
                        "model-probe-retry-btn",
                        "重试",
                        t,
                        cx.listener(|daemon, _, _, cx| {
                            retry(daemon);
                            cx.notify();
                        }),
                    )),
            );
        return card_padded(t).child(body);
    }

    let visible: Vec<&ProbedModelView> = state
        .models
        .iter()
        .filter(|m| {
            if query.is_empty() {
                return true;
            }
            m.id.to_ascii_lowercase().contains(&query)
                || m.display_name
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&query))
        })
        .collect();

    let toolbar = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().flex_1().child(Input::new(&state.filter).small()))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(t.faint)
                        .child(SharedString::from(format!(
                            "已选 {} / {}",
                            state.selected.len(),
                            state.models.len()
                        ))),
                )
                .child(button(
                    cx,
                    BtnKind::Ghost,
                    "model-probe-select-new",
                    "全选未添加",
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        if let Some(st) = daemon.model_probe.as_mut() {
                            for m in &st.models {
                                if !m.already_configured {
                                    st.selected.insert(m.id.clone());
                                }
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(button(
                    cx,
                    BtnKind::Ghost,
                    "model-probe-clear",
                    "清空",
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        if let Some(st) = daemon.model_probe.as_mut() {
                            st.selected.clear();
                        }
                        cx.notify();
                    }),
                )),
        );

    let mut list = div()
        .id("model-probe-list")
        .flex()
        .flex_col()
        .max_h(px(360.))
        .overflow_y_scroll()
        .border_1()
        .border_color(t.border_subtle)
        .rounded(px(RADIUS_CONTROL));

    if visible.is_empty() {
        list = list.child(
            div()
                .px_4()
                .py_6()
                .text_xs()
                .text_color(t.faint)
                .child(if state.models.is_empty() {
                    "上游未返回任何可用模型"
                } else {
                    "无匹配模型"
                }),
        );
    } else {
        for (idx, model) in visible.iter().enumerate() {
            let checked = state.selected.contains(&model.id);
            let id_toggle = model.id.clone();
            let mut meta = div().flex().items_center().gap_1p5().flex_shrink_0();
            if let Some(ctx) = model.context_window {
                meta = meta.child(pill(&token_label(ctx), t.dim, t));
            }
            if model.image_input == Some(true) {
                meta = meta.child(
                    div()
                        .id(SharedString::from(format!("probe-img-{idx}")))
                        .tooltip(|win, cx| Tooltip::new("支持图片输入").build(win, cx))
                        .child(
                            Icon::new(IconName::Image)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        ),
                );
            }
            if !model.reasoning_levels.is_empty() {
                let levels = model.reasoning_levels.join("/");
                meta = meta.child(
                    div()
                        .text_xs()
                        .text_color(t.faint)
                        .child(SharedString::from(levels)),
                );
            }
            if model.already_configured {
                meta = meta.child(pill("已添加", t.ok, t));
            }

            let row = div()
                .id(SharedString::from(format!("model-probe-row-{idx}")))
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .cursor_pointer()
                .when(idx > 0, |d| d.border_t_1().border_color(t.border_subtle))
                .bg(if checked { t.selected } else { t.card })
                .hover(|s| s.bg(t.hover))
                .on_click(cx.listener(move |daemon, _, _, cx| {
                    if let Some(st) = daemon.model_probe.as_mut() {
                        if !st.selected.remove(&id_toggle) {
                            st.selected.insert(id_toggle.clone());
                        }
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .w(px(16.))
                                .h(px(16.))
                                .flex_shrink_0()
                                .rounded(px(RADIUS_CHIP))
                                .border_1()
                                .border_color(if checked { t.accent } else { t.border })
                                .bg(if checked { t.accent } else { t.card })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(checked, |d| {
                                    d.child(
                                        Icon::new(IconName::Check)
                                            .with_size(Size::XSmall)
                                            .text_color(t.on_accent),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text)
                                        .truncate()
                                        .child(SharedString::from(model.id.clone())),
                                )
                                .when_some(model.display_name.as_ref(), |d, name| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(t.faint)
                                            .truncate()
                                            .child(SharedString::from(name.clone())),
                                    )
                                }),
                        ),
                )
                .child(meta);
            list = list.child(row);
        }
    }

    let selected_count = state.selected.len();
    let import_label: &'static str = if selected_count == 0 {
        "导入已选"
    } else {
        "导入已选模型"
    };
    let footer = div()
        .flex()
        .items_center()
        .justify_between()
        .pt_2()
        .child(
            div()
                .text_xs()
                .text_color(t.faint)
                .child(SharedString::from(if selected_count > 0 {
                    format!("将原子写入 {selected_count} 个模型（已有同名项会更新元数据）")
                } else {
                    "勾选要导入的模型".to_string()
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(button(
                    cx,
                    BtnKind::Ghost,
                    "model-probe-cancel",
                    "取消",
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        daemon.model_probe = None;
                        cx.notify();
                    }),
                ))
                .child(button(
                    cx,
                    BtnKind::Primary,
                    "model-probe-import",
                    import_label,
                    t,
                    cx.listener(|daemon, _, _, cx| {
                        let Some(st) = daemon.model_probe.as_ref() else {
                            return;
                        };
                        let payloads: Vec<serde_json::Value> = st
                            .models
                            .iter()
                            .filter(|m| st.selected.contains(&m.id))
                            .map(probed_to_model_payload)
                            .collect();
                        if payloads.is_empty() {
                            daemon.last_operation = Some("请至少勾选一个模型".into());
                            cx.notify();
                            return;
                        }
                        let provider_id = st.provider_id.clone();
                        let expected_revision = daemon
                            .providers
                            .as_deref()
                            .map(|c| c.revision)
                            .unwrap_or(st.revision);
                        let raw = serde_json::to_string(&payloads)
                            .expect("Vec<Value> 序列化不可能失败");
                        let _ = daemon.requests.unbounded_send(BridgeRequest::Config(
                            ConfigRequest::UpsertProviderModelsBatch {
                                provider_id,
                                models: JsonText::new(raw),
                                expected_revision,
                            },
                        ));
                        daemon.model_probe = None;
                        cx.notify();
                    }),
                )),
        );

    card_padded(t).child(body.child(toolbar).child(list).child(footer))
}
