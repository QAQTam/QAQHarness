//! 结构化权限审批详情卡片渲染（ADR-0088 S5，严格遵守 `DESIGN-LAW.md`）。

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, SharedString, div};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{
    CommandInteractionResolution, PermissionDecisionKind, PermissionGrantScope,
    PermissionRequestView,
};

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

pub(crate) fn render_details(permission: &PermissionRequestView, t: &Palette) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();
    let risk_color = match permission.risk.trim().to_ascii_lowercase().as_str() {
        "high" => t.bad,
        "medium" => t.warn,
        _ => t.dim,
    };

    let mut header = vec![capability_label(&permission.category).to_owned()];
    let risk = risk_label(&permission.risk);
    if !risk.is_empty() {
        header.push(risk.to_owned());
    }
    rows.push(
        div()
            .text_xs()
            .text_color(risk_color)
            .child(SharedString::from(header.join(" · ")))
            .into_any_element(),
    );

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
                .text_color(t.faint)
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
        assert!(choice_resolution(PermissionDecisionKind::Dismissed).is_none());
    }
}
