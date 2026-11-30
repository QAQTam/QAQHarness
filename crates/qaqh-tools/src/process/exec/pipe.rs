// os 级直调（libc / Job Object / 控制台事件）在本文件是必要手段：crate 根级
// lint 为 deny(unsafe_code)，此处精确放开到本文件。
#![allow(unsafe_code)]

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use crate::process::{ExecOutputStream, ExecProgressEvent, ExecProgressSender};

pub(crate) struct PipePumpCtx {
    pub(crate) progress_tx: Option<ExecProgressSender>,
    pub(crate) tool_call_id: String,
    pub(crate) output_stream: ExecOutputStream,
    pub(crate) progress_seq: Arc<AtomicU64>,
    pub(crate) registry_id: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Readiness {

    Ready(Option<usize>),

    Empty,

    Closed,
}

pub(crate) fn drain_pipe_to_registry<S: std::io::Read>(
    stream: &mut S,
    max_bytes: usize,
    ctx: &PipePumpCtx,
    readiness: &mut dyn FnMut(&mut S) -> std::io::Result<Readiness>,
) -> (bool, bool) {
    let mut buf = vec![0u8; 8192];
    let mut pending_utf8 = Vec::new();
    let mut captured_bytes = 0usize;
    let mut capped = false;
    let mut saw_eof = false;
    let mut exit_seen: Option<std::time::Instant> = None;

    const MAX_READ_CHUNK: usize = 64 * 1024;
    let mut want = buf.len();
    loop {

        let mut empty_and_settled = false;
        match readiness(stream) {
            Ok(Readiness::Ready(available)) => {

                want = available
                    .map(|n| n.clamp(1, MAX_READ_CHUNK))
                    .unwrap_or(buf.len());
            }
            Ok(Readiness::Empty) => {

                empty_and_settled = child_settled(&mut exit_seen, ctx);
            }
            Ok(Readiness::Closed) => {

                if crate::process::process_registry::ProcessRegistry::is_running(ctx.registry_id) {
                    if child_settled(&mut exit_seen, ctx) {
                        break;
                    }
                    // ALLOW-POLL: 非阻塞管道读在 EOF 前返回 WouldBlock，无 OS 可读事件原语
                    std::thread::sleep(READER_POLL_TICK);
                    continue;
                }
                want = buf.len();
            }
            Err(_) => break,
        }
        if empty_and_settled {
            break;
        }

        let cap_now = want.min(buf.len());
        match stream.read(&mut buf[..cap_now]) {
            Ok(0) => {
                saw_eof = true;
                break;
            }
            Ok(n) => {
                let retained = n.min(max_bytes.saturating_sub(captured_bytes));
                if retained > 0 {
                    forward_progress(
                        &mut pending_utf8,
                        &buf[..retained],
                        ctx.progress_tx.as_ref(),
                        &ctx.tool_call_id,
                        ctx.output_stream,
                        &ctx.progress_seq,
                        Some(ctx.registry_id),
                    );
                    captured_bytes += retained;
                }
                if retained < n {
                    capped = true;
                }

                continue;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                if child_settled(&mut exit_seen, ctx) {
                    break;
                }
                // ALLOW-POLL: 非阻塞管道读返回 WouldBlock，无 OS 可读事件原语
                std::thread::sleep(READER_POLL_TICK);
                continue;
            }
            Err(_) => break,
        }
    }
    if !pending_utf8.is_empty() {
        send_progress(
            ctx.progress_tx.as_ref(),
            &ctx.tool_call_id,
            ctx.output_stream,
            &ctx.progress_seq,
            String::from_utf8_lossy(&pending_utf8).into_owned(),
        );
        append_registry(
            ctx.registry_id,
            ctx.output_stream,
            &String::from_utf8_lossy(&pending_utf8),
        );
    }
    (saw_eof, capped)
}

pub(crate) fn child_settled(exit_seen: &mut Option<std::time::Instant>, ctx: &PipePumpCtx) -> bool {
    if crate::process::process_registry::ProcessRegistry::is_running(ctx.registry_id) {
        *exit_seen = None;
        return false;
    }
    let seen = exit_seen.get_or_insert_with(std::time::Instant::now);
    seen.elapsed() >= READER_SETTLE_BUDGET
}

pub(crate) fn spawn_pipe_reader<S>(
    stream: S,
    max_bytes: usize,
    ctx: PipePumpCtx,
    readiness: impl FnMut(&mut S) -> std::io::Result<Readiness> + Send + 'static,
    done_tx: std::sync::mpsc::Sender<(bool, bool)>,
) where
    S: std::io::Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut stream = stream;
        let mut readiness = readiness;
        let outcome = drain_pipe_to_registry(&mut stream, max_bytes, &ctx, &mut readiness);
        let _ = done_tx.send(outcome);
    });
}

#[cfg(unix)]
pub(crate) fn set_pipe_nonblocking<P: std::os::fd::AsRawFd + ?Sized>(pipe: &P) {
    let fd = pipe.as_raw_fd();

    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags >= 0 {

        unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }
}

#[cfg(windows)]
pub(crate) fn pipe_available_bytes(handle: std::os::windows::io::RawHandle) -> Option<u32> {

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            named_pipe: *mut core::ffi::c_void,
            buffer: *mut core::ffi::c_void,
            buffer_size: u32,
            bytes_read: *mut u32,
            total_bytes_avail: *mut u32,
            bytes_left_this_message: *mut u32,
        ) -> i32;
    }
    let mut avail: u32 = 0;

    let ok = unsafe {
        PeekNamedPipe(
            handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut avail,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(avail)
}

pub(crate) fn wait_reader_done(
    rx: &std::sync::mpsc::Receiver<(bool, bool)>,
    deadline: std::time::Instant,
) -> (bool, bool) {
    let now = std::time::Instant::now();
    if now >= deadline {
        return (false, false);
    }
    rx.recv_timeout(deadline - now).unwrap_or_default()
}

pub(crate) fn forward_progress(
    pending: &mut Vec<u8>,
    bytes: &[u8],
    tx: Option<&ExecProgressSender>,
    tool_call_id: &str,
    stream: ExecOutputStream,
    seq: &Arc<AtomicU64>,
    registry_id: Option<u32>,
) {
    pending.extend_from_slice(bytes);
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                send_progress(tx, tool_call_id, stream, seq, valid.to_owned());
                if let Some(id) = registry_id {
                    append_registry(id, stream, valid);
                }
                pending.clear();
                return;
            }
            Err(error) if error.valid_up_to() > 0 => {
                let valid_up_to = error.valid_up_to();
                let prefix =
                    String::from_utf8(pending[..valid_up_to].to_vec()).expect("valid UTF-8 prefix");
                pending.drain(..valid_up_to);
                send_progress(tx, tool_call_id, stream, seq, prefix);
            }
            Err(error) if error.error_len().is_some() => {
                #[cfg(windows)]
                if let Some(decoded) = decode_windows_oem(pending) {
                    pending.clear();

                    if let Some(id) = registry_id {
                        append_registry(id, stream, &decoded);
                    }
                    send_progress(tx, tool_call_id, stream, seq, decoded);
                    return;
                }
                let invalid_len = error.error_len().expect("checked above");
                let replacement = String::from_utf8_lossy(&pending[..invalid_len]).into_owned();
                pending.drain(..invalid_len);
                send_progress(tx, tool_call_id, stream, seq, replacement);
            }
            Err(_) => return,
        }
    }
}

pub(crate) fn append_registry(id: u32, stream: ExecOutputStream, chunk: &str) {
    match stream {
        ExecOutputStream::Stdout => {
            crate::process::process_registry::ProcessRegistry::append_output(id, chunk)
        }
        ExecOutputStream::Stderr => {
            crate::process::process_registry::ProcessRegistry::append_stderr(id, chunk)
        }
    }
}

#[cfg(windows)]
pub(crate) fn decode_windows_oem(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if bytes.len() > i32::MAX as usize {
        return None;
    }

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn GetOEMCP() -> u32;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            multi_byte: *const u8,
            multi_byte_len: i32,
            wide_char: *mut u16,
            wide_char_len: i32,
        ) -> i32;
    }

    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;

    let code_page = unsafe { GetOEMCP() };
    if code_page == 0 {
        return None;
    }

    let byte_len = bytes.len() as i32;

    let wide_len = unsafe {
        MultiByteToWideChar(
            code_page,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            byte_len,
            std::ptr::null_mut(),
            0,
        )
    };
    if wide_len <= 0 {
        return None;
    }
    let mut wide = vec![0u16; wide_len as usize];

    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            byte_len,
            wide.as_mut_ptr(),
            wide_len,
        )
    };
    (written == wide_len).then(|| String::from_utf16_lossy(&wide))
}

pub(crate) fn send_progress(
    tx: Option<&ExecProgressSender>,
    tool_call_id: &str,
    stream: ExecOutputStream,
    seq: &Arc<AtomicU64>,
    chunk: String,
) {
    if chunk.is_empty() {
        return;
    }
    if let Some(tx) = tx {
        tx.try_send(ExecProgressEvent {
            tool_call_id: tool_call_id.to_string(),
            stream,
            seq: seq.fetch_add(1, Ordering::Relaxed),
            chunk,
            bytes_total: 0,
        });
    }
}

pub(crate) const READER_POLL_TICK: std::time::Duration = std::time::Duration::from_millis(50);
pub(crate) const READER_SETTLE_BUDGET: std::time::Duration = std::time::Duration::from_millis(300);
pub(crate) const SEAL_JOIN_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);
