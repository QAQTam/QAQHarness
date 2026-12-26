
use serde::Serialize;

pub const MAX_PAYLOAD_SIZE: usize = 128 * 1024;

pub const MAX_OUTPUT_SIZE: usize = 64 * 1024;

pub const GATE_EXIT_CODE: i32 = 2;

pub const DEFAULT_GATE_TIMEOUT_SECS: u64 = 60;

pub const DEFAULT_OBSERVE_TIMEOUT_SECS: u64 = 10;

pub const RESERVED_ENV_KEYS: &[&str] = &[
    "QQH_HOOK_EVENT",
    "QQH_HOOK_NAME",
    "QQH_SESSION_ID",
    "QQH_WORKSPACE_ROOT",
    "QQH_HOOK_TURN_ID",
    "QQH_HOOK_CALL_ID",
    "CLAUDE_PROJECT_DIR",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventTraits {

    pub gate: GateKind,

    pub matcher: MatcherPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateKind {

    Observe,

    Tool,

    Permission,

    PostTool,

    Prompt,

    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatcherPolicy {

    Ignored,

    Tested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEventName {
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreToolUse,
    PermissionRequest,
    PostToolUse,
    PostToolUseFailure,
    Stop,
    StopFailure,
    StopCancelled,
    SubagentStart,
    SubagentStop,
    PreCompact,
    PostCompact,
    Notification,
    Interrupt,
    PermissionDenied,
}

macro_rules! hook_events {
    ($($variant:ident {
        gate: $gate:ident,
        matcher: $matcher:ident $(,)?
    }),* $(,)?) => {
        impl HookEventName {

            pub const ALL: &'static [HookEventName] = &[$(HookEventName::$variant),*];

            pub fn key(self) -> &'static str {
                match self {
                    $(HookEventName::$variant => stringify!($variant),)*
                }
            }

            pub fn traits(self) -> EventTraits {
                use GateKind as G;
                use MatcherPolicy as M;
                match self {
                    $(HookEventName::$variant => EventTraits {
                        gate: G::$gate,
                        matcher: M::$matcher,
                    },)*
                }
            }
        }

        impl std::fmt::Display for HookEventName {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.key())
            }
        }
    };
}

hook_events! {
    SessionStart        { gate: Observe,  matcher: Ignored },
    SessionEnd          { gate: Observe,  matcher: Ignored },
    UserPromptSubmit    { gate: Prompt,   matcher: Ignored },
    PreToolUse          { gate: Tool,     matcher: Tested },
    PermissionRequest   { gate: Permission, matcher: Tested },
    PostToolUse         { gate: PostTool, matcher: Tested },
    PostToolUseFailure  { gate: Observe,  matcher: Tested },
    Stop                { gate: Stop,     matcher: Ignored },
    StopFailure         { gate: Observe,  matcher: Ignored },
    StopCancelled       { gate: Observe,  matcher: Ignored },
    SubagentStart       { gate: Observe,  matcher: Tested },
    SubagentStop        { gate: Observe,  matcher: Tested },
    PreCompact          { gate: Observe,  matcher: Ignored },
    PostCompact         { gate: Observe,  matcher: Ignored },
    Notification        { gate: Observe,  matcher: Tested },
    Interrupt           { gate: Observe,  matcher: Ignored },
    PermissionDenied    { gate: Observe,  matcher: Tested },
}

impl std::str::FromStr for HookEventName {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.to_ascii_lowercase();
        Self::ALL
            .iter()
            .find(|event| event.key().to_ascii_lowercase() == normalized)
            .copied()
            .ok_or_else(|| format!("unknown hook event name: {s}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HookEventEnvelope {
    pub hook_event_name: HookEventName,
    pub session_id: String,
    pub cwd: String,
    pub workspace_root: String,

    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_hook_active: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
    #[serde(flatten)]
    pub payload: HookPayload,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum HookPayload {

    Sparse {
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_type: Option<String>,
    },
    UserPrompt {
        prompt: String,
    },
    ToolUse {
        tool_name: String,
        tool_input: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_output: Option<String>,
    },
    Notification {
        notification_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

impl HookEventName {

    pub fn match_value<'a>(self, payload: &'a HookPayload) -> Option<&'a str> {
        match (self, payload) {
            (
                Self::PreToolUse
                | Self::PermissionRequest
                | Self::PostToolUse
                | Self::PostToolUseFailure
                | Self::PermissionDenied,
                HookPayload::ToolUse { tool_name, .. },
            ) => Some(tool_name),
            (Self::Notification, HookPayload::Notification { notification_type, .. }) => {
                Some(notification_type)
            }
            _ => None,
        }
    }
}

const SNAKE_CASE_ALIASES: &[(&str, &str)] = &[
    ("hookEventName", "hook_event_name"),
    ("sessionId", "session_id"),
    ("workspaceRoot", "workspace_root"),
    ("permissionMode", "permission_mode"),
    ("stopHookActive", "stop_hook_active"),
    ("lastAssistantMessage", "last_assistant_message"),
    ("toolName", "tool_name"),
    ("toolInput", "tool_input"),
    ("toolOutput", "tool_output"),
    ("callId", "call_id"),
    ("turnId", "turn_id"),
    ("notificationType", "notification_type"),
];

impl HookEventEnvelope {
    pub fn to_hook_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let serde_json::Value::Object(map) = &mut value {
            for (camel, snake) in SNAKE_CASE_ALIASES {
                if let Some(aliased) = map.get(*camel).cloned() {
                    map.entry((*snake).to_string()).or_insert(aliased);
                }
            }

            map.insert(
                "hook_event_name".to_string(),
                self.hook_event_name.key().into(),
            );
        }
        value
    }
}

pub fn rfc3339_utc_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format_rfc3339(now.as_secs())
}

pub fn format_rfc3339(secs: u64) -> String {

    match i64::try_from(secs)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
    {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        None => chrono::DateTime::<chrono::Utc>::MAX_UTC
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
    }
}

pub fn clip_payload_text(text: &str) -> String {
    if text.len() <= MAX_PAYLOAD_SIZE {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(MAX_PAYLOAD_SIZE).collect();
    clipped.push_str("\n[qaqh-hooks: payload truncated]");
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_known_epochs() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");

        assert_eq!(format_rfc3339(1_795_305_600), "2026-11-22T00:00:00Z");
    }

    #[test]
    fn clip_marks_truncation() {
        let text = "x".repeat(MAX_PAYLOAD_SIZE + 1);
        let clipped = clip_payload_text(&text);
        assert!(clipped.len() < text.len() + 64);
        assert!(clipped.ends_with("[qaqh-hooks: payload truncated]"));
    }
}
