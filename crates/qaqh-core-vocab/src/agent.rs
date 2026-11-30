
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ids::SessionId;

pub const AGENT_PATH_ROOT: &str = "/root";

pub const AGENT_PATH_MORPHEUS: &str = "/morpheus";

const MAX_AGENT_PATH_BYTES: usize = 1024;
const MAX_AGENT_PATH_SEGMENTS: usize = 64;
const MAX_AGENT_PATH_SEGMENT_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathError {

    Empty,

    TooLong {

        bytes: usize,

        max: usize,
    },

    MustBeAbsolute,

    InvalidSegment {

        segment: String,

        reason: AgentPathSegmentError,
    },

    TooManySegments {

        count: usize,

        max: usize,
    },

    RelativeTraversal,
}

impl AgentPathError {

    pub const fn code(&self) -> &'static str {
        match self {
            Self::Empty => "agent_path_empty",
            Self::TooLong { .. } => "agent_path_too_long",
            Self::MustBeAbsolute => "agent_path_must_be_absolute",
            Self::InvalidSegment {
                reason: AgentPathSegmentError::Reserved,
                ..
            } => "agent_path_reserved_segment",
            Self::InvalidSegment {
                reason: AgentPathSegmentError::TooLong { .. },
                ..
            } => "agent_path_segment_too_long",
            Self::InvalidSegment { .. } => "agent_path_invalid_segment",
            Self::TooManySegments { .. } => "agent_path_too_many_segments",
            Self::RelativeTraversal => "agent_path_relative_traversal",
        }
    }
}

impl fmt::Display for AgentPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("agent path must not be empty"),
            Self::TooLong { bytes, max } => {
                write!(formatter, "agent path is {bytes} bytes; maximum is {max}")
            }
            Self::MustBeAbsolute => {
                formatter.write_str("agent path must be absolute and start with /root or /morpheus")
            }
            Self::InvalidSegment { segment, reason } => {
                write!(formatter, "invalid agent path segment {segment:?}: {reason}")
            }
            Self::TooManySegments { count, max } => {
                write!(formatter, "agent path has {count} segments; maximum is {max}")
            }
            Self::RelativeTraversal => formatter.write_str(
                "relative agent path may only traverse downward; '..' and '.' are forbidden",
            ),
        }
    }
}

impl std::error::Error for AgentPathError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathSegmentError {

    Empty,

    InvalidCharacter,

    Reserved,

    TooLong {

        bytes: usize,

        max: usize,
    },
}

impl fmt::Display for AgentPathSegmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("segment must not be empty"),
            Self::InvalidCharacter => formatter
                .write_str("segment may only contain lowercase ASCII letters, digits and '_'"),
            Self::Reserved => formatter.write_str("segment is reserved"),
            Self::TooLong { bytes, max } => {
                write!(formatter, "segment is {bytes} bytes; maximum is {max}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentPath(String);

impl AgentPath {

    pub fn root() -> Self {
        Self(AGENT_PATH_ROOT.to_string())
    }

    pub fn morpheus() -> Self {
        Self(AGENT_PATH_MORPHEUS.to_string())
    }

    pub fn parse(raw: &str) -> Result<Self, AgentPathError> {
        if raw.is_empty() {
            return Err(AgentPathError::Empty);
        }
        if raw.len() > MAX_AGENT_PATH_BYTES {
            return Err(AgentPathError::TooLong {
                bytes: raw.len(),
                max: MAX_AGENT_PATH_BYTES,
            });
        }
        if !raw.starts_with('/') {
            return Err(AgentPathError::MustBeAbsolute);
        }
        if raw.ends_with('/') {
            return Err(AgentPathError::InvalidSegment {
                segment: String::new(),
                reason: AgentPathSegmentError::Empty,
            });
        }

        let mut parts = raw.split('/');
        if parts.next() != Some("") {
            return Err(AgentPathError::MustBeAbsolute);
        }
        let Some(namespace) = parts.next() else {
            return Err(AgentPathError::MustBeAbsolute);
        };
        if namespace != "root" && namespace != "morpheus" {
            return Err(AgentPathError::MustBeAbsolute);
        }

        let segments = parts.collect::<Vec<_>>();
        validate_segments(&segments)?;
        Ok(Self(raw.to_string()))
    }

    pub fn resolve(&self, reference: &str) -> Result<Self, AgentPathError> {
        if reference.is_empty() {
            return Err(AgentPathError::Empty);
        }
        if reference.starts_with('/') {
            return Self::parse(reference);
        }

        let segments = reference.split('/').collect::<Vec<_>>();
        if segments
            .iter()
            .any(|segment| *segment == "." || *segment == "..")
        {
            return Err(AgentPathError::RelativeTraversal);
        }
        validate_segments(&segments)?;

        let joined = format!("{}/{reference}", self.0);
        Self::parse(&joined)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_morpheus(&self) -> bool {
        self.0 == AGENT_PATH_MORPHEUS || self.0.starts_with("/morpheus/")
    }

    pub fn is_root(&self) -> bool {
        self.0 == AGENT_PATH_ROOT
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').skip(2)
    }

    pub fn depth(&self) -> usize {
        self.segments().count()
    }

    pub fn name(&self) -> Option<&str> {
        self.segments().last()
    }

    pub fn parent(&self) -> Option<Self> {
        if self.depth() == 0 {
            return None;
        }
        let mut parts = self.0.rsplitn(2, '/');
        let _last = parts.next();
        let parent = parts.next()?;
        Some(Self(parent.to_string()))
    }

    pub fn child(&self, segment: &str) -> Result<Self, AgentPathError> {
        validate_segment(segment)?;
        let child = format!("{}/{segment}", self.0);
        Self::parse(&child)
    }

    pub fn is_descendant_of(&self, ancestor: &Self) -> bool {
        if self.is_morpheus() != ancestor.is_morpheus() || self == ancestor {
            return false;
        }
        let prefix = format!("{}/", ancestor.0);
        self.0.starts_with(&prefix)
    }

    pub fn is_at_or_below(&self, prefix: &Self) -> bool {
        self == prefix || self.is_descendant_of(prefix)
    }
}

impl TryFrom<&str> for AgentPath {
    type Error = AgentPathError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<AgentPath> for String {
    fn from(value: AgentPath) -> Self {
        value.0
    }
}

impl AsRef<str> for AgentPath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for AgentPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for AgentPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AgentPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentActor {

    User,

    AgentPath(AgentPath),

    SessionId(SessionId),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentDelivery {

    Queue,

    #[default]
    Trigger,

    Interrupt,

    Steer,

    Interject,
}

impl InterAgentDelivery {

    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalKind {

    Completed,

    Failed,

    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTerminalNotification {

    pub child_session_id: SessionId,

    pub child_path: AgentPath,

    pub kind: SubagentTerminalKind,

    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSpawnConfig {

    pub agent_path: AgentPath,

    pub model: Option<String>,

    pub allow_tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentView {

    pub session_id: SessionId,

    pub agent_path: AgentPath,

    pub status: String,
}

fn validate_segments(segments: &[&str]) -> Result<(), AgentPathError> {
    if segments.len() > MAX_AGENT_PATH_SEGMENTS {
        return Err(AgentPathError::TooManySegments {
            count: segments.len(),
            max: MAX_AGENT_PATH_SEGMENTS,
        });
    }
    for segment in segments {
        validate_segment(segment)?;
    }
    Ok(())
}

fn validate_segment(segment: &str) -> Result<(), AgentPathError> {
    if segment.is_empty() {
        return Err(AgentPathError::InvalidSegment {
            segment: String::new(),
            reason: AgentPathSegmentError::Empty,
        });
    }
    if segment.len() > MAX_AGENT_PATH_SEGMENT_BYTES {
        return Err(AgentPathError::InvalidSegment {
            segment: segment.to_string(),
            reason: AgentPathSegmentError::TooLong {
                bytes: segment.len(),
                max: MAX_AGENT_PATH_SEGMENT_BYTES,
            },
        });
    }
    if matches!(segment, "root" | "." | "..") {
        return Err(AgentPathError::InvalidSegment {
            segment: segment.to_string(),
            reason: AgentPathSegmentError::Reserved,
        });
    }
    if !segment
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(AgentPathError::InvalidSegment {
            segment: segment.to_string(),
            reason: AgentPathSegmentError::InvalidCharacter,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(raw: &str) -> AgentPath {
        AgentPath::parse(raw).expect("valid agent path")
    }

    #[test]
    fn parses_root_and_descendants() {
        let root = AgentPath::root();
        assert_eq!(root.as_str(), "/root");
        assert!(root.is_root());
        assert!(!root.is_morpheus());
        assert_eq!(root.depth(), 0);
        assert_eq!(root.name(), None);

        let child = path("/root/explore_task");
        assert_eq!(child.depth(), 1);
        assert_eq!(child.name(), Some("explore_task"));
        assert_eq!(child.parent(), Some(root.clone()));
        assert!(child.is_descendant_of(&root));
        assert!(child.is_at_or_below(&root));
        assert!(!root.is_descendant_of(&child));
    }

    #[test]
    fn resolves_relative_paths_downward() {
        let base = path("/root/review");
        assert_eq!(
            base.resolve("tests").expect("relative child"),
            path("/root/review/tests")
        );
        assert_eq!(
            base.resolve("tests/unit").expect("nested relative child"),
            path("/root/review/tests/unit")
        );
        assert_eq!(
            base.resolve("/root/other").expect("absolute sibling"),
            path("/root/other")
        );
    }

    #[test]
    fn rejects_relative_traversal() {
        let base = path("/root/review");
        assert_eq!(base.resolve(".."), Err(AgentPathError::RelativeTraversal));
        assert_eq!(
            base.resolve("../other"),
            Err(AgentPathError::RelativeTraversal)
        );
        assert_eq!(
            base.resolve("./child"),
            Err(AgentPathError::RelativeTraversal)
        );
    }

    #[test]
    fn rejects_invalid_absolute_paths() {
        for raw in ["", "root", "/", "/root/", "/other", "/root//child"] {
            assert!(
                AgentPath::parse(raw).is_err(),
                "{raw:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_invalid_or_reserved_segments() {
        for raw in [
            "/root/root",
            "/root/.",
            "/root/..",
            "/root/UPPER",
            "/root/with-dash",
        ] {
            let error = AgentPath::parse(raw).expect_err("must reject");
            assert!(
                matches!(error, AgentPathError::InvalidSegment { .. }),
                "{raw:?} produced {error:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_paths_and_segments() {
        let long_segment = "a".repeat(MAX_AGENT_PATH_SEGMENT_BYTES + 1);
        let error = AgentPath::parse(&format!("/root/{long_segment}"))
            .expect_err("long segment must fail");
        assert!(matches!(
            error,
            AgentPathError::InvalidSegment {
                reason: AgentPathSegmentError::TooLong { .. },
                ..
            }
        ));

        let long_path = format!(
            "/root/{}",
            std::iter::repeat_n("abcde", MAX_AGENT_PATH_SEGMENTS + 1)
                .collect::<Vec<_>>()
                .join("/")
        );
        assert!(AgentPath::parse(&long_path).is_err());
    }

    #[test]
    fn preserves_morpheus_as_internal_namespace() {
        let morpheus = AgentPath::morpheus();
        assert!(morpheus.is_morpheus());
        assert!(!morpheus.is_root());
        assert_eq!(morpheus.parent(), None);

        assert!(!morpheus.is_descendant_of(&AgentPath::root()));
        assert!(!AgentPath::root().is_descendant_of(&morpheus));

        let internal = path("/morpheus/worker");
        assert_eq!(internal.parent(), Some(morpheus.clone()));
        assert!(internal.is_descendant_of(&morpheus));
    }

    #[test]
    fn prefix_matching_is_component_aware() {
        let prefix = path("/root/a");
        assert!(path("/root/a").is_at_or_below(&prefix));
        assert!(path("/root/a/b").is_at_or_below(&prefix));
        assert!(!path("/root/ab").is_at_or_below(&prefix));
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(AgentPathError::Empty.code(), "agent_path_empty");
        assert_eq!(
            AgentPathError::MustBeAbsolute.code(),
            "agent_path_must_be_absolute"
        );
        assert_eq!(
            AgentPathError::RelativeTraversal.code(),
            "agent_path_relative_traversal"
        );
    }
}
