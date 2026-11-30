
#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod dto;
pub mod model;
pub mod presets;
pub mod resolver;
pub mod store;

pub use dto::{
    ConfigDto, ConfigPatch, ExecDto, ExecPatch, GoalsDto, GoalsPatch, McpDto, McpServerDto,
    SandboxDto, SandboxPatch,
};
pub use model::{
    ModelDef, ModelDefaults, ModelSelection, OpenRouterProviderRouting, ProfilesDocument, ProviderDef,
};
pub use presets::{PROVIDER_PRESETS, ProviderPreset, provider_preset};
pub use resolver::{EffectiveModelConfig, ModelResolveError, resolve_model_selection};
pub use store::{ProfileStoreError, ProfilesStore};

use std::path::PathBuf;

pub fn default_providers_path() -> PathBuf {
    qaqh_types::platform::providers_path()
}
