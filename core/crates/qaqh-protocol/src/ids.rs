//! 强类型 ID newtype 与内容寻址哈希（线缆词汇表的身份面）。
//!
//! 每个 ID 都是**独立类型**而不是裸 `String`：跨域误用（把 `TurnId` 传成
//! `SessionId`）在编译期就失败。结构校验一律 **Fail-Closed**——空串、超长、
//! 路径分隔符、`.`/`..`、控制字符全部拒绝，因为 ID 会直接进 SQL 参数与磁盘文件名。

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU8;
use std::simd::prelude::*;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// 单个 ID 的字节上限（128 字节足够容纳 `SES-` + ULID 与复合派生 id）。
pub const MAX_ID_LEN: usize = 128;

/// 栈内联上限（31 字节）：100% 覆盖 `SES-`/`BLK-`/`TRN-`/`CALL-`/`INP-`/`INT-` + 26B ULID，
/// 零堆分配且配合 `NonZeroU8` niche 压缩至 32 字节（半条 Cache Line）。
const INLINE_ID_CAP: usize = 31;

/// ID 构造失败原因（结构校验的唯一错误面）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    /// 空字符串。
    #[error("{kind} 不能为空")]
    Empty {
        /// 触发校验的 ID 种类名。
        kind: &'static str,
    },
    /// 超过 [`MAX_ID_LEN`]。
    #[error("{kind} 超过 id 长度上限（实际 {len} 字节）")]
    TooLong {
        /// 触发校验的 ID 种类名。
        kind: &'static str,
        /// 实际字节数。
        len: usize,
    },
    /// 含控制字符（含 NUL）。
    #[error("{kind} 含控制字符（U+{codepoint:04X}）")]
    ControlChar {
        /// 触发校验的 ID 种类名。
        kind: &'static str,
        /// 违规码位。
        codepoint: u32,
    },
    /// 含路径分隔符。
    #[error("{kind} 不得含路径分隔符")]
    PathSeparator {
        /// 触发校验的 ID 种类名。
        kind: &'static str,
    },
    /// 为路径穿越分量。
    #[error("{kind} 不得为 `.` 或 `..`")]
    PathComponent {
        /// 触发校验的 ID 种类名。
        kind: &'static str,
    },
    /// 内容哈希长度不合法。
    #[error("ContentHash 必须是小写 hex 的 64 个字符（实际 {len}）")]
    ContentHashLength {
        /// 实际字符数。
        len: usize,
    },
    /// 内容哈希含非 hex 字符。
    #[error("ContentHash 含非 hex 字符")]
    ContentHashChar,
}

#[cold]
#[inline(never)]
fn validate_id_slow(kind: &'static str, raw: &str) -> Result<(), IdError> {
    if raw.contains('/') || raw.contains('\\') {
        return Err(IdError::PathSeparator { kind });
    }
    for character in raw.chars() {
        if character.is_control() {
            return Err(IdError::ControlChar {
                kind,
                codepoint: character as u32,
            });
        }
    }
    Ok(())
}

/// 128-bit SIMD (`u8x16`，原生 SSE2 满速、零 AVX2 依赖) 一次校验 16 字节：
/// 命中非 ASCII / 控制字符 / 路径分隔符时转冷路径做精确错误分类，保持 100% Fail-Closed。
#[inline]
fn validate_id(kind: &'static str, raw: &str) -> Result<(), IdError> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return Err(IdError::Empty { kind });
    }
    if len > MAX_ID_LEN {
        return Err(IdError::TooLong { kind, len });
    }
    if bytes == b"." || bytes == b".." {
        return Err(IdError::PathComponent { kind });
    }

    let mut chunks = bytes.chunks_exact(16);
    for chunk in &mut chunks {
        let v = u8x16::from_slice(chunk);
        let bad = v.simd_ge(u8x16::splat(0x80))
            | v.simd_lt(u8x16::splat(0x20))
            | v.simd_eq(u8x16::splat(0x7F))
            | v.simd_eq(u8x16::splat(b'/'))
            | v.simd_eq(u8x16::splat(b'\\'));
        if bad.any() {
            return validate_id_slow(kind, raw);
        }
    }
    for &b in chunks.remainder() {
        if b >= 0x80 || b < 0x20 || b == 0x7F || b == b'/' || b == b'\\' {
            return validate_id_slow(kind, raw);
        }
    }
    Ok(())
}

/// 紧凑 SSO ID 存储：长度 `<= 31` 字节全栈内联（零堆分配），超长走 `Arc<str>`（克隆仅原子 +1）。
#[derive(Clone)]
enum CompactId {
    Inline {
        buf: [u8; INLINE_ID_CAP],
        len: NonZeroU8,
    },
    Heap(Arc<str>),
}

const _: () = assert!(std::mem::size_of::<CompactId>() == 32);

impl CompactId {
    #[inline]
    fn from_validated(raw: &str) -> Self {
        let bytes = raw.as_bytes();
        if let Some(len) = u8::try_from(bytes.len())
            .ok()
            .filter(|&n| (n as usize) <= INLINE_ID_CAP)
            .and_then(NonZeroU8::new)
        {
            let mut buf = [0u8; INLINE_ID_CAP];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self::Inline { buf, len }
        } else {
            Self::Heap(Arc::from(raw))
        }
    }

    #[inline]
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Inline { buf, len } => &buf[..usize::from(len.get())],
            Self::Heap(arc) => arc.as_bytes(),
        }
    }

    #[inline]
    #[allow(unsafe_code)]
    fn as_str(&self) -> &str {
        match self {
            Self::Inline { buf, len } => {
                let slice = &buf[..usize::from(len.get())];
                unsafe { std::str::from_utf8_unchecked(slice) }
            }
            Self::Heap(arc) => arc,
        }
    }
}

impl PartialEq for CompactId {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for CompactId {}

impl PartialOrd for CompactId {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CompactId {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for CompactId {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(CompactId);

        impl Serialize for $name {
            #[inline]
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                struct IdVisitor;

                impl serde::de::Visitor<'_> for IdVisitor {
                    type Value = $name;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str(concat!("a valid ", $kind, " string"))
                    }

                    #[inline]
                    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
                    where
                        E: serde::de::Error,
                    {
                        $name::new(value).map_err(E::custom)
                    }
                }

                deserializer.deserialize_str(IdVisitor)
            }
        }

        impl $name {
            /// 构造并校验 ID（失败一律 [`IdError`]，不做截断或清洗；长度 `<= 31B` 零堆分配）。
            #[inline]
            pub fn new(raw: impl AsRef<str>) -> Result<Self, IdError> {
                let raw = raw.as_ref();
                validate_id($kind, raw)?;
                Ok(Self(CompactId::from_validated(raw)))
            }

            /// 以字符串切片视图读取 ID。
            #[inline]
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl AsRef<str> for $name {
            #[inline]
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, concat!($kind, "({})"), self.as_str())
            }
        }
    };
}

string_id!(
    /// 会话 id（`SES-…`）。
    SessionId,
    "SessionId"
);
string_id!(
    /// 回合 id。
    TurnId,
    "TurnId"
);
string_id!(
    /// 时间线块 id。
    BlockId,
    "BlockId"
);
string_id!(
    /// 工具调用 id。
    ToolCallId,
    "ToolCallId"
);
string_id!(
    /// 用户输入 id。
    InputId,
    "InputId"
);
string_id!(
    /// 交互（审批 / 提问）id。
    InteractionId,
    "InteractionId"
);
string_id!(
    /// 后台执行会话 id。
    ExecSessionId,
    "ExecSessionId"
);
string_id!(
    /// 工作区 id。
    WorkspaceId,
    "WorkspaceId"
);

/// SHA-256 内容寻址哈希（32 字节裸值，线缆上按字节序列传递）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    /// 由裸字节构造。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 读取裸字节视图。
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 由 hex 文本构造（大小写均可，长度或字符非法一律 [`IdError`]）。
    pub fn from_hex(raw: &str) -> Result<Self, IdError> {
        let bytes = hex::decode(raw).map_err(|error| match error {
            hex::FromHexError::InvalidStringLength | hex::FromHexError::OddLength => {
                IdError::ContentHashLength { len: raw.len() }
            }
            _ => IdError::ContentHashChar,
        })?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| IdError::ContentHashLength { len: raw.len() })?;
        Ok(Self(array))
    }

    /// 转为小写 hex 文本（磁盘文件名与 blob 路径的唯一表示）。
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ContentHash({})", hex::encode(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed_ids_round_trip_through_the_string_view() {
        let id = SessionId::new("SES-01M8CJZ6RV4A70EV0V0ABFXV2V").expect("valid");
        assert_eq!(id.as_str(), "SES-01M8CJZ6RV4A70EV0V0ABFXV2V");
        assert_eq!(id.to_string(), "SES-01M8CJZ6RV4A70EV0V0ABFXV2V");
        assert_eq!(format!("{id:?}"), "SessionId(SES-01M8CJZ6RV4A70EV0V0ABFXV2V)");
    }

    #[test]
    fn ids_are_distinct_types_not_interchangeable_strings() {
        let raw = "01H8ZZZZZZZZZZZZZZZZZZZZZZ";
        let turn = TurnId::new(raw).expect("valid");
        let session = SessionId::new(raw).expect("valid");
        assert_eq!(turn.as_str(), session.as_str());
        assert_eq!(format!("{turn:?}"), "TurnId(01H8ZZZZZZZZZZZZZZZZZZZZZZ)");
    }

    #[test]
    fn structural_validation_blocks_path_traversal_and_invisible_junk() {
        assert_eq!(SessionId::new(""), Err(IdError::Empty { kind: "SessionId" }));
        assert_eq!(
            SessionId::new(".."),
            Err(IdError::PathComponent { kind: "SessionId" })
        );
        assert_eq!(
            SessionId::new("a/b"),
            Err(IdError::PathSeparator { kind: "SessionId" })
        );
        assert_eq!(
            SessionId::new("a\\b"),
            Err(IdError::PathSeparator { kind: "SessionId" })
        );
        assert_eq!(
            SessionId::new("a\u{0}b"),
            Err(IdError::ControlChar {
                kind: "SessionId",
                codepoint: 0
            })
        );
        assert_eq!(
            ExecSessionId::new("x".repeat(MAX_ID_LEN + 1)),
            Err(IdError::TooLong {
                kind: "ExecSessionId",
                len: MAX_ID_LEN + 1
            })
        );
        assert!(ExecSessionId::new("x".repeat(MAX_ID_LEN)).is_ok());
    }

    #[test]
    fn deserializing_malformed_id_fails_closed() {
        use serde::de::IntoDeserializer;
        use serde::de::value::Error as DeError;

        let ok: Result<SessionId, DeError> =
            SessionId::deserialize("SES-01M8CJZ6RV4A70EV0V0ABFXV2V".into_deserializer());
        assert_eq!(
            ok.expect("合法 id 反序列化必须通过").as_str(),
            "SES-01M8CJZ6RV4A70EV0V0ABFXV2V"
        );

        let too_long = "x".repeat(MAX_ID_LEN + 1);
        for bad in [
            "",
            ".",
            "..",
            "../etc/passwd",
            "a/b",
            "a\\b",
            "a\u{0}b",
            too_long.as_str(),
        ] {
            let err: Result<SessionId, DeError> = SessionId::deserialize(bad.into_deserializer());
            assert!(err.is_err(), "反序列化非法 id `{bad:?}` 必须被拒");
            let exec_err: Result<ExecSessionId, DeError> =
                ExecSessionId::deserialize(bad.into_deserializer());
            assert!(exec_err.is_err(), "反序列化非法 ExecSessionId `{bad:?}` 必须被拒");
        }
    }

    #[test]
    fn content_hash_round_trips_between_bytes_and_hex() {
        let hex_text = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let hash = ContentHash::from_hex(hex_text).expect("valid hex");
        assert_eq!(hash.to_hex(), hex_text);
        assert_eq!(ContentHash::from_bytes(*hash.as_bytes()), hash);

        let upper = hex_text.to_ascii_uppercase();
        assert_eq!(ContentHash::from_hex(&upper).expect("valid hex"), hash);
        assert_eq!(
            ContentHash::from_hex("abc"),
            Err(IdError::ContentHashLength { len: 3 })
        );
        assert_eq!(
            ContentHash::from_hex(&"z".repeat(64)),
            Err(IdError::ContentHashChar)
        );
    }
}