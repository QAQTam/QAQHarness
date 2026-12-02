//! Agent 域词汇：层级代理路径、跨代理投递枚举与子代理视图。
//!
//! ## `AgentPath` 的退场登记（`ADR-0053`）
//!
//! [`AgentPath`] 与 [`crate::team::TeamAgentSnapshot::parent_agent_path`] 是
//! **`27.0.0-alpha.1` 退场目标**（`ADR-0053`）：多端联动原语落地后，层级代理路径
//! 由会话级身份取代。在那之前它是活契约——不得新增消费方，也不得派生别名类型。
//!
//! 路径形状固定为 `/<namespace>[/<segment>…]`，`namespace` 只允许 `root`（用户侧）
//! 与 `morpheus`（内部侧）两个；每个 `segment` 只允许小写 ASCII 字母、数字与 `_`。
//! 校验一律 Fail-Closed：空串、超长、路径穿越分量、保留字、非法字符全部拒绝。

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ids::SessionId;

/// 用户侧根路径命名空间。
pub const AGENT_PATH_ROOT: &str = "/root";

/// 内部侧根路径命名空间。
pub const AGENT_PATH_MORPHEUS: &str = "/morpheus";

/// 整条路径的字节上限（含命名空间与分隔符）。
const MAX_AGENT_PATH_BYTES: usize = 1024;
/// 路径层级数上限（不含命名空间）。
const MAX_AGENT_PATH_SEGMENTS: usize = 64;
/// 单个 segment 的字节上限。
const MAX_AGENT_PATH_SEGMENT_BYTES: usize = 64;

/// 代理路径构造失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathError {
    /// 空串。
    Empty,
    /// 整条路径超过字节上限。
    TooLong {
        /// 实际字节数。
        bytes: usize,
        /// 允许的上限。
        max: usize,
    },
    /// 不是以 `/root` 或 `/morpheus` 开头的绝对路径。
    MustBeAbsolute,
    /// 某个 segment 不合法。
    InvalidSegment {
        /// 违规 segment 原文。
        segment: String,
        /// 具体违规原因。
        reason: AgentPathSegmentError,
    },
    /// 层级数超过上限。
    TooManySegments {
        /// 实际层级数。
        count: usize,
        /// 允许的上限。
        max: usize,
    },
    /// 相对路径里出现了 `.` / `..`（只允许向下拼接）。
    RelativeTraversal,
}

impl AgentPathError {
    /// 稳定的机器可判错误码（前端展示与日志聚合用，不随文案改动而变）。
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

/// 单个路径 segment 的违规原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPathSegmentError {
    /// 空 segment（连续 `/` 或结尾 `/`）。
    Empty,
    /// 含小写字母/数字/`_` 以外的字符。
    InvalidCharacter,
    /// 使用了保留字（`root` / `.` / `..`）。
    Reserved,
    /// 超过 segment 字节上限。
    TooLong {
        /// 实际字节数。
        bytes: usize,
        /// 允许的上限。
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

/// 已校验的层级代理路径。
///
/// 只能用 [`AgentPath::parse`] / [`AgentPath::root`] / [`AgentPath::morpheus`] /
/// [`AgentPath::child`] 构造（`String` 直构在本模块外不可达），反序列化同样走
/// [`AgentPath::parse`]：非法路径在解码期即被拒，不会带进内存态。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentPath(String);

impl AgentPath {
    /// 用户侧根路径 `/root`。
    pub fn root() -> Self {
        Self(AGENT_PATH_ROOT.to_string())
    }

    /// 内部侧根路径 `/morpheus`。
    pub fn morpheus() -> Self {
        Self(AGENT_PATH_MORPHEUS.to_string())
    }

    /// 解析并校验绝对路径。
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

    /// 以自身为基址解析一个引用：绝对引用直接重解析，相对引用只允许**向下**拼接。
    ///
    /// 相对引用里出现 `.` / `..` 一律 [`AgentPathError::RelativeTraversal`]
    /// ——代理路径不是文件系统路径，不允许向上逃逸（`ADR-0042` 铁律 5：身份不可自证）。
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

    /// 以字符串切片视图读取路径。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 是否属于内部侧（`/morpheus` 及其子路径）。
    pub fn is_morpheus(&self) -> bool {
        self.0 == AGENT_PATH_MORPHEUS || self.0.starts_with("/morpheus/")
    }

    /// 是否恰为用户侧根 `/root`。
    pub fn is_root(&self) -> bool {
        self.0 == AGENT_PATH_ROOT
    }

    /// 逐级遍历 path segment（不含命名空间）。
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').skip(2)
    }

    /// 路径层级数（根为 0）。
    pub fn depth(&self) -> usize {
        self.segments().count()
    }

    /// 最后一层 segment（根为 `None`）。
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

    /// 追加一层子路径（segment 必须先通过校验）。
    pub fn child(&self, segment: &str) -> Result<Self, AgentPathError> {
        validate_segment(segment)?;
        let child = format!("{}/{segment}", self.0);
        Self::parse(&child)
    }

    /// 是否为 `ancestor` 的严格后代（不跨命名空间）。
    pub fn is_descendant_of(&self, ancestor: &Self) -> bool {
        if self.is_morpheus() != ancestor.is_morpheus() || self == ancestor {
            return false;
        }
        let prefix = format!("{}/", ancestor.0);
        self.0.starts_with(&prefix)
    }

    /// 是否等于 `prefix` 或位于其下（按**分量**匹配，`/root/ab` 不属于 `/root/a`）。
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

/// 跨代理消息的发送者身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentActor {
    /// 用户。
    User,
    /// 某个代理路径。
    AgentPath(AgentPath),
    /// 某个会话。
    SessionId(SessionId),
}

/// 跨代理消息的投递方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentDelivery {
    /// 排队到下一回合边界，不唤醒空闲接收者。
    Queue,
    /// 默认：接收者空闲时开启新回合。
    #[default]
    Trigger,
    /// 打断接收者当前回合。
    Interrupt,
    /// 合并进接收者当前回合的下一个安全点。
    Steer,
    /// `Steer` 的别名口径（历史命名，语义同 [`InterAgentDelivery::Steer`]）。
    Interject,
}

impl InterAgentDelivery {
    /// 该方式在接收者空闲时是否会开启新回合。
    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    /// 该方式是否会打断接收者正在进行的回合。
    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

/// 子代理终态种类（全仓唯一定义）。
///
/// `SubagentTerminalNotification`（跨代理通知）与
/// [`crate::session::SubagentTerminalView`]（时间线视图）共同引用本枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalKind {
    /// 正常完成。
    Completed,
    /// 失败。
    Failed,
    /// 被取消。
    Cancelled,
    /// 超时。
    ///
    /// `postcard` 位置编码下这是第 4 变体（索引 3）：前三个变体索引不变，
    /// 老读者遇到该索引会解码失败而不是错位解释。
    TimedOut,
}

/// 子代理终态通知（随跨代理消息投递给父代理）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTerminalNotification {
    /// 子会话 id。
    pub child_session_id: SessionId,
    /// 子代理路径。
    pub child_path: AgentPath,
    /// 终态种类。
    pub kind: SubagentTerminalKind,
    /// 面向父代理的结果摘要。
    pub summary: String,
}

/// 子代理派生配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSpawnConfig {
    /// 子代理挂载路径。
    pub agent_path: AgentPath,
    /// 覆盖模型名（`None` 表示继承父代理）。
    pub model: Option<String>,
    /// 允许子代理使用的工具白名单。
    pub allow_tools: Vec<String>,
}

/// 子代理概况视图（团队面板）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentView {
    /// 子会话 id。
    pub session_id: SessionId,
    /// 子代理路径。
    pub agent_path: AgentPath,
    /// 展示用状态文案。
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