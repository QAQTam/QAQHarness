use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ProviderUsage {

    pub prompt_tokens: u32,

    pub completion_tokens: u32,

    pub total_tokens: u32,

    #[serde(default)]
    pub prompt_cache_hit_tokens: u32,

    #[serde(default)]
    pub prompt_cache_miss_tokens: u32,

    #[serde(default)]
    pub reasoning_tokens: u32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_usage_reported: Option<bool>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extras: BTreeMap<String, i64>,
}
