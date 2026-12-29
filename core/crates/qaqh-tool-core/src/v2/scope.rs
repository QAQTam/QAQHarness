
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceAccess {

    ReadPath { path: String },

    WritePath { path: String },

    DeletePath { path: String },

    NetworkHost { host: String },
}

impl ResourceAccess {

    pub fn key(&self) -> &str {
        match self {
            Self::ReadPath { path } => path,
            Self::WritePath { path } => path,
            Self::DeletePath { path } => path,
            Self::NetworkHost { host } => host,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpaqueBoundary {

    WorkspaceExec { workdir: String },

    ExternalMcp { server: String },

    ProgrammaticSubcalls,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceScope {

    None,

    Declared(Vec<ResourceAccess>),

    Opaque(OpaqueBoundary),
}

impl ResourceScope {

    pub fn requires_exclusive(&self) -> bool {
        matches!(self, Self::Opaque(_))
    }

    pub fn has_mutation(&self) -> bool {
        matches!(self, Self::Opaque(_))
            || self.declared().iter().any(|access| {
                matches!(
                    access,
                    ResourceAccess::WritePath { .. } | ResourceAccess::DeletePath { .. }
                )
            })
    }

    pub fn declared(&self) -> &[ResourceAccess] {
        match self {
            Self::Declared(items) => items,
            _ => &[],
        }
    }
}
