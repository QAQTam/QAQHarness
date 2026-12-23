
use serde::{Deserialize, Serialize};

use crate::SandboxSpec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxRequest {
    pub spec: SandboxSpec,
    pub argv: Vec<String>,
    /// B3: environment applied ONLY inside the sandbox right before `execvp`,
    /// never to the outer wrapper process (`bwrap` / `qaqh-sandbox-exec`).
    #[serde(default)]
    pub env: Vec<(String, String)>,
}
