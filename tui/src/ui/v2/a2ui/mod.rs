//! Native Ratatui A2UI v1.0 surface renderer and keyboard focus controller.
//!
//! Stage A decoupled module; wired into TUI session runtime in Stage B (`ADR-0070`).
#![allow(dead_code, unused_imports)]

pub mod focus;
mod helpers;
pub mod render;

#[cfg(test)]
mod tests;

pub use focus::{A2uiFocusItem, A2uiKeyOutcome, A2uiSurfaceUiState};
pub use render::{render_surface, surface_to_lines};

/// Apply an incremental A2UI surface operation onto the session's active surface list.
pub fn apply_surface_op(
    surfaces: &mut Vec<crate::protocol::a2ui::SurfaceDocument>,
    op: crate::protocol::a2ui::A2uiSurfaceOp,
) {
    use crate::protocol::a2ui::{A2uiSurfaceOp, SurfaceDocument};
    match op {
        A2uiSurfaceOp::CreateSurface {
            surface_id,
            catalog_id,
            root_id,
            components,
            data_model,
            functions,
        } => {
            if let Ok(doc) = SurfaceDocument::from_create(
                surface_id.clone(),
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            ) {
                surfaces.retain(|d| d.surface_id != surface_id);
                surfaces.push(doc);
            }
        }
        A2uiSurfaceOp::UpdateComponents {
            surface_id,
            components,
        } => {
            if let Some(doc) = surfaces.iter_mut().find(|d| d.surface_id == surface_id) {
                let _ = doc.update_components(components);
            }
        }
        A2uiSurfaceOp::UpdateDataModel {
            surface_id,
            path,
            value,
        } => {
            if let Some(doc) = surfaces.iter_mut().find(|d| d.surface_id == surface_id) {
                let _ = doc.update_data_model(&path, value);
            }
        }
        A2uiSurfaceOp::DeleteSurface { surface_id } => {
            surfaces.retain(|d| d.surface_id != surface_id);
        }
        A2uiSurfaceOp::StreamPatch {
            surface_id,
            catalog_id,
            root_id,
            components,
            data_model,
            functions,
        } => {
            if let Some(doc) = surfaces.iter_mut().find(|d| d.surface_id == surface_id) {
                if !catalog_id.trim().is_empty() {
                    doc.catalog_id = catalog_id;
                }
                if !root_id.trim().is_empty() {
                    doc.root_id = root_id;
                }
                let _ = doc.apply_stream_patch(components, data_model, functions);
            } else if let Ok(doc) = SurfaceDocument::from_stream_patch(
                surface_id,
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            ) {
                surfaces.push(doc);
            }
        }
    }
}
