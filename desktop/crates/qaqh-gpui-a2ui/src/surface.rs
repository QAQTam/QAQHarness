use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::validate::{check_text_len, validate_component, validate_component_tree};
use crate::{
    A2uiAction, A2uiActionInvocation, A2uiActionTarget, A2uiBoundValue, A2uiCallerPolicy,
    A2uiComponent, A2uiError, A2uiFunctionDecl, A2uiSurfaceOp, A2uiValue, BoundBool, BoundNumber,
    BoundString, BoundStrings, JsonPointer, MAX_COMPONENTS_PER_SURFACE, MAX_DATA_MODEL_BYTES,
    estimate_value_bytes,
};

/// Authoritative in-memory state of a single A2UI v1.0 Surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceDocument {
    pub surface_id: String,
    pub catalog_id: String,
    pub root_id: String,
    pub components: BTreeMap<String, A2uiComponent>,
    pub data_model: A2uiValue,
    pub functions: BTreeMap<String, A2uiFunctionDecl>,
    pub revision: u64,
}

impl SurfaceDocument {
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

    pub fn validate_tree(&self) -> Result<(), A2uiError> {
        validate_component_tree(&self.root_id, &self.components)
    }

    pub fn component(&self, id: &str) -> Option<&A2uiComponent> {
        self.components.get(id)
    }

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

    pub fn resolve_number(&self, bound: &BoundNumber) -> f64 {
        match bound {
            BoundNumber::Literal(n) => *n,
            BoundNumber::Path(path) => JsonPointer::parse(path)
                .ok()
                .and_then(|ptr| ptr.get(&self.data_model).ok().flatten())
                .and_then(A2uiValue::as_f64)
                .unwrap_or(0.0),
        }
    }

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

    pub fn set_bound_string(&mut self, path: &str, value: String) -> Result<(), A2uiError> {
        let ptr = JsonPointer::parse(path)?;
        ptr.set(&mut self.data_model, A2uiValue::String(value))?;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn set_bound_bool(&mut self, path: &str, value: bool) -> Result<(), A2uiError> {
        let ptr = JsonPointer::parse(path)?;
        ptr.set(&mut self.data_model, A2uiValue::Bool(value))?;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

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

    /// Resolve a UI action into a strongly-typed invocation, enforcing `allowed_callers` Fail-Closed.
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

    pub fn function_policy(&self, action_name: &str) -> Option<A2uiCallerPolicy> {
        self.functions.get(action_name).map(|f| f.allowed_callers)
    }
}

/// Collection of active A2UI surfaces keyed by `surface_id`.
#[derive(Debug, Clone, Default)]
pub struct SurfaceRegistry {
    surfaces: BTreeMap<String, SurfaceDocument>,
}

impl SurfaceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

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
        }
    }

    pub fn get(&self, surface_id: &str) -> Option<&SurfaceDocument> {
        self.surfaces.get(surface_id)
    }

    pub fn get_mut(&mut self, surface_id: &str) -> Option<&mut SurfaceDocument> {
        self.surfaces.get_mut(surface_id)
    }

    pub fn surface_ids(&self) -> impl Iterator<Item = &str> {
        self.surfaces.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.surfaces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }
}
