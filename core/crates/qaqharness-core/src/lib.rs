#![deny(unsafe_code)]

pub mod acp;
pub mod cli;
pub mod link;
pub mod runtime;
pub mod sdk;

#[cfg(test)]
mod hard_standard;
#[cfg(test)]
mod integration_tests;
mod marketplace;
mod ringing_state;
mod runtime_ops;
mod server;
mod v3_bridge;
mod v3_server;
mod zed_integration;

pub(crate) use runtime_ops::{init_file_logging, reclaim_idle_heap};