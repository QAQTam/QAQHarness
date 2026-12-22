
mod compile;
mod pointer;
mod schema;
mod stream;
pub mod tool;

#[cfg(test)]
mod tests;

pub use compile::{
    A2uiEntryError, compile_create_surface, compile_surface_op, decode_surface_json,
    validate_structured_json,
};
pub use stream::A2uiStreamScanner;
