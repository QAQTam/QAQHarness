
use std::fmt;

use serde::{Deserialize, Serialize};

pub const MAX_ID_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("{kind} 不能为空")]
    Empty { kind: &'static str },
    #[error("{kind} 超过 id 长度上限（实际 {len} 字节）")]
    TooLong { kind: &'static str, len: usize },
    #[error("{kind} 含控制字符（U+{codepoint:04X}）")]
    ControlChar { kind: &'static str, codepoint: u32 },
    #[error("{kind} 不得含路径分隔符")]
    PathSeparator { kind: &'static str },
    #[error("{kind} 不得为 `.` 或 `..`")]
    PathComponent { kind: &'static str },
    #[error("ContentHash 必须是小写 hex 的 64 个字符（实际 {len}）")]
    ContentHashLength { len: usize },
    #[error("ContentHash 含非 hex 字符")]
    ContentHashChar,
}

fn validate_id(kind: &'static str, raw: &str) -> Result<(), IdError> {
    if raw.is_empty() {
        return Err(IdError::Empty { kind });
    }
    if raw.len() > MAX_ID_LEN {
        return Err(IdError::TooLong {
            kind,
            len: raw.len(),
        });
    }
    if raw == "." || raw == ".." {
        return Err(IdError::PathComponent { kind });
    }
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

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }

        impl $name {

            pub fn new(raw: impl Into<String>) -> Result<Self, IdError> {
                let raw = raw.into();
                validate_id($kind, &raw)?;
                Ok(Self(raw))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, concat!($kind, "({})"), self.0)
            }
        }
    };
}

string_id!(

    SessionId,
    "SessionId"
);
string_id!(

    TurnId,
    "TurnId"
);
string_id!(

    BlockId,
    "BlockId"
);
string_id!(

    ToolCallId,
    "ToolCallId"
);
string_id!(

    InputId,
    "InputId"
);
string_id!(

    InteractionId,
    "InteractionId"
);
string_id!(

    ExecSessionId,
    "ExecSessionId"
);
string_id!(

    WorkspaceId,
    "WorkspaceId"
);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentHash([u8; 32]);

impl ContentHash {

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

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
