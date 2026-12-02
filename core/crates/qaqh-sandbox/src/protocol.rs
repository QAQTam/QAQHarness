
use serde::{Deserialize, Serialize};

use crate::SandboxSpec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxRequest {
    pub spec: SandboxSpec,
    pub argv: Vec<String>,
}
