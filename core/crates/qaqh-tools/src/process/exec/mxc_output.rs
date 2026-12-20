//! Raw-byte decoding for MXC pipe captures.
//!
//! MXC hands back raw `Vec<u8>` stdout/stderr. Decoding follows the same
//! policy as the streaming pipe readers: valid UTF-8 is preserved verbatim and
//! bytes that do not form UTF-8 are decoded with the host OEM code page on
//! Windows before falling back to lossy UTF-8. Decoded text is forwarded to the
//! progress channel (the blocking MXC one-shot API only returns captured bytes
//! at exit, so forwarding happens after completion).

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use crate::process::{ExecOutputStream, ExecProgressSender};

const PROGRESS_CHUNK_BYTES: usize = 8192;

enum Step {
    AllValid,
    Prefix(usize),
    Incomplete,
    Invalid(usize),
}

pub(crate) fn decode_stream(
    raw: &[u8],
    progress: Option<&ExecProgressSender>,
    tool_call_id: &str,
    stream: ExecOutputStream,
    seq: &Arc<AtomicU64>,
) -> String {
    let mut decoded = String::new();
    let mut pending: Vec<u8> = raw.to_vec();
    loop {
        if pending.is_empty() {
            break;
        }
        let step = match std::str::from_utf8(&pending) {
            Ok(_) => Step::AllValid,
            Err(error) if error.valid_up_to() > 0 => Step::Prefix(error.valid_up_to()),
            Err(error) => match error.error_len() {
                Some(invalid) => Step::Invalid(invalid),
                None => Step::Incomplete,
            },
        };
        match step {
            Step::AllValid => {
                decoded.push_str(&String::from_utf8_lossy(&pending));
                pending.clear();
            }
            Step::Prefix(valid_up_to) => {
                if let Ok(prefix) = std::str::from_utf8(&pending[..valid_up_to]) {
                    decoded.push_str(prefix);
                }
                pending.drain(..valid_up_to);
            }
            Step::Incomplete => {
                // Truncated multibyte sequence at end of capture: lossy fallback.
                decoded.push_str(&String::from_utf8_lossy(&pending));
                pending.clear();
            }
            Step::Invalid(invalid_len) => {
                #[cfg(windows)]
                if let Some(text) = super::pipe::decode_windows_oem(&pending) {
                    decoded.push_str(&text);
                    pending.clear();
                    continue;
                }
                let replacement = String::from_utf8_lossy(&pending[..invalid_len]);
                decoded.push_str(&replacement);
                pending.drain(..invalid_len);
            }
        }
    }
    forward_progress(&decoded, progress, tool_call_id, stream, seq);
    decoded
}

fn forward_progress(
    decoded: &str,
    progress: Option<&ExecProgressSender>,
    tool_call_id: &str,
    stream: ExecOutputStream,
    seq: &Arc<AtomicU64>,
) {
    if progress.is_none() {
        return;
    }
    let mut chunk = String::new();
    for ch in decoded.chars() {
        if !chunk.is_empty() && chunk.len() + ch.len_utf8() > PROGRESS_CHUNK_BYTES {
            super::pipe::send_progress(
                progress,
                tool_call_id,
                stream,
                seq,
                std::mem::take(&mut chunk),
            );
        }
        chunk.push(ch);
    }
    if !chunk.is_empty() {
        super::pipe::send_progress(progress, tool_call_id, stream, seq, chunk);
    }
}
