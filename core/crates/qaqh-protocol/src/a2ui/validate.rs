//! A2UI v1.0 `validate` 模块（`ADR-0070`）。

use crate::a2ui::error::A2uiError;
use crate::a2ui::model::*;
use crate::a2ui::pointer::JsonPointer;
use crate::a2ui::{MAX_TEXT_BYTES, MAX_TREE_DEPTH};

use std::collections::{BTreeMap, HashSet};

pub(crate) fn check_text_len(field: &str, text: &str) -> Result<(), A2uiError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(A2uiError::TextBudgetExceeded {
            field: field.to_owned(),
            bytes: text.len(),
            max: MAX_TEXT_BYTES,
        });
    }
    Ok(())
}

pub(crate) fn validate_component(component: &A2uiComponent) -> Result<(), A2uiError> {
    if component.id.trim().is_empty() {
        return Err(A2uiError::ForbiddenPayload("component id must not be empty".into()));
    }
    check_text_len("component.id", &component.id)?;

    match &component.kind {
        A2uiComponentKind::Column { .. }
        | A2uiComponentKind::Row { .. }
        | A2uiComponentKind::List { .. }
        | A2uiComponentKind::Divider { .. } => Ok(()),
        A2uiComponentKind::Card {
            title, subtitle, ..
        } => {
            if let Some(t) = title {
                validate_bound_string("card.title", t)?;
            }
            if let Some(s) = subtitle {
                validate_bound_string("card.subtitle", s)?;
            }
            Ok(())
        }
        A2uiComponentKind::Tabs {
            tabs,
            selected_index,
        } => {
            for tab in tabs {
                check_text_len("tab.id", &tab.id)?;
                validate_bound_string("tab.label", &tab.label)?;
            }
            if let Some(path) = selected_index {
                JsonPointer::parse(path)?;
            }
            Ok(())
        }
        A2uiComponentKind::Text { text, .. } => validate_bound_string("text.text", text),
        A2uiComponentKind::Badge { text, .. } => validate_bound_string("badge.text", text),
        A2uiComponentKind::Progress { value, label, .. } => {
            validate_bound_number(value)?;
            if let Some(l) = label {
                validate_bound_string("progress.label", l)?;
            }
            Ok(())
        }
        A2uiComponentKind::Table {
            columns,
            rows_path,
            static_rows,
        } => {
            for col in columns {
                check_text_len("table.column.header", &col.header)?;
            }
            if let Some(p) = rows_path {
                JsonPointer::parse(p)?;
            }
            for row in static_rows {
                for (k, v) in row {
                    check_text_len("table.row.key", k)?;
                    v.validate_text_budgets("table.row")?;
                }
            }
            Ok(())
        }
        A2uiComponentKind::Button {
            label,
            disabled,
            action,
            ..
        } => {
            validate_bound_string("button.label", label)?;
            validate_bound_bool(disabled)?;
            validate_action(action.as_ref())
        }
        A2uiComponentKind::TextField {
            value,
            label,
            placeholder,
            disabled,
            on_submit,
            ..
        } => {
            validate_bound_string("text_field.value", value)?;
            if let Some(l) = label {
                validate_bound_string("text_field.label", l)?;
            }
            if let Some(p) = placeholder {
                check_text_len("text_field.placeholder", p)?;
            }
            validate_bound_bool(disabled)?;
            validate_action(on_submit.as_ref())
        }
        A2uiComponentKind::CheckBox {
            checked,
            label,
            disabled,
            on_change,
        } => {
            validate_bound_bool(checked)?;
            validate_bound_string("checkbox.label", label)?;
            validate_bound_bool(disabled)?;
            validate_action(on_change.as_ref())
        }
        A2uiComponentKind::ChoicePicker {
            options,
            selected,
            label,
            disabled,
            on_change,
            ..
        } => {
            for opt in options {
                check_text_len("choice.label", &opt.label)?;
                if let Some(d) = &opt.description {
                    check_text_len("choice.description", d)?;
                }
            }
            validate_bound_strings(selected)?;
            if let Some(l) = label {
                validate_bound_string("choice.label", l)?;
            }
            validate_bound_bool(disabled)?;
            validate_action(on_change.as_ref())
        }
    }
}

pub(crate) fn validate_component_tree(
    root_id: &str,
    components: &BTreeMap<String, A2uiComponent>,
) -> Result<(), A2uiError> {
    if !components.contains_key(root_id) {
        return Err(A2uiError::MissingRoot(root_id.to_owned()));
    }
    let mut visiting = HashSet::new();
    dfs_validate(root_id, 1, components, &mut visiting, false)
}

/// 流式渐进树校验：允许根节点或子节点暂未到达，但仍强制深度上限与环路检测。
pub(crate) fn validate_component_tree_streaming(
    root_id: &str,
    components: &BTreeMap<String, A2uiComponent>,
) -> Result<(), A2uiError> {
    if !components.contains_key(root_id) {
        return Ok(());
    }
    let mut visiting = HashSet::new();
    dfs_validate(root_id, 1, components, &mut visiting, true)
}

fn validate_bound_string(field: &str, bound: &BoundString) -> Result<(), A2uiError> {
    match bound {
        BoundString::Literal(s) => check_text_len(field, s),
        BoundString::Path(p) => {
            JsonPointer::parse(p)?;
            Ok(())
        }
    }
}

fn validate_bound_bool(bound: &BoundBool) -> Result<(), A2uiError> {
    if let BoundBool::Path(p) = bound {
        JsonPointer::parse(p)?;
    }
    Ok(())
}

fn validate_bound_number(bound: &BoundNumber) -> Result<(), A2uiError> {
    if let BoundNumber::Path(p) = bound {
        JsonPointer::parse(p)?;
    }
    Ok(())
}

fn validate_bound_strings(bound: &BoundStrings) -> Result<(), A2uiError> {
    match bound {
        BoundStrings::Literal(items) => {
            for item in items {
                check_text_len("selected", item)?;
            }
        }
        BoundStrings::Path(p) => {
            JsonPointer::parse(p)?;
        }
    }
    Ok(())
}

fn validate_action(action: Option<&A2uiAction>) -> Result<(), A2uiError> {
    let Some(action) = action else {
        return Ok(());
    };
    if action.name.trim().is_empty() {
        return Err(A2uiError::ForbiddenPayload("action name must not be empty".into()));
    }
    for param in &action.context {
        match &param.value {
            A2uiBoundValue::Literal(v) => v.validate_text_budgets(&param.key)?,
            A2uiBoundValue::Path(p) => {
                JsonPointer::parse(p)?;
            }
        }
    }
    Ok(())
}

fn dfs_validate<'a>(
    id: &'a str,
    depth: usize,
    components: &'a BTreeMap<String, A2uiComponent>,
    visiting: &mut HashSet<&'a str>,
    allow_missing_children: bool,
) -> Result<(), A2uiError> {
    if depth > MAX_TREE_DEPTH {
        return Err(A2uiError::DepthExceeded {
            component_id: id.to_owned(),
            depth,
            max: MAX_TREE_DEPTH,
        });
    }
    if !visiting.insert(id) {
        return Err(A2uiError::CycleDetected {
            component_id: id.to_owned(),
        });
    }

    let comp = components
        .get(id)
        .ok_or_else(|| A2uiError::MissingRoot(id.to_owned()))?;
    for child_id in comp.child_ids() {
        if !components.contains_key(child_id) {
            if allow_missing_children {
                continue;
            }
            return Err(A2uiError::MissingComponent {
                parent: id.to_owned(),
                child: child_id.to_owned(),
            });
        }
        dfs_validate(
            child_id,
            depth + 1,
            components,
            visiting,
            allow_missing_children,
        )?;
    }

    visiting.remove(id);
    Ok(())
}
