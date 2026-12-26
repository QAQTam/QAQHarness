
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUpsertDto {
    pub name: String,
    pub base_url: String,
    pub wire: qaqh_config_schema::provider::Wire,
    pub credential: qaqh_config_schema::provider::CredentialSource,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<qaqh_config_schema::provider::EndpointCompat>,
    pub api_key: SecretWrite,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "value", rename_all = "snake_case")]
pub enum SecretWrite {
    #[default]
    Keep,
    Set(String),
    Clear,
}
