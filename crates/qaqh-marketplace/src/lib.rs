
#![cfg_attr(not(test), deny(unsafe_code))]

pub mod installer;
pub mod manifest;
pub mod registry;

pub use manifest::{MarketplaceManifest, PluginEntry, PluginSource};
pub use registry::{RegisteredMarketplace, Registry};
