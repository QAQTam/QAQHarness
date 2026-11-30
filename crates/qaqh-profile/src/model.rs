
use qaqh_types::{CredentialSource, EndpointCompat, Wire};
pub use qaqh_types::{
    ModelCapabilities, ModelSelection, ModelSelectionOptions, OpenRouterProviderRouting,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ModelDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub native_web_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_routing: Option<OpenRouterProviderRouting>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ModelDef {
    #[serde(default = "default_enabled")]
    pub enabled: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,

    #[serde(default = "default_context_window")]
    pub context_window: u32,

    pub max_output_tokens: u32,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    #[serde(default)]
    pub capabilities: ModelCapabilities,
    #[serde(default)]
    pub defaults: ModelDefaults,
}

fn default_context_window() -> u32 {
    383_000
}

fn default_enabled() -> bool {
    true
}

impl Default for ModelDef {
    fn default() -> Self {
        Self {
            enabled: true,
            display_name: None,
            context_window: default_context_window(),
            max_output_tokens: 8_192,
            reasoning_levels: Vec::new(),
            capabilities: ModelCapabilities::default(),
            defaults: ModelDefaults::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ProviderDef {

    pub name: String,

    pub base_url: String,

    #[serde(default)]
    pub wire: Wire,

    #[serde(default)]
    pub credential: CredentialSource,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<EndpointCompat>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ModelDef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ProfilesDocument {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_selection: Option<ModelSelection>,

    #[serde(default)]
    pub providers: BTreeMap<String, ProviderDef>,
}

impl Default for ProfilesDocument {
    fn default() -> Self {
        Self {
            schema_version: 1,
            revision: 0,
            default_model_selection: None,
            providers: BTreeMap::new(),
        }
    }
}

fn default_schema_version() -> u32 {
    1
}

impl ProfilesDocument {
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    pub fn model_is_referenced(&self, provider_id: &str, model_id: &str) -> bool {
        self.default_model_selection
            .as_ref()
            .is_some_and(|s| s.provider_id == provider_id && s.model_id == model_id)
    }
}
