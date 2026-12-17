
use qaqh_protocol::a2ui::{
    A2uiSurfaceOp, MAX_DATA_MODEL_BYTES, MAX_TEXT_BYTES, SurfaceDocument, estimate_value_bytes,
};
use qaqh_tool_core::tool_api::{ToolError, ToolExecutionError};
use serde_json::Value;

use super::pointer::validate_pointer;
use super::schema::{json_to_a2ui, parse_components, parse_data_model, parse_functions, req_str};

#[derive(Debug)]
pub struct A2uiEntryError {
    pub detail: String,
    pub hint: String,
}

impl A2uiEntryError {
    pub fn into_tool_error(self) -> ToolExecutionError {
        ToolExecutionError::Recoverable(
            ToolError::invalid_arguments(self.detail)
                .with_retryable(true)
                .with_hint(self.hint),
        )
    }
}

pub fn validate_structured_json(raw: &str) -> Result<Value, A2uiEntryError> {
    if raw.len() > MAX_DATA_MODEL_BYTES * 2 {
        return Err(A2uiEntryError {
            detail: format!("A2UI payload exceeds JSON budget ({} bytes)", raw.len()),
            hint: "Emit compact A2UI JSON within the 256 KiB DataModel budget.".to_string(),
        });
    }
    let value: Value = serde_json::from_str(raw).map_err(|error| A2uiEntryError {
        detail: format!("invalid A2UI JSON: {error}"),
        hint: "Send a single valid A2UI v1.0 JSON object (no comments, no trailing commas).".to_string(),
    })?;
    check_json_text_budget(&value)?;
    Ok(value)
}

pub fn decode_surface_json(op_json: &str) -> Result<A2uiSurfaceOp, A2uiEntryError> {
    let value = validate_structured_json(op_json)?;
    compile_surface_op(&value)
}

pub fn compile_create_surface(json: &str) -> Result<A2uiSurfaceOp, ToolExecutionError> {
    decode_surface_json(json).map_err(A2uiEntryError::into_tool_error)
}

pub fn compile_surface_op(value: &Value) -> Result<A2uiSurfaceOp, A2uiEntryError> {
    let obj = value.as_object().ok_or_else(|| A2uiEntryError {
        detail: "A2UI op must be a JSON object".to_string(),
        hint: "Use { \"type\": \"CreateSurface\", ... }.".to_string(),
    })?;
    reject_forbidden_keys(obj)?;
    let kind = obj.get("type").and_then(Value::as_str).ok_or_else(|| A2uiEntryError {
        detail: "missing `type` field".to_string(),
        hint: "Set type to CreateSurface, UpdateComponents, UpdateDataModel or DeleteSurface.".to_string(),
    })?;
    match kind {
        "CreateSurface" => compile_create(obj),
        "UpdateComponents" => Ok(A2uiSurfaceOp::UpdateComponents {
            surface_id: req_str(obj, "surfaceId")?.to_string(),
            components: parse_components(obj.get("components"))?,
        }),
        "UpdateDataModel" => compile_update_data_model(obj),
        "DeleteSurface" => {
            let surface_id = req_str(obj, "surfaceId")?.to_string();
            if surface_id.trim().is_empty() {
                return Err(rejected("surfaceId must not be empty", "Provide a surfaceId to delete."));
            }
            Ok(A2uiSurfaceOp::DeleteSurface { surface_id })
        }
        other => Err(rejected(
            format!("Unknown A2UI op type `{other}`"),
            "Supported ops: CreateSurface, UpdateComponents, UpdateDataModel, DeleteSurface.",
        )),
    }
}

fn rejected(detail: impl Into<String>, hint: impl Into<String>) -> A2uiEntryError {
    A2uiEntryError { detail: detail.into(), hint: hint.into() }
}

fn compile_create(obj: &serde_json::Map<String, Value>) -> Result<A2uiSurfaceOp, A2uiEntryError> {
    let surface_id = req_str(obj, "surfaceId")?.to_string();
    let catalog_id = req_str(obj, "catalogId")?.to_string();
    let root_id = req_str(obj, "rootId")?.to_string();
    let components = parse_components(obj.get("components"))?;
    let data_model = parse_data_model(obj.get("dataModel"))?;
    let functions = parse_functions(obj.get("functions"))?;
    SurfaceDocument::from_create(
        surface_id.clone(),
        catalog_id.clone(),
        root_id.clone(),
        components.clone(),
        data_model.clone(),
        functions.clone(),
    )
    .map_err(|error| {
        rejected(
            format!("CreateSurface rejected: {error}"),
            "Fix the reported component tree/budget violation and resend.",
        )
    })?;
    Ok(A2uiSurfaceOp::CreateSurface {
        surface_id,
        catalog_id,
        root_id,
        components,
        data_model,
        functions,
    })
}

fn compile_update_data_model(
    obj: &serde_json::Map<String, Value>,
) -> Result<A2uiSurfaceOp, A2uiEntryError> {
    let path = req_str(obj, "path")?;
    validate_pointer(path).map_err(|error| {
        rejected(
            format!("InvalidDataModelPath({path:?}): {error}"),
            "Use an RFC-6901 JSON Pointer starting with `/` (escape `~` as `~0`, `/` as `~1`).",
        )
    })?;
    let value = match obj.get("value") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let dm = json_to_a2ui(v)?;
            if estimate_value_bytes(&dm) > MAX_DATA_MODEL_BYTES {
                return Err(rejected(
                    "UpdateDataModel value exceeds 256 KiB budget",
                    "Shrink the value payload.",
                ));
            }
            Some(dm)
        }
    };
    Ok(A2uiSurfaceOp::UpdateDataModel {
        surface_id: req_str(obj, "surfaceId")?.to_string(),
        path: path.to_string(),
        value,
    })
}

fn reject_forbidden_keys(obj: &serde_json::Map<String, Value>) -> Result<(), A2uiEntryError> {
    for key in obj.keys() {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "theme" | "brand" | "branding" | "palette" | "css" | "html"
        ) {
            return Err(rejected(
                format!("ForbiddenPayload: external `{key}` override is rejected"),
                "Do not embed theme/brand/CSS/HTML payloads; the native renderer owns all styling.",
            ));
        }
    }
    Ok(())
}

fn check_json_text_budget(value: &Value) -> Result<(), A2uiEntryError> {
    match value {
        Value::String(s) => {
            if s.len() > MAX_TEXT_BYTES * 2 {
                return Err(rejected(
                    format!("text field exceeds budget ({} bytes)", s.len()),
                    "Shorten large text fields; reference blobs instead of inlining.",
                ));
            }
            Ok(())
        }
        Value::Array(items) => items.iter().try_for_each(check_json_text_budget),
        Value::Object(map) => {
            for (key, v) in map {
                if key.len() > MAX_TEXT_BYTES {
                    return Err(rejected("object key exceeds text budget", "Shorten object keys."));
                }
                check_json_text_budget(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
