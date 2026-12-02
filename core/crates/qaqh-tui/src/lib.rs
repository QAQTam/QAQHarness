#![forbid(unsafe_code)]

pub mod content;
pub mod keymap;
pub mod markdown;
pub mod paste_guard;
pub mod port;
pub mod reducer;
pub mod runner;
pub mod state;
pub mod theme;
pub mod widgets;

#[cfg(test)]
mod tests;

pub use port::{BoxFuture, CoreLink, EventSubscription, LinkError, LinkMode};
pub use runner::{TuiError, TuiOptions, run};
pub use state::AppState;