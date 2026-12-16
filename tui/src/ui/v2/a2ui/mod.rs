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
