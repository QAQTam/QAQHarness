
use std::sync::OnceLock;

pub static OS_INFO: OnceLock<String> = OnceLock::new();

pub static TOOLS_INFO: OnceLock<String> = OnceLock::new();
