//! Native GPUI A2UI v1.0 surface renderer and cross-frame entity cache.
//!
//! Renderer consumes `qaqh_protocol::a2ui` (`SurfaceDocument`, 14 typed components)
//! using `gpui-kit 0.11` and `*cx.colors()` theme tokens.

pub(crate) mod anchor;
pub mod cache;
pub(crate) mod host;
pub mod render;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui_kit::App;
use qaqh_protocol::a2ui::{
    A2uiAction, A2uiActionInvocation, A2uiError, SurfaceDocument,
};

pub use cache::SurfaceEntityCache;
pub use render::render_surface;

/// Structured UI event emitted by interactive A2UI components.
#[derive(Debug, Clone, PartialEq)]
pub enum A2uiEvent {
    TextChanged {
        surface_id: String,
        component_id: String,
        path: Option<String>,
        value: String,
    },
    TextSubmitted {
        surface_id: String,
        component_id: String,
        action: Option<A2uiAction>,
    },
    CheckBoxToggled {
        surface_id: String,
        component_id: String,
        path: Option<String>,
        checked: bool,
        action: Option<A2uiAction>,
    },
    ChoiceSelected {
        surface_id: String,
        component_id: String,
        path: Option<String>,
        option_value: String,
        multiple: bool,
        action: Option<A2uiAction>,
    },
    TabSelected {
        surface_id: String,
        component_id: String,
        index: usize,
        selected_index_path: Option<String>,
    },
    ButtonClicked {
        surface_id: String,
        component_id: String,
        action: Option<A2uiAction>,
    },
}

/// Callback invoked when the user interacts with any A2UI surface component.
pub type A2uiEventHandler = Rc<dyn Fn(A2uiEvent, &mut App) + 'static>;

/// Apply a UI interaction event to `doc`'s DataModel (for two-way bound fields)
/// and resolve any attached action into an `A2uiActionInvocation`.
pub fn apply_ui_event(
    doc: &mut SurfaceDocument,
    cache: &mut SurfaceEntityCache,
    event: &A2uiEvent,
) -> Result<Option<A2uiActionInvocation>, A2uiError> {
    match event {
        A2uiEvent::TextChanged {
            surface_id,
            component_id,
            path,
            value,
        } => {
            cache.record_text_sync(surface_id, component_id, value.clone());
            if let Some(p) = path {
                doc.set_bound_string(p, value.clone())?;
            }
            Ok(None)
        }
        A2uiEvent::TextSubmitted {
            component_id,
            action,
            ..
        }
        | A2uiEvent::ButtonClicked {
            component_id,
            action,
            ..
        } => resolve_optional_action(doc, component_id, action.as_ref()),
        A2uiEvent::CheckBoxToggled {
            component_id,
            path,
            checked,
            action,
            ..
        } => {
            if let Some(p) = path {
                doc.set_bound_bool(p, *checked)?;
            }
            resolve_optional_action(doc, component_id, action.as_ref())
        }
        A2uiEvent::ChoiceSelected {
            component_id,
            path,
            option_value,
            multiple,
            action,
            ..
        } => {
            if let Some(p) = path {
                doc.toggle_choice(p, option_value, *multiple)?;
            }
            resolve_optional_action(doc, component_id, action.as_ref())
        }
        A2uiEvent::TabSelected {
            surface_id,
            component_id,
            index,
            selected_index_path,
        } => {
            cache.set_tab_index(surface_id, component_id, *index);
            if let Some(p) = selected_index_path {
                doc.update_data_model(p, Some(qaqh_protocol::a2ui::A2uiValue::Int(*index as i64)))?;
            }
            Ok(None)
        }
    }
}

fn resolve_optional_action(
    doc: &SurfaceDocument,
    component_id: &str,
    action: Option<&A2uiAction>,
) -> Result<Option<A2uiActionInvocation>, A2uiError> {
    let Some(action) = action else {
        return Ok(None);
    };
    doc.resolve_action(component_id, action).map(Some)
}
