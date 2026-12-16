#![deny(unsafe_code)]

#[cfg(feature = "desktop")]
pub mod acp;
#[cfg(feature = "desktop")]
pub(crate) mod acp_client;
#[cfg(feature = "desktop")]
pub mod cli;
#[cfg(feature = "desktop")]
pub mod link;
pub mod mesh;
pub mod runtime;
pub mod sdk;

#[cfg(all(test, feature = "desktop"))]
mod hard_standard;
#[cfg(all(test, feature = "desktop"))]
mod integration_tests;
mod marketplace;
mod ringing_state;
mod runtime_ops;
mod server;
mod v3_bridge;
mod v3_server;
#[cfg(feature = "desktop")]
mod zed_integration;

pub(crate) use runtime_ops::{init_file_logging, reclaim_idle_heap};
