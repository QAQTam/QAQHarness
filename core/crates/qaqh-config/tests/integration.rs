#[allow(clippy::unwrap_used)]
#[path = "integration/mcp_boundary.rs"]
mod mcp_boundary;

#[allow(clippy::unwrap_used)]
#[path = "integration/mcp_config.rs"]
mod mcp_config;

#[allow(clippy::unwrap_used)]
#[path = "integration/mcp_import.rs"]
mod mcp_import;

#[allow(clippy::unwrap_used)]
#[path = "integration/secrets_concurrent_write.rs"]
mod secrets_concurrent_write;

#[allow(clippy::unwrap_used)]
#[path = "integration/secrets_mcp.rs"]
mod secrets_mcp;

#[path = "integration/subagent_section_migration.rs"]
mod subagent_section_migration;

#[path = "integration/theme_notifications.rs"]
mod theme_notifications;
