
pub mod command;
pub mod directory;
mod directory_sweeps;
pub mod root_actor;

pub use command::InternalSessionCommand;
pub use directory::RootDirectory;
pub use root_actor::{
    RootActivitySnapshot, RootHandle, RootMsg, SessionActivityEntry, SubagentSpawnRequest,
};

pub type TreeRegistryLock = std::sync::Mutex<crate::registry::AgentRegistry>;
