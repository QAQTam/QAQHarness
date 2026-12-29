#[allow(dead_code)]
mod common;

#[path = "integration/audit.rs"]
mod audit;

#[path = "integration/cancellation.rs"]
mod cancellation;

#[path = "integration/deferred_tools_fail_closed.rs"]
mod deferred_tools_fail_closed;

#[path = "integration/endpoint_dispatch.rs"]
mod endpoint_dispatch;

#[path = "integration/error_taxonomy.rs"]
mod error_taxonomy;

#[path = "integration/gate_test.rs"]
mod gate_test;

#[path = "integration/headers.rs"]
mod headers;

#[path = "integration/native_tool_replay.rs"]
mod native_tool_replay;

#[path = "integration/native_tool_stream.rs"]
mod native_tool_stream;

#[path = "integration/normalize.rs"]
mod normalize;

#[path = "integration/profile.rs"]
mod profile;

#[path = "integration/request_extensions.rs"]
mod request_extensions;

#[path = "integration/response_stream_limits.rs"]
mod response_stream_limits;

#[path = "integration/retry_after.rs"]
mod retry_after;

#[path = "integration/retry_idempotency.rs"]
mod retry_idempotency;

#[path = "integration/retry_refresh.rs"]
mod retry_refresh;

#[path = "integration/retry_session.rs"]
mod retry_session;

#[path = "integration/security_hardening.rs"]
mod security_hardening;

#[path = "integration/sse_compare.rs"]
mod sse_compare;

#[cfg(target_os = "linux")]
#[path = "integration/sse_concurrency.rs"]
mod sse_concurrency;

#[path = "integration/sse_limits.rs"]
mod sse_limits;

#[path = "integration/sse_sessions.rs"]
mod sse_sessions;

#[path = "integration/stream_reconnect.rs"]
mod stream_reconnect;

#[path = "integration/streaming.rs"]
mod streaming;

#[path = "integration/tool_declarations.rs"]
mod tool_declarations;
