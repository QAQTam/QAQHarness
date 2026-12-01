
#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod db;

pub mod exec_log;

pub(crate) mod exec_progress;
pub mod grouping;
pub mod hub;
pub mod meta;
pub mod owner;
#[cfg(test)]
mod owner_tests;
pub mod replay_ring;

pub use hub::RingingHub;
pub use meta::{SessionListEntry, SessionMeta, SessionRunStatus};

pub fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before Unix epoch")
        .as_secs()
}
