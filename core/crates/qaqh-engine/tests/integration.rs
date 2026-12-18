#[allow(clippy::unwrap_used)]
#[path = "integration/concurrent_tool_ports_p0_2.rs"]
mod concurrent_tool_ports_p0_2;

#[path = "integration/config_single_writer.rs"]
mod config_single_writer;

#[path = "integration/cross_root_isolation.rs"]
mod cross_root_isolation;

#[path = "integration/list_sessions_lock_boundary.rs"]
mod list_sessions_lock_boundary;

#[path = "integration/provider_catalog_cas.rs"]
mod provider_catalog_cas;

#[path = "integration/provider_revision_zero.rs"]
mod provider_revision_zero;

#[path = "integration/remote_fs_allowlist.rs"]
mod remote_fs_allowlist;

#[allow(clippy::unwrap_used)]
#[path = "integration/teammate_lifecycle_invariants.rs"]
mod teammate_lifecycle_invariants;

#[allow(clippy::unwrap_used)]
#[path = "integration/todo_host_isolation.rs"]
mod todo_host_isolation;

#[path = "integration/tool_surface_freeze_rpc.rs"]
mod tool_surface_freeze_rpc;

#[path = "integration/tool_surface_schema_shape.rs"]
mod tool_surface_schema_shape;
