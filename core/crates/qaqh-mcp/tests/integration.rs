#[allow(clippy::unwrap_used)]
#[path = "integration/allowlist_and_enabled.rs"]
mod allowlist_and_enabled;

#[allow(clippy::unwrap_used)]
#[path = "integration/e2e_context7.rs"]
mod e2e_context7;

#[allow(clippy::unwrap_used)]
#[path = "integration/http_transport.rs"]
mod http_transport;

#[allow(clippy::unwrap_used)]
#[path = "integration/lifecycle.rs"]
mod lifecycle;

#[allow(clippy::unwrap_used)]
#[path = "integration/m0_spike.rs"]
mod m0_spike;

#[cfg(target_os = "linux")]
#[allow(clippy::unwrap_used)]
#[path = "integration/orphan_reap.rs"]
mod orphan_reap;

#[allow(clippy::unwrap_used)]
#[path = "integration/prompts.rs"]
mod prompts;

#[allow(clippy::unwrap_used)]
#[path = "integration/secrets_env.rs"]
mod secrets_env;

#[allow(clippy::unwrap_used)]
#[path = "integration/stderr_ring.rs"]
mod stderr_ring;
