
#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod dto;
pub mod effort;
pub mod model;
pub mod presets;
pub mod resolver;
pub mod store;

pub use dto::{
    ConfigDto, ConfigPatch, ExecDto, ExecPatch, GoalsDto, GoalsPatch, McpDto, McpPatch,
    McpServerDto, SandboxDto, SandboxPatch,
};
pub use model::{
    ModelDef, ModelDefaults, ModelSelection, OpenRouterProviderRouting, ProfilesDocument, ProviderDef,
};
pub use presets::{PROVIDER_PRESETS, ProviderPreset, provider_preset};
pub use effort::{
    accepted_reasoning_effort, canonical_reasoning_effort, default_model_effort,
    selectable_model_efforts, transmitted_responses_ceiling,
};
pub use resolver::{EffectiveModelConfig, ModelResolveError, resolve_model_selection};
pub use store::{ProfileStoreError, ProfilesStore};

use std::path::PathBuf;

pub fn default_providers_path() -> PathBuf {
    crate::platform::providers_path()
}
