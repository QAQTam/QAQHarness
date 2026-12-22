
use std::collections::BTreeMap;

use qaqh_protocol::a2ui::{
    A2uiAction, A2uiActionParam, A2uiAlign, A2uiBoundValue, A2uiButtonVariant, A2uiCallerPolicy,
    A2uiChoiceOption, A2uiComponent, A2uiComponentKind, A2uiDirection, A2uiFunctionDecl,
    A2uiNumber, A2uiTabItem, A2uiTableColumn, A2uiTextVariant, A2uiTone, A2uiValue, BoundBool,
    BoundNumber, BoundString, BoundStrings, MAX_COMPONENTS_PER_SURFACE, MAX_DATA_MODEL_BYTES,
    MAX_TEXT_BYTES, estimate_value_bytes,
};
use serde_json::Value;

use super::compile::A2uiEntryError;
use super::pointer::validate_pointer;

fn err(detail: impl Into<String>, hint: impl Into<String>) -> A2uiEntryError {
    A2uiEntryError { detail: detail.into(), hint: hint.into() }
}

pub(super) fn json_to_a2ui(value: &Value) -> Result<A2uiValue, A2uiEntryError> {
    match value {
        Value::Null => Ok(A2uiValue::Null),
        Value::Bool(b) => Ok(A2uiValue::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(A2uiValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(err("non-finite number in A2UI payload", "Use finite JSON numbers only."));
                }
                Ok(A2uiValue::Float(A2uiNumber::new(f)))
            } else {
                Err(err("unsupported JSON number", "Use i64-range integers or finite floats."))
            }
        }
        Value::String(s) => Ok(A2uiValue::String(s.clone())),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_a2ui(item)?);
            }
            Ok(A2uiValue::Array(out))
        }
        Value::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), json_to_a2ui(v)?);
            }
            Ok(A2uiValue::Object(out))
        }
    }
}

pub(super) fn parse_data_model(value: Option<&Value>) -> Result<A2uiValue, A2uiEntryError> {
    match value {
        None | Some(Value::Null) => Ok(A2uiValue::object()),
        Some(v) => {
            let dm = json_to_a2ui(v)?;
            if estimate_value_bytes(&dm) > MAX_DATA_MODEL_BYTES {
                return Err(err("dataModel exceeds 256 KiB budget", "Shrink the DataModel payload."));
            }
            Ok(dm)
        }
    }
}

pub(super) fn parse_function(item: &Value) -> Result<A2uiFunctionDecl, A2uiEntryError> {
    let obj = item.as_object().ok_or_else(|| {
        err("function declaration must be an object", "Use { name, description, allowedCallers }.")
    })?;
    let name = req_str(obj, "name")?.to_string();
    let description = req_str(obj, "description")?.to_string();
    let allowed_callers = match obj.get("allowedCallers").and_then(Value::as_str).unwrap_or("agent") {
        "agent" | "AgentOnly" => A2uiCallerPolicy::AgentOnly,
        "renderer" | "RendererOnly" => A2uiCallerPolicy::RendererOnly,
        "both" | "RendererOrAgent" => A2uiCallerPolicy::RendererOrAgent,
        other => return Err(err(format!("unknown allowedCallers `{other}`"), "Use agent, renderer, or both.")),
    };
    Ok(A2uiFunctionDecl { name, description, allowed_callers })
}

pub(super) fn parse_functions(value: Option<&Value>) -> Result<Vec<A2uiFunctionDecl>, A2uiEntryError> {
    let Some(value) = value else { return Ok(Vec::new()); };
    if value.is_null() { return Ok(Vec::new()); }
    let items = value.as_array().ok_or_else(|| {
        err("functions must be an array", "Provide functions as an array of declarations.")
    })?;
    let mut functions = Vec::with_capacity(items.len());
    for item in items {
        functions.push(parse_function(item)?);
    }
    Ok(functions)
}

pub(super) fn parse_components(value: Option<&Value>) -> Result<Vec<A2uiComponent>, A2uiEntryError> {
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        err("components must be an array", "Provide components as a JSON array.")
    })?;
    if items.len() > MAX_COMPONENTS_PER_SURFACE {
        return Err(err(
            format!("component count {} exceeds budget {MAX_COMPONENTS_PER_SURFACE}", items.len()),
            "Reduce components per surface.",
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(parse_component(item)?);
    }
    Ok(out)
}

pub(super) fn parse_component(value: &Value) -> Result<A2uiComponent, A2uiEntryError> {
    let obj = value.as_object().ok_or_else(|| err("component must be an object", "Provide { id, type, ... }."))?;
    let id = req_str(obj, "id")?.to_string();
    let kind = req_str(obj, "type")?.to_string();
    let component_kind = match kind.as_str() {
        "Column" => A2uiComponentKind::Column {
            children: req_strings(obj, "children")?,
            gap: opt_u16(obj, "gap")?,
            align: parse_align(obj.get("align"))?,
        },
        "Row" => A2uiComponentKind::Row {
            children: req_strings(obj, "children")?,
            gap: opt_u16(obj, "gap")?,
            align: parse_align(obj.get("align"))?,
        },
        "Card" => A2uiComponentKind::Card {
            title: parse_bound_string_opt(obj.get("title"))?,
            subtitle: parse_bound_string_opt(obj.get("subtitle"))?,
            child: req_str(obj, "child")?.to_string(),
        },
        "List" => A2uiComponentKind::List {
            children: req_strings(obj, "children")?,
            direction: parse_direction(obj.get("direction"), A2uiDirection::Vertical)?,
            gap: opt_u16(obj, "gap")?,
        },
        "Tabs" => A2uiComponentKind::Tabs {
            tabs: parse_tabs(obj.get("tabs"))?,
            selected_index: obj.get("selectedIndex").and_then(Value::as_str).map(str::to_string),
        },
        "Divider" => A2uiComponentKind::Divider {
            orientation: parse_direction(obj.get("orientation"), A2uiDirection::Horizontal)?,
        },
        "Text" => A2uiComponentKind::Text {
            text: parse_bound_string_opt(obj.get("text"))?.ok_or_else(|| {
                err("Text requires `text`", "Provide text as a literal or { path } binding.")
            })?,
            variant: parse_text_variant(obj.get("variant"))?,
        },
        "Badge" => A2uiComponentKind::Badge {
            text: parse_bound_string_opt(obj.get("text"))?.ok_or_else(|| {
                err("Badge requires `text`", "Provide text as a literal or { path } binding.")
            })?,
            tone: parse_tone(obj.get("tone"))?,
        },
        "Progress" => A2uiComponentKind::Progress {
            value: parse_bound_number(obj.get("value"))?.ok_or_else(|| {
                err("Progress requires `value`", "Provide a number or { path } binding.")
            })?,
            max: parse_number_opt(obj.get("max"))?,
            label: parse_bound_string_opt(obj.get("label"))?,
            indeterminate: obj.get("indeterminate").and_then(Value::as_bool).unwrap_or(false),
        },
        "Table" => A2uiComponentKind::Table {
            columns: parse_columns(obj.get("columns"))?,
            rows_path: parse_optional_path(obj.get("rowsPath"))?,
            static_rows: parse_rows(obj.get("rows"))?,
        },
        "Button" => A2uiComponentKind::Button {
            label: parse_bound_string_opt(obj.get("label"))?.ok_or_else(|| {
                err("Button requires `label`", "Provide label as a literal or binding.")
            })?,
            variant: parse_button_variant(obj.get("variant"))?,
            disabled: parse_bound_bool(obj.get("disabled"))?.unwrap_or(BoundBool::Literal(false)),
            action: parse_action_opt(obj.get("action"))?,
        },
        "TextField" => A2uiComponentKind::TextField {
            value: parse_bound_string_opt(obj.get("value"))?.unwrap_or(BoundString::Literal(String::new())),
            label: parse_bound_string_opt(obj.get("label"))?,
            placeholder: obj.get("placeholder").and_then(Value::as_str).map(str::to_string),
            multiline: obj.get("multiline").and_then(Value::as_bool).unwrap_or(false),
            disabled: parse_bound_bool(obj.get("disabled"))?.unwrap_or(BoundBool::Literal(false)),
            on_submit: parse_action_opt(obj.get("onSubmit"))?,
        },
        "CheckBox" => A2uiComponentKind::CheckBox {
            checked: parse_bound_bool(obj.get("checked"))?.unwrap_or(BoundBool::Literal(false)),
            label: parse_bound_string_opt(obj.get("label"))?.ok_or_else(|| {
                err("CheckBox requires `label`", "Provide label as a literal or binding.")
            })?,
            disabled: parse_bound_bool(obj.get("disabled"))?.unwrap_or(BoundBool::Literal(false)),
            on_change: parse_action_opt(obj.get("onChange"))?,
        },
        "ChoicePicker" => A2uiComponentKind::ChoicePicker {
            options: parse_choices(obj.get("options"))?,
            selected: parse_bound_strings(obj.get("selected"))?,
            multiple: obj.get("multiple").and_then(Value::as_bool).unwrap_or(false),
            label: parse_bound_string_opt(obj.get("label"))?,
            disabled: parse_bound_bool(obj.get("disabled"))?.unwrap_or(BoundBool::Literal(false)),
            on_change: parse_action_opt(obj.get("onChange"))?,
        },
        other => {
            return Err(err(
                format!("unknown component type `{other}`"),
                "Use one of the 14 Catalog components: Column, Row, Card, List, Tabs, Divider, Text, Badge, Progress, Table, Button, TextField, CheckBox, ChoicePicker.",
            ));
        }
    };
    Ok(A2uiComponent { id, kind: component_kind })
}

fn parse_text_variant(value: Option<&Value>) -> Result<A2uiTextVariant, A2uiEntryError> {
    match value.and_then(Value::as_str).unwrap_or("body") {
        "body" | "plain" | "Plain" => Ok(A2uiTextVariant::Plain),
        "heading" | "Heading" => Ok(A2uiTextVariant::Heading),
        "caption" | "Caption" => Ok(A2uiTextVariant::Caption),
        "code" | "Code" => Ok(A2uiTextVariant::Code),
        other => Err(err(format!("unknown text variant `{other}`"), "Use body, heading, caption, or code.")),
    }
}

fn parse_tone(value: Option<&Value>) -> Result<A2uiTone, A2uiEntryError> {
    match value.and_then(Value::as_str).unwrap_or("neutral") {
        "neutral" => Ok(A2uiTone::Neutral),
        "accent" | "info" => Ok(A2uiTone::Accent),
        "ok" | "success" => Ok(A2uiTone::Ok),
        "warn" | "warning" => Ok(A2uiTone::Warn),
        "bad" | "danger" | "error" => Ok(A2uiTone::Bad),
        other => Err(err(format!("unknown badge tone `{other}`"), "Use neutral, accent, ok, warn, or bad.")),
    }
}

fn parse_button_variant(value: Option<&Value>) -> Result<A2uiButtonVariant, A2uiEntryError> {
    match value.and_then(Value::as_str).unwrap_or("secondary") {
        "primary" => Ok(A2uiButtonVariant::Primary),
        "secondary" => Ok(A2uiButtonVariant::Secondary),
        "danger" => Ok(A2uiButtonVariant::Danger),
        "ghost" => Ok(A2uiButtonVariant::Ghost),
        other => Err(err(format!("unknown button variant `{other}`"), "Use primary, secondary, danger, or ghost.")),
    }
}

pub(super) fn req_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a str, A2uiEntryError> {
    let text = obj.get(key).and_then(Value::as_str).ok_or_else(|| {
        err(format!("missing string field `{key}`"), format!("Add `{key}` as a non-empty string."))
    })?;
    if text.len() > MAX_TEXT_BYTES {
        return Err(err(format!("field `{key}` exceeds {MAX_TEXT_BYTES} bytes"), "Shorten the string field."));
    }
    Ok(text)
}

fn req_strings(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<String>, A2uiEntryError> {
    let items = obj.get(key).and_then(Value::as_array).ok_or_else(|| {
        err(format!("missing array `{key}`"), format!("Provide `{key}` as an array of component ids."))
    })?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let id = item.as_str().ok_or_else(|| err(format!("`{key}` entries must be strings"), "Use component id strings."))?;
        out.push(id.to_string());
    }
    Ok(out)
}

fn opt_u16(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u16>, A2uiEntryError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|n| u16::try_from(n).ok()).map(Some)
            .ok_or_else(|| err(format!("`{key}` must be a u16"), "Use a small non-negative integer.")),
    }
}

fn parse_align(value: Option<&Value>) -> Result<Option<A2uiAlign>, A2uiEntryError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match s.as_str() {
            "start" | "Start" => Ok(Some(A2uiAlign::Start)),
            "center" | "Center" => Ok(Some(A2uiAlign::Center)),
            "end" | "End" => Ok(Some(A2uiAlign::End)),
            "stretch" | "Stretch" => Ok(Some(A2uiAlign::Stretch)),
            other => Err(err(format!("unknown align `{other}`"), "Use start, center, end, or stretch.")),
        },
        Some(_) => Err(err("align must be a string", "Use start, center, end, or stretch.")),
    }
}

fn parse_direction(value: Option<&Value>, default: A2uiDirection) -> Result<A2uiDirection, A2uiEntryError> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(Value::String(s)) => match s.as_str() {
            "horizontal" | "Horizontal" => Ok(A2uiDirection::Horizontal),
            "vertical" | "Vertical" => Ok(A2uiDirection::Vertical),
            other => Err(err(format!("unknown direction `{other}`"), "Use horizontal or vertical.")),
        },
        Some(_) => Err(err("direction must be a string", "Use horizontal or vertical.")),
    }
}

fn parse_tabs(value: Option<&Value>) -> Result<Vec<A2uiTabItem>, A2uiEntryError> {
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        err("Tabs requires `tabs` array", "Provide tabs as an array of { id, label, child }.")
    })?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object().ok_or_else(|| err("tab must be an object", "Use { id, label, child }."))?;
        out.push(A2uiTabItem {
            id: req_str(obj, "id")?.to_string(),
            label: parse_bound_string_opt(obj.get("label"))?.ok_or_else(|| {
                err("tab requires `label`", "Provide a label string or binding.")
            })?,
            child: req_str(obj, "child")?.to_string(),
        });
    }
    Ok(out)
}

fn parse_columns(value: Option<&Value>) -> Result<Vec<A2uiTableColumn>, A2uiEntryError> {
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        err("Table requires `columns` array", "Provide columns as an array of { key, header }.")
    })?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object().ok_or_else(|| err("column must be an object", "Use { key, header }."))?;
        out.push(A2uiTableColumn {
            key: req_str(obj, "key")?.to_string(),
            header: req_str(obj, "header")?.to_string(),
            weight: opt_u16(obj, "weight")?,
        });
    }
    Ok(out)
}

fn parse_optional_path(value: Option<&Value>) -> Result<Option<String>, A2uiEntryError> {
    let Some(Value::String(path)) = value else { return Ok(None); };
    validate_pointer(path).map_err(|error| {
        err(format!("InvalidTableRowsPath: {error}"), "Use an RFC-6901 pointer.")
    })?;
    Ok(Some(path.clone()))
}

fn parse_rows(value: Option<&Value>) -> Result<Vec<BTreeMap<String, A2uiValue>>, A2uiEntryError> {
    let Some(value) = value else { return Ok(Vec::new()); };
    if value.is_null() { return Ok(Vec::new()); }
    let items = value.as_array().ok_or_else(|| {
        err("Table `rows` must be an array", "Provide rows as an array of objects.")
    })?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object().ok_or_else(|| err("table row must be an object", "Use a JSON object per row."))?;
        let mut row = BTreeMap::new();
        for (k, v) in obj {
            row.insert(k.clone(), json_to_a2ui(v)?);
        }
        out.push(row);
    }
    Ok(out)
}

fn parse_bound_string_opt(value: Option<&Value>) -> Result<Option<BoundString>, A2uiEntryError> {
    let Some(value) = value else { return Ok(None); };
    if value.is_null() { return Ok(None); }
    match value {
        Value::String(s) => {
            if s.len() > MAX_TEXT_BYTES {
                return Err(err("bound string exceeds 32 KiB budget", "Shorten the text."));
            }
            Ok(Some(BoundString::Literal(s.clone())))
        }
        Value::Object(obj) => {
            let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| {
                err("binding object requires `path`", "Use { \"path\": \"/a/b\" }.")
            })?;
            validate_pointer(path).map_err(|error| {
                err(format!("InvalidPointer({path:?}): {error}"), "Use an RFC-6901 JSON Pointer starting with `/`.")
            })?;
            Ok(Some(BoundString::Path(path.to_string())))
        }
        _ => Err(err("bound string must be a string or { path }", "Use a literal string or { \"path\": \"/...\" }.")),
    }
}

fn parse_bound_bool(value: Option<&Value>) -> Result<Option<BoundBool>, A2uiEntryError> {
    let Some(value) = value else { return Ok(None); };
    if value.is_null() { return Ok(None); }
    match value {
        Value::Bool(b) => Ok(Some(BoundBool::Literal(*b))),
        Value::Object(obj) => {
            let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| {
                err("binding object requires `path`", "Use { \"path\": \"/a/b\" }.")
            })?;
            validate_pointer(path).map_err(|error| {
                err(format!("InvalidPointer({path:?}): {error}"), "Use an RFC-6901 JSON Pointer.")
            })?;
            Ok(Some(BoundBool::Path(path.to_string())))
        }
        _ => Err(err("bound bool must be a bool or { path }", "Use a literal bool or binding.")),
    }
}

fn parse_bound_number(value: Option<&Value>) -> Result<Option<BoundNumber>, A2uiEntryError> {
    let Some(value) = value else { return Ok(None); };
    if value.is_null() { return Ok(None); }
    match value {
        Value::Number(n) => Ok(Some(BoundNumber::Literal(parse_finite_number(n)?))),
        Value::Object(obj) => {
            let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| {
                err("binding object requires `path`", "Use { \"path\": \"/a/b\" }.")
            })?;
            validate_pointer(path).map_err(|error| {
                err(format!("InvalidPointer({path:?}): {error}"), "Use an RFC-6901 JSON Pointer.")
            })?;
            Ok(Some(BoundNumber::Path(path.to_string())))
        }
        _ => Err(err("bound number must be a number or { path }", "Use a number or binding.")),
    }
}

fn parse_finite_number(n: &serde_json::Number) -> Result<A2uiNumber, A2uiEntryError> {
    let f = n.as_f64().filter(|f| f.is_finite()).ok_or_else(|| {
        err("number out of range", "Use a finite number.")
    })?;
    Ok(A2uiNumber::new(f))
}

fn parse_number_opt(value: Option<&Value>) -> Result<Option<A2uiNumber>, A2uiEntryError> {
    let Some(value) = value else { return Ok(None); };
    if value.is_null() { return Ok(None); }
    let n = value.as_number().ok_or_else(|| err("number expected", "Use a finite number."))?;
    Ok(Some(parse_finite_number(n)?))
}

fn parse_bound_strings(value: Option<&Value>) -> Result<BoundStrings, A2uiEntryError> {
    let Some(value) = value else { return Ok(BoundStrings::Literal(Vec::new())); };
    if value.is_null() { return Ok(BoundStrings::Literal(Vec::new())); }
    match value {
        Value::Array(items) => Ok(BoundStrings::Literal(
            items
                .iter()
                .map(|item| item.as_str().map(str::to_string).ok_or_else(|| {
                    err("bound strings array must contain strings", "Use string values.")
                }))
                .collect::<Result<Vec<_>, _>>()?,
        )),
        Value::Object(obj) => {
            let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| {
                err("binding object requires `path`", "Use { \"path\": \"/a/b\" }.")
            })?;
            validate_pointer(path).map_err(|error| {
                err(format!("InvalidPointer({path:?}): {error}"), "Use an RFC-6901 JSON Pointer.")
            })?;
            Ok(BoundStrings::Path(path.to_string()))
        }
        _ => Err(err("bound strings must be an array or { path }", "Use an array of strings or a binding.")),
    }
}

fn parse_choices(value: Option<&Value>) -> Result<Vec<A2uiChoiceOption>, A2uiEntryError> {
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        err("ChoicePicker requires `options` array", "Provide options as [{ value, label }].")
    })?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object().ok_or_else(|| err("choice option must be an object", "Use { value, label }."))?;
        out.push(A2uiChoiceOption {
            value: req_str(obj, "value")?.to_string(),
            label: req_str(obj, "label")?.to_string(),
            description: obj.get("description").and_then(Value::as_str).map(str::to_string),
        });
    }
    Ok(out)
}

fn parse_action_opt(value: Option<&Value>) -> Result<Option<A2uiAction>, A2uiEntryError> {
    let Some(value) = value else { return Ok(None); };
    if value.is_null() { return Ok(None); }
    let obj = value.as_object().ok_or_else(|| err("action must be an object", "Use { name, context }."))?;
    let name = req_str(obj, "name")?.to_string();
    let mut context = Vec::new();
    if let Some(ctx) = obj.get("context") {
        if ctx.is_null() {
        } else if let Some(ctx_obj) = ctx.as_object() {
            for (k, v) in ctx_obj {
                let bound = if let Some(path) = v.get("path").and_then(Value::as_str) {
                    validate_pointer(path).map_err(|error| {
                        err(format!("InvalidPointer({path:?}): {error}"), "Use an RFC-6901 JSON Pointer.")
                    })?;
                    A2uiBoundValue::Path(path.to_string())
                } else {
                    A2uiBoundValue::Literal(json_to_a2ui(v)?)
                };
                context.push(A2uiActionParam { key: k.clone(), value: bound });
            }
        } else {
            return Err(err("action.context must be an object", "Use a map of param name -> value or { path }."));
        }
    }
    Ok(Some(A2uiAction { name, context }))
}
