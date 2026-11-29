//! Agent 身份与跨代理协作原语（自 v4.10 P5-0 起为唯一权威;原 `fact/agent.rs`
//! 精简纯化迁入，`v4.10` P5-0 冻结）。
//!
//! [`AgentPath`] 是代理在根树中的模型可读地址。它与代理会话 UUID
//! （`AgentId = SessionId`）刻意分离：UUID 标识持久记录，路径提供稳定导航、
//! 归属与前缀列举。线缆表示是字符串，反序列化总是重新校验语法，
//! 因此畸形路径无法经任何编码通道进入规范事实。

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ids::SessionId;

/// 用户可见代理树的根路径。
pub const AGENT_PATH_ROOT: &str = "/root";
/// 内部运行时命名空间的根路径。
pub const AGENT_PATH_MORPHEUS: &str = "/morpheus";

const MAX_AGENT_PATH_BYTES: usize = 1024;
const MAX_AGENT_PATH_SEGMENTS: usize = 64;
const MAX_AGENT_PATH_SEGMENT_BYTES: usize = 64;

/// 代理路径解析与寻址的稳定校验错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathError {
    /// 空路径。
    Empty,
    /// 路径总字节数超限。
    TooLong {
        /// 实际字节数。
        bytes: usize,
        /// 上限。
        max: usize,
    },
    /// 必须以 `/root` 或 `/morpheus` 起头的绝对路径。
    MustBeAbsolute,
    /// 段非法。
    InvalidSegment {
        /// 出错的段。
        segment: String,
        /// 段级失败原因。
        reason: AgentPathSegmentError,
    },
    /// 段数量超限。
    TooManySegments {
        /// 实际段数。
        count: usize,
        /// 上限。
        max: usize,
    },
    /// 相对引用试图向上遍历（`..` / `.`）。
    RelativeTraversal,
}

impl AgentPathError {
    /// 稳定机读码（线缆/API 错误映射用）。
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

/// 单个路径段的失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathSegmentError {
    /// 空段。
    Empty,
    /// 非法字符（仅允许小写 ASCII 字母、数字与 `_`）。
    InvalidCharacter,
    /// 保留段（`root` 等）。
    Reserved,
    /// 段字节超限。
    TooLong {
        /// 实际字节数。
        bytes: usize,
        /// 上限。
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

/// 代理的绝对规范路径。
///
/// 线缆表示是字符串；反序列化总是重新校验语法，畸形路径无法进入
/// 规范事实或线缆 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentPath(String);

impl AgentPath {
    /// 根路径 `/root`。
    pub fn root() -> Self {
        Self(AGENT_PATH_ROOT.to_string())
    }

    /// 内部命名空间根 `/morpheus`。
    pub fn morpheus() -> Self {
        Self(AGENT_PATH_MORPHEUS.to_string())
    }

    /// 解析绝对规范路径（语法 Fail-Closed，不做任何归一化改写）。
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

    /// 从本路径解析相对或绝对引用。
    ///
    /// 相对引用只能向下延伸当前子树；绝对引用可选同一或另一棵根树中的
    /// 任意路径，同树归属由通信层负责强制。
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

    /// 规范字符串形式。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 是否为内部运行时命名空间 `/morpheus`。
    pub fn is_morpheus(&self) -> bool {
        self.0 == AGENT_PATH_MORPHEUS || self.0.starts_with("/morpheus/")
    }

    /// 是否为用户可见代理树的根。
    pub fn is_root(&self) -> bool {
        self.0 == AGENT_PATH_ROOT
    }

    /// 按段迭代（跳过命名空间与根段）。
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').skip(2)
    }

    /// 深度（根为 0）。
    pub fn depth(&self) -> usize {
        self.segments().count()
    }

    /// 最后一段名（根为 `None`）。
    pub fn name(&self) -> Option<&str> {
        self.segments().last()
    }

    /// 父路径（根为 `None`）。
    pub fn parent(&self) -> Option<Self> {
        if self.depth() == 0 {
            return None;
        }
        let mut parts = self.0.rsplitn(2, '/');
        let _last = parts.next();
        let parent = parts.next()?;
        Some(Self(parent.to_string()))
    }

    /// 追加一个子段。
    pub fn child(&self, segment: &str) -> Result<Self, AgentPathError> {
        validate_segment(segment)?;
        let child = format!("{}/{segment}", self.0);
        Self::parse(&child)
    }

    /// 是否为 `ancestor` 的严格后代（跨树恒否）。
    pub fn is_descendant_of(&self, ancestor: &Self) -> bool {
        if self.is_morpheus() != ancestor.is_morpheus() || self == ancestor {
            return false;
        }
        let prefix = format!("{}/", ancestor.0);
        self.0.starts_with(&prefix)
    }

    /// 组件感知前缀判定（`list_agents` 语义：`/root/ab` 不在 `/root/a` 下）。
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

/// 跨代理消息的发起方 / 接收方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentActor {
    /// 人类用户。
    User,
    /// 代理路径寻址。
    AgentPath(AgentPath),
    /// 会话 id 寻址。
    SessionId(SessionId),
}

/// 跨代理信封的路由头（载荷由承载事件表达）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterAgentEnvelope {
    /// 发起方。
    pub from: InterAgentActor,
    /// 接收方。
    pub to: InterAgentActor,
    /// 回执目标会话（`None` = 不需要回执）。
    pub reply_to: Option<SessionId>,
}

/// 子代理终态类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalKind {
    /// 正常完成。
    Completed,
    /// 失败退出。
    Failed,
    /// 被取消。
    Cancelled,
}

/// 子代理终态通知（终态必达，父会话据此恢复调度）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTerminalNotification {
    /// 子会话 id。
    pub child_session_id: SessionId,
    /// 子代理路径。
    pub child_path: AgentPath,
    /// 终态类别。
    pub kind: SubagentTerminalKind,
    /// 终态摘要。
    pub summary: String,
}

/// 子代理派生配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSpawnConfig {
    /// 目标代理路径（父路径的子段）。
    pub agent_path: AgentPath,
    /// 覆盖模型（`None` = 继承父会话）。
    pub model: Option<String>,
    /// 工具白名单（逐字工具名）。
    pub allow_tools: Vec<String>,
}

/// 子代理运行视图（`list_agents` 面向模型的行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentView {
    /// 会话 id。
    pub session_id: SessionId,
    /// 代理路径。
    pub agent_path: AgentPath,
    /// 运行状态。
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
        // 跨树互不为后代。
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
