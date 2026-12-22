//! A2UI v1.0 `surface` 模块（`ADR-0070`）。

use crate::a2ui::error::A2uiError;
use crate::a2ui::model::*;
use crate::a2ui::pointer::JsonPointer;
use crate::a2ui::validate::{
    check_text_len, validate_component, validate_component_tree, validate_component_tree_streaming,
};
use crate::a2ui::value::{A2uiValue, estimate_value_bytes};
use crate::a2ui::{MAX_COMPONENTS_PER_SURFACE, MAX_DATA_MODEL_BYTES};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// SurfaceDocument 结构体。
pub struct SurfaceDocument {
    /// pub 项。
    pub surface_id: String,
    /// pub 项。
    pub catalog_id: String,
    /// pub 项。
    pub root_id: String,
    /// pub 项。
    pub components: BTreeMap<String, A2uiComponent>,
    /// pub 项。
    pub data_model: A2uiValue,
    /// pub 项。
    pub functions: BTreeMap<String, A2uiFunctionDecl>,
    /// pub 项。
    pub revision: u64,
}

impl SurfaceDocument {
    /// 函数 from_create。
    pub fn from_create(
        surface_id: String,
        catalog_id: String,
        root_id: String,
        components: Vec<A2uiComponent>,
        data_model: A2uiValue,
        functions: Vec<A2uiFunctionDecl>,
    ) -> Result<Self, A2uiError> {
        if surface_id.trim().is_empty() {
            return Err(A2uiError::ForbiddenPayload("surface_id must not be empty".into()));
        }
        if catalog_id.trim().is_empty() {
            return Err(A2uiError::InvalidCatalogId(catalog_id));
        }
        if components.len() > MAX_COMPONENTS_PER_SURFACE {
            return Err(A2uiError::ComponentLimitExceeded {
                count: components.len(),
                max: MAX_COMPONENTS_PER_SURFACE,
            });
        }
        data_model.validate_text_budgets("data_model")?;
        let dm_bytes = estimate_value_bytes(&data_model);
        if dm_bytes > MAX_DATA_MODEL_BYTES {
            return Err(A2uiError::DataModelBudgetExceeded {
                bytes: dm_bytes,
                max: MAX_DATA_MODEL_BYTES,
            });
        }

        let mut component_map = BTreeMap::new();
        for component in components {
            validate_component(&component)?;
            component_map.insert(component.id.clone(), component);
        }

        let mut function_map = BTreeMap::new();
        for func in functions {
            check_text_len("function.name", &func.name)?;
            check_text_len("function.description", &func.description)?;
            function_map.insert(func.name.clone(), func);
        }

        let doc = Self {
            surface_id,
            catalog_id,
            root_id,
            components: component_map,
            data_model,
            functions: function_map,
            revision: 1,
        };
        doc.validate_tree()?;
        Ok(doc)
    }

    /// 函数 from_stream_patch：由首个流式渐进帧构造临时 [`SurfaceDocument`]（允许前向缺失子节点）。
    pub fn from_stream_patch(
        surface_id: String,
        catalog_id: String,
        root_id: String,
        components: Vec<A2uiComponent>,
        data_model: Option<A2uiValue>,
        functions: Vec<A2uiFunctionDecl>,
    ) -> Result<Self, A2uiError> {
        if surface_id.trim().is_empty() {
            return Err(A2uiError::ForbiddenPayload("surface_id must not be empty".into()));
        }
        if catalog_id.trim().is_empty() {
            return Err(A2uiError::InvalidCatalogId(catalog_id));
        }
        let mut doc = Self {
            surface_id,
            catalog_id,
            root_id,
            components: BTreeMap::new(),
            data_model: A2uiValue::object(),
            functions: BTreeMap::new(),
            revision: 0,
        };
        doc.apply_stream_patch(components, data_model, functions)?;
        Ok(doc)
    }

    /// 函数 apply_stream_patch：向流式临时 [`SurfaceDocument`] 增量合入组件/数据/函数。
    ///
    /// 允许前向缺失子节点，但严格守住组件上限、文本/DataModel 预算、深度上限与环路检测。
    pub fn apply_stream_patch(
        &mut self,
        components: Vec<A2uiComponent>,
        data_model: Option<A2uiValue>,
        functions: Vec<A2uiFunctionDecl>,
    ) -> Result<(), A2uiError> {
        let mut staged_components = self.components.clone();
        for component in components {
            validate_component(&component)?;
            staged_components.insert(component.id.clone(), component);
        }
        if staged_components.len() > MAX_COMPONENTS_PER_SURFACE {
            return Err(A2uiError::ComponentLimitExceeded {
                count: staged_components.len(),
                max: MAX_COMPONENTS_PER_SURFACE,
            });
        }
        validate_component_tree_streaming(&self.root_id, &staged_components)?;

        let mut staged_model = self.data_model.clone();
        if let Some(patch_model) = data_model {
            patch_model.validate_text_budgets("data_model")?;
            match (&mut staged_model, patch_model) {
                (A2uiValue::Object(dst), A2uiValue::Object(src)) => {
                    for (key, value) in src {
                        dst.insert(key, value);
                    }
                }
                (_, replacement) => {
                    staged_model = replacement;
                }
            }
            let dm_bytes = estimate_value_bytes(&staged_model);
            if dm_bytes > MAX_DATA_MODEL_BYTES {
                return Err(A2uiError::DataModelBudgetExceeded {
                    bytes: dm_bytes,
                    max: MAX_DATA_MODEL_BYTES,
                });
            }
        }

        let mut staged_functions = self.functions.clone();
        for func in functions {
            check_text_len("function.name", &func.name)?;
            check_text_len("function.description", &func.description)?;
            staged_functions.insert(func.name.clone(), func);
        }

        self.components = staged_components;
        self.data_model = staged_model;
        self.functions = staged_functions;
        Ok(())
    }

    /// 函数 update_components。
    pub fn update_components(&mut self, components: Vec<A2uiComponent>) -> Result<(), A2uiError> {
        let mut staged = self.components.clone();
        for component in components {
            validate_component(&component)?;
            staged.insert(component.id.clone(), component);
        }
        if staged.len() > MAX_COMPONENTS_PER_SURFACE {
            return Err(A2uiError::ComponentLimitExceeded {
                count: staged.len(),
                max: MAX_COMPONENTS_PER_SURFACE,
            });
        }
        validate_component_tree(&self.root_id, &staged)?;
        self.components = staged;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// 函数 update_data_model。
    pub fn update_data_model(
        &mut self,
        path: &str,
        value: Option<A2uiValue>,
    ) -> Result<(), A2uiError> {
        let pointer = JsonPointer::parse(path)?;
        match value {
            Some(v) => pointer.set(&mut self.data_model, v)?,
            None => {
                pointer.remove(&mut self.data_model)?;
            }
        }
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// 函数 validate_tree。
    pub fn validate_tree(&self) -> Result<(), A2uiError> {
        validate_component_tree(&self.root_id, &self.components)
    }

    /// 函数 component。
    pub fn component(&self, id: &str) -> Option<&A2uiComponent> {
        self.components.get(id)
    }

    /// 函数 resolve_string。
    pub fn resolve_string(&self, bound: &BoundString) -> String {
        match bound {
            BoundString::Literal(s) => s.clone(),
            BoundString::Path(path) => JsonPointer::parse(path)
                .ok()
                .and_then(|ptr| ptr.get(&self.data_model).ok().flatten())
                .map(A2uiValue::to_display_string)
                .unwrap_or_default(),
        }
    }

    /// 函数 resolve_bool。
    pub fn resolve_bool(&self, bound: &BoundBool) -> bool {
        match bound {
            BoundBool::Literal(b) => *b,
            BoundBool::Path(path) => JsonPointer::parse(path)
                .ok()
                .and_then(|ptr| ptr.get(&self.data_model).ok().flatten())
                .and_then(A2uiValue::as_bool)
                .unwrap_or(false),
        }
    }

    /// 函数 resolve_number。
    pub fn resolve_number(&self, bound: &BoundNumber) -> f64 {
        match bound {
            BoundNumber::Literal(n) => n.get(),
            BoundNumber::Path(path) => JsonPointer::parse(path)
                .ok()
                .and_then(|ptr| ptr.get(&self.data_model).ok().flatten())
                .and_then(A2uiValue::as_f64)
                .unwrap_or(0.0),
        }
    }

    /// 函数 resolve_strings。
    pub fn resolve_strings(&self, bound: &BoundStrings) -> Vec<String> {
        match bound {
            BoundStrings::Literal(items) => items.clone(),
            BoundStrings::Path(path) => JsonPointer::parse(path)
                .ok()
                .and_then(|ptr| ptr.get(&self.data_model).ok().flatten())
                .and_then(A2uiValue::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// 函数 resolve_table_rows。
    pub fn resolve_table_rows(
        &self,
        rows_path: Option<&str>,
        static_rows: &[BTreeMap<String, A2uiValue>],
    ) -> Vec<BTreeMap<String, A2uiValue>> {
        if let Some(path) = rows_path
            && let Ok(ptr) = JsonPointer::parse(path)
            && let Ok(Some(A2uiValue::Array(items))) = ptr.get(&self.data_model)
        {
            return items
                .iter()
                .filter_map(|item| item.as_object().cloned())
                .collect();
        }
        static_rows.to_vec()
    }

    /// 函数 set_bound_string。
    pub fn set_bound_string(&mut self, path: &str, value: String) -> Result<(), A2uiError> {
        let ptr = JsonPointer::parse(path)?;
        ptr.set(&mut self.data_model, A2uiValue::String(value))?;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// 函数 set_bound_bool。
    pub fn set_bound_bool(&mut self, path: &str, value: bool) -> Result<(), A2uiError> {
        let ptr = JsonPointer::parse(path)?;
        ptr.set(&mut self.data_model, A2uiValue::Bool(value))?;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// 函数 toggle_choice。
    pub fn toggle_choice(
        &mut self,
        path: &str,
        option_value: &str,
        multiple: bool,
    ) -> Result<Vec<String>, A2uiError> {
        let ptr = JsonPointer::parse(path)?;
        let mut current = match ptr.get(&self.data_model)? {
            Some(A2uiValue::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };

        if multiple {
            if let Some(pos) = current.iter().position(|v| v == option_value) {
                current.remove(pos);
            } else {
                current.push(option_value.to_owned());
            }
        } else {
            current.clear();
            current.push(option_value.to_owned());
        }

        let next_arr = A2uiValue::Array(current.iter().cloned().map(A2uiValue::String).collect());
        ptr.set(&mut self.data_model, next_arr)?;
        self.revision = self.revision.saturating_add(1);
        Ok(current)
    }

    /// 函数 resolve_action。
    pub fn resolve_action(
        &self,
        component_id: &str,
        action: &A2uiAction,
    ) -> Result<A2uiActionInvocation, A2uiError> {
        let decl = self
            .functions
            .get(&action.name)
            .ok_or_else(|| A2uiError::UnknownFunction(action.name.clone()))?;

        let target = match decl.allowed_callers {
            A2uiCallerPolicy::RendererOnly => A2uiActionTarget::LocalRenderer,
            A2uiCallerPolicy::AgentOnly | A2uiCallerPolicy::RendererOrAgent => {
                A2uiActionTarget::AgentSession
            }
        };

        let mut resolved_context = BTreeMap::new();
        for param in &action.context {
            let val = match &param.value {
                A2uiBoundValue::Literal(v) => v.clone(),
                A2uiBoundValue::Path(path) => {
                    let ptr = JsonPointer::parse(path)?;
                    ptr.get(&self.data_model)?
                        .cloned()
                        .unwrap_or(A2uiValue::Null)
                }
            };
            resolved_context.insert(param.key.clone(), val);
        }

        Ok(A2uiActionInvocation {
            surface_id: self.surface_id.clone(),
            component_id: component_id.to_owned(),
            action_name: action.name.clone(),
            resolved_context,
            target,
        })
    }

    /// 函数 function_policy。
    pub fn function_policy(&self, action_name: &str) -> Option<A2uiCallerPolicy> {
        self.functions.get(action_name).map(|f| f.allowed_callers)
    }
}

#[derive(Debug, Clone, Default)]
/// SurfaceRegistry 结构体。
pub struct SurfaceRegistry {
    surfaces: BTreeMap<String, SurfaceDocument>,
}

impl SurfaceRegistry {
    /// 函数 new。
    pub fn new() -> Self {
        Self::default()
    }

    /// 函数 apply_op。
    pub fn apply_op(&mut self, op: A2uiSurfaceOp) -> Result<(), A2uiError> {
        match op {
            A2uiSurfaceOp::CreateSurface {
                surface_id,
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            } => {
                if self.surfaces.contains_key(&surface_id) {
                    return Err(A2uiError::SurfaceAlreadyExists(surface_id));
                }
                let doc = SurfaceDocument::from_create(
                    surface_id.clone(),
                    catalog_id,
                    root_id,
                    components,
                    data_model,
                    functions,
                )?;
                self.surfaces.insert(surface_id, doc);
                Ok(())
            }
            A2uiSurfaceOp::UpdateComponents {
                surface_id,
                components,
            } => {
                let doc = self
                    .surfaces
                    .get_mut(&surface_id)
                    .ok_or(A2uiError::UnknownSurface(surface_id))?;
                doc.update_components(components)
            }
            A2uiSurfaceOp::UpdateDataModel {
                surface_id,
                path,
                value,
            } => {
                let doc = self
                    .surfaces
                    .get_mut(&surface_id)
                    .ok_or(A2uiError::UnknownSurface(surface_id))?;
                doc.update_data_model(&path, value)
            }
            A2uiSurfaceOp::DeleteSurface { surface_id } => {
                if self.surfaces.remove(&surface_id).is_none() {
                    return Err(A2uiError::UnknownSurface(surface_id));
                }
                Ok(())
            }
            A2uiSurfaceOp::StreamPatch {
                surface_id,
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            } => {
                if let Some(doc) = self.surfaces.get_mut(&surface_id) {
                    if !catalog_id.trim().is_empty() {
                        doc.catalog_id = catalog_id;
                    }
                    if !root_id.trim().is_empty() {
                        doc.root_id = root_id;
                    }
                    doc.apply_stream_patch(components, data_model, functions)
                } else {
                    let doc = SurfaceDocument::from_stream_patch(
                        surface_id.clone(),
                        catalog_id,
                        root_id,
                        components,
                        data_model,
                        functions,
                    )?;
                    self.surfaces.insert(surface_id, doc);
                    Ok(())
                }
            }
        }
    }

    /// 函数 get。
    pub fn get(&self, surface_id: &str) -> Option<&SurfaceDocument> {
        self.surfaces.get(surface_id)
    }

    /// 函数 get_mut。
    pub fn get_mut(&mut self, surface_id: &str) -> Option<&mut SurfaceDocument> {
        self.surfaces.get_mut(surface_id)
    }

    /// 函数 surface_ids。
    pub fn surface_ids(&self) -> impl Iterator<Item = &str> {
        self.surfaces.keys().map(String::as_str)
    }

    /// 函数 len。
    pub fn len(&self) -> usize {
        self.surfaces.len()
    }

    /// 函数 is_empty。
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }
}
