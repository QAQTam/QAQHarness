//! Strong-typed `postcard` RPC contract for the sandboxed `fs-worker` (ADR-0088).
//!
//! No `serde_json` types are allowed here; errors preserve `PermissionDenied` so
//! the host can translate OS sandbox rejections into structured approval cards.

use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsErrorKind {
    PermissionDenied,
    ReadOnlyFilesystem,
    NotFound,
    AlreadyExists,
    IsADirectory,
    NotADirectory,
    InvalidInput,
    LimitExceeded,
    Io,
}

impl FsErrorKind {
    pub fn from_io(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::ReadOnlyFilesystem => Self::ReadOnlyFilesystem,
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            io::ErrorKind::IsADirectory => Self::IsADirectory,
            io::ErrorKind::NotADirectory => Self::NotADirectory,
            io::ErrorKind::InvalidInput => Self::InvalidInput,
            _ => Self::Io,
        }
    }

    /// True when the OS sandbox kernel boundary rejected access (`EACCES`/`EPERM`/`EROFS`).
    pub fn is_sandbox_denial(self) -> bool {
        matches!(self, Self::PermissionDenied | Self::ReadOnlyFilesystem)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsError {
    pub kind: FsErrorKind,
    pub message: String,
}

impl FsError {
    pub fn new(kind: FsErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn from_io(err: &io::Error) -> Self {
        Self {
            kind: FsErrorKind::from_io(err.kind()),
            message: err.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsMetadata {
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub modified_unix_ms: Option<u64>,
    pub readonly: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsWalkEntry {
    pub path: PathBuf,
    pub is_dir: bool,
    pub len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsGrepMatch {
    pub path: PathBuf,
    pub line: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsRequest {
    Ping,
    Stat {
        path: PathBuf,
        follow_symlinks: bool,
    },
    Read {
        path: PathBuf,
        max_bytes: Option<u64>,
    },
    ListDir {
        path: PathBuf,
    },
    WriteAtomic {
        path: PathBuf,
        bytes: Vec<u8>,
        create_parents: bool,
    },
    CreateDirAll {
        path: PathBuf,
    },
    RemoveFile {
        path: PathBuf,
    },
    RemoveDirAll {
        path: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Walk {
        root: PathBuf,
        max_depth: Option<u32>,
        max_entries: Option<usize>,
    },
    Grep {
        root: PathBuf,
        needle: String,
        case_sensitive: bool,
        max_matches: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsResponse {
    Pong { protocol_version: u32 },
    Metadata(FsMetadata),
    Bytes { data: Vec<u8>, truncated: bool },
    DirEntries(Vec<FsDirEntry>),
    WalkEntries {
        entries: Vec<FsWalkEntry>,
        truncated: bool,
    },
    GrepMatches {
        matches: Vec<FsGrepMatch>,
        truncated: bool,
    },
    Unit,
    Error(FsError),
}
