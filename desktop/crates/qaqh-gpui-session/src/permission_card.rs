//! 结构化权限审批底部停靠卡片（ADR-0088 S5 + MD3E 授权原语，零全屏遮罩）：
//! - 严格消费后端下发的 `choices`，前端绝不自行猜测决策；
//! - 宽槽（≥ 480px）紧凑横向连体胶囊，窄槽（< 480px）Android 16 纵向全宽堆叠。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, Window, div};
use qaqh_gpui_kit::consent::{
    ConsentAction, ConsentBadge, ConsentTone, connected_pill_group, consent_badge_view,
    consent_details_panel, consent_details_toggle, consent_sheet, consent_tag,
};
use qaqh_gpui_kit::kit::CONSENT_WIDE_BREAKPOINT;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{
    ChoiceTone, CommandInteractionResolution, InteractionView, PermissionDecisionKind,
    PermissionGrantScope, PermissionRequestView,
};

use crate::store::SessionStore;

pub(crate) fn choice_resolution(
    decision: PermissionDecisionKind,
) -> Option<CommandInteractionResolution> {
    match decision {
        PermissionDecisionKind::Approved => Some(CommandInteractionResolution::Approve {
            scope: PermissionGrantScope::Once,
        }),
        PermissionDecisionKind::ApprovedForSession => Some(CommandInteractionResolution::Approve {
            scope: PermissionGrantScope::Session,
        }),
        PermissionDecisionKind::ApprovedAlways => Some(CommandInteractionResolution::Approve {
            scope: PermissionGrantScope::Persistent,
        }),
        PermissionDecisionKind::Rejected => Some(CommandInteractionResolution::Reject {
            text: String::new(),
        }),
        PermissionDecisionKind::Answered | PermissionDecisionKind::Dismissed => None,
    }
}

pub(crate) fn capability_label(category: &str) -> &str {
    let trimmed = category.trim();
    if trimmed.eq_ignore_ascii_case("write") {
        "写入权限"
    } else if trimmed.eq_ignore_ascii_case("read") {
        "读取权限"
    } else if trimmed.eq_ignore_ascii_case("exec") {
        "命令执行"
    } else if trimmed.eq_ignore_ascii_case("net") {
        "网络访问"
    } else {
        trimmed
    }
}

pub(crate) fn risk_label(risk: &str) -> &str {
    let trimmed = risk.trim();
    if trimmed.eq_ignore_ascii_case("high") {
        "高风险"
    } else if trimmed.eq_ignore_ascii_case("medium") {
        "中风险"
    } else if trimmed.eq_ignore_ascii_case("low") {
        "低风险"
    } else {
        trimmed
    }
}

fn category_icon(category: &str) -> IconName {
    let trimmed = category.trim();
    if trimmed.eq_ignore_ascii_case("exec") {
        IconName::Terminal
    } else if trimmed.eq_ignore_ascii_case("write") {
        IconName::FilePen
    } else if trimmed.eq_ignore_ascii_case("read") {
        IconName::FileCode
    } else if trimmed.eq_ignore_ascii_case("net") {
        IconName::Globe
    } else {
        IconName::Shield
    }
}

fn map_tone(tone: ChoiceTone) -> ConsentTone {
    match tone {
        ChoiceTone::Primary => ConsentTone::Primary,
        ChoiceTone::Tonal => ConsentTone::Tonal,
        ChoiceTone::Subtle => ConsentTone::Subtle,
        ChoiceTone::Danger => ConsentTone::Danger,
    }
}

pub(crate) fn render_details(permission: &PermissionRequestView, t: &Palette) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();
    let intent = permission
        .justification
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let r = permission.reason.trim();
            (!r.is_empty()).then_some(r)
        });
    if let Some(intent) = intent {
        rows.push(
            div()
                .text_xs()
                .text_color(t.text)
                .child(SharedString::from(format!("理由：{intent}")))
                .into_any_element(),
        );
    }

    if !permission.paths.is_empty() {
        rows.push(
            div()
                .text_xs()
                .text_color(t.dim)
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .child(SharedString::from(permission.paths.join("\n")))
                .into_any_element(),
        );
    }

    let consequence = permission.consequence.trim();
    if !consequence.is_empty() {
        rows.push(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(consequence.to_owned()))
                .into_any_element(),
        );
    }

    if let Some(summary) = permission
        .action_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        rows.push(
            div()
                .text_xs()
                .text_color(t.faint)
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .child(SharedString::from(format!("命令：{summary}")))
                .into_any_element(),
        );
    }

    rows
}

/// 渲染 MD3E 底部停靠权限审批卡片。
pub(crate) fn render_card(
    interaction: &InteractionView,
    slot_width: f32,
    expanded: bool,
    pager: Option<AnyElement>,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let wide = slot_width >= CONSENT_WIDE_BREAKPOINT;
    let stacked = !wide;
    let interaction_id = interaction.interaction_id.clone();
    let uid = interaction.interaction_id.as_str().to_owned();
    let permission = interaction.permission.as_ref();

    let risk_key = permission
        .map(|p| p.risk.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let risk_color = match risk_key.as_str() {
        "high" => t.bad,
        "medium" => t.warn,
        _ => t.accent,
    };
    let risk_text = permission.map(|p| risk_label(&p.risk)).unwrap_or("");
    let cap_text = permission
        .map(|p| capability_label(&p.category))
        .unwrap_or("操作确认");
    let badge = ConsentBadge::Single {
        icon: permission
            .map(|p| category_icon(&p.category))
            .unwrap_or(IconName::Shield),
        accent: risk_color,
    };

    let detail_rows = permission
        .map(|p| render_details(p, t))
        .unwrap_or_default();
    let has_details = !detail_rows.is_empty();
    let subtitle = permission
        .and_then(|p| {
            p.action_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    p.justification
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| p.paths.first().map(String::as_str))
        })
        .unwrap_or(interaction.body.as_str())
        .to_owned();

    let mut actions = Vec::new();
    for (choice_index, choice) in interaction.choices.iter().enumerate() {
        let Some(resolution) = choice_resolution(choice.decision) else {
            continue;
        };
        let target = interaction_id.clone();
        let on_click = cx.listener(move |store: &mut SessionStore, _, _, cx| {
            store.respond_interaction(&target, resolution.clone());
            cx.notify();
        });
        actions.push(ConsentAction {
            id: SharedString::from(format!("{uid}-choice-{choice_index}")),
            label: SharedString::from(choice.label.clone()),
            icon: match choice.decision {
                PermissionDecisionKind::Rejected => Some(IconName::X),
                PermissionDecisionKind::ApprovedAlways => Some(IconName::Shield),
                PermissionDecisionKind::Approved | PermissionDecisionKind::ApprovedForSession => {
                    Some(IconName::Check)
                }
                _ => None,
            },
            tone: map_tone(choice.tone),
            disabled: false,
            tooltip: None,
            on_click: Box::new(on_click),
        });
    }

    let toggle = has_details.then(|| {
        let id_for_toggle = interaction_id.clone();
        consent_details_toggle(
            SharedString::from(format!("perm-toggle-{uid}")),
            if expanded { "收起详情" } else { "详情" },
            expanded,
            t,
            cx.listener(move |store, _, _, cx| {
                if !store.consent_expanded.remove(&id_for_toggle) {
                    store.consent_expanded.insert(id_for_toggle.clone());
                }
                cx.notify();
            }),
        )
    });

    let details_panel = has_details
        .then(|| {
            consent_details_panel(
                SharedString::from(format!("perm-details-{uid}")),
                expanded,
                detail_rows,
                t,
                window,
                cx,
            )
        })
        .flatten();

    let title_text = if interaction.title.trim().is_empty() {
        cap_text.to_owned()
    } else {
        interaction.title.clone()
    };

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
                                            .child(SharedString::from(title_text)),
                                    )
                                    .when(!risk_text.is_empty(), |el| {
                                        el.child(consent_tag(risk_text, risk_color))
                                    }),
                            )
                            .when(!subtitle.is_empty(), |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(t.dim)
                                        .child(SharedString::from(subtitle)),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(pager)
                    .children(toggle),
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
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(SharedString::from(title_text)),
                    )
                    .when(!risk_text.is_empty(), |el| {
                        el.child(consent_tag(risk_text, risk_color))
                    }),
            )
            .when(!subtitle.is_empty(), |el| {
                el.child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(subtitle)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(pager)
                    .children(toggle),
            )
    };

    let edge = matches!(risk_key.as_str(), "high" | "medium").then_some(risk_color);
    consent_sheet(t, edge)
        .p_3()
        .gap_2p5()
        .child(header)
        .children(details_panel)
        .when(!actions.is_empty(), |el| {
            el.child(connected_pill_group(actions, stacked, t))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_capability_and_risk_labels() {
        assert_eq!(capability_label("write"), "写入权限");
        assert_eq!(capability_label("read"), "读取权限");
        assert_eq!(capability_label("exec"), "命令执行");
        assert_eq!(capability_label("net"), "网络访问");
        assert_eq!(capability_label("custom"), "custom");

        assert_eq!(risk_label("high"), "高风险");
        assert_eq!(risk_label("medium"), "中风险");
        assert_eq!(risk_label("low"), "低风险");
    }

    #[test]
    fn maps_permission_choices_to_scopes() {
        assert!(matches!(
            choice_resolution(PermissionDecisionKind::Approved),
            Some(CommandInteractionResolution::Approve {
                scope: PermissionGrantScope::Once
            })
        ));
        assert!(matches!(
            choice_resolution(PermissionDecisionKind::ApprovedForSession),
            Some(CommandInteractionResolution::Approve {
                scope: PermissionGrantScope::Session
            })
        ));
        assert!(matches!(
            choice_resolution(PermissionDecisionKind::ApprovedAlways),
            Some(CommandInteractionResolution::Approve {
                scope: PermissionGrantScope::Persistent
            })
        ));
        assert!(matches!(
            choice_resolution(PermissionDecisionKind::Rejected),
            Some(CommandInteractionResolution::Reject { .. })
        ));
        assert!(choice_resolution(PermissionDecisionKind::Answered).is_none());
        assert!(choice_resolution(PermissionDecisionKind::Dismissed).is_none());
    }

    #[test]
    fn maps_choice_tone_to_consent_tone() {
        assert_eq!(map_tone(ChoiceTone::Primary), ConsentTone::Primary);
        assert_eq!(map_tone(ChoiceTone::Tonal), ConsentTone::Tonal);
        assert_eq!(map_tone(ChoiceTone::Subtle), ConsentTone::Subtle);
        assert_eq!(map_tone(ChoiceTone::Danger), ConsentTone::Danger);
    }
}
