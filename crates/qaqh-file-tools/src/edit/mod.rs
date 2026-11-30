
pub mod core;
pub mod handler;

#[cfg(test)]
pub(crate) use handler::{exec_edit, exec_edit_with};

#[cfg(test)]
mod tests;
