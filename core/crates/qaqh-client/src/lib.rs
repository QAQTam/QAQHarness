
#![cfg_attr(not(test), deny(unsafe_code))]
pub mod discovery;
pub mod remote_path;
pub mod v3;

pub use discovery::{data_dir, runtime_handle};
