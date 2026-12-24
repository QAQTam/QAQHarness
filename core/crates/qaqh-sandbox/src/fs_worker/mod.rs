//! Session-scoped sandboxed `fs-worker` RPC module (ADR-0088).
//!
//! Frame format: 4-byte big-endian length prefix followed by a `postcard` payload.
//! Zero-length or oversized frames fail closed with `InvalidData`.

pub mod client;
pub mod protocol;
pub mod server;

#[cfg(test)]
mod tests;

use std::io::{self, Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

pub use client::{FsWorkerClient, SandboxedFsWorker};
pub use protocol::{
    FsDirEntry, FsError, FsErrorKind, FsGrepMatch, FsMetadata, FsRequest, FsResponse, FsWalkEntry,
};
pub use server::{handle_request, serve_stream};

pub const FS_WORKER_SUBCOMMAND: &str = "__qaqh-sandbox-fs-worker";
pub const FS_WORKER_PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_WALK_ENTRIES: usize = 50_000;
pub const MAX_GREP_MATCHES: usize = 10_000;
pub const MAX_GREP_FILE_BYTES: u64 = 4 * 1024 * 1024;

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let payload = postcard::to_allocvec(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("fs-worker frame size {} out of bounds", payload.len()),
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "fs-worker frame too large"))?;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> io::Result<Option<T>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid fs-worker frame length {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let value = postcard::from_bytes(&buf)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
    Ok(Some(value))
}

/// Entrypoint for running the `fs-worker` RPC loop over stdin/stdout inside an
/// OS-sandboxed child process.
pub fn fs_worker_main() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    match serve_stream(&mut reader, &mut writer) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("[qaqh-sandbox-fs-worker] fatal: {err}");
            1
        }
    }
}
