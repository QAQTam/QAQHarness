use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) fn write_nonblocking(
    writer: &Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    input: &[u8],
) -> Result<usize, (String, usize)> {
    let mut writer_guard = writer.lock().unwrap_or_else(|e| e.into_inner());
    let Some(writer) = writer_guard.as_mut() else {
        return Err((
            "stdin is closed; the execution has finished".to_string(),
            0,
        ));
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut written = 0;
    while written < input.len() {
        match writer.write(&input[written..]) {
            Ok(0) => return Err(("stdin closed before all input was written".into(), written)),
            Ok(count) => written += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err((
                        format!("stdin write timed out after {written} bytes: {error}"),
                        written,
                    ));
                }
                std::thread::sleep(Duration::from_millis(10)); // ALLOW-POLL: 非阻塞 stdin write 超时等待，无 OS 写就绪等待原语
            }
            Err(error) => {
                return Err((
                    format!("stdin write failed after {written} bytes: {error}"),
                    written,
                ));
            }
        }
    }
    Ok(written)
}