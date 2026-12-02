
#![cfg(windows)]

use std::io::Read;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qaqh_tools::pty::{SessionSpec, spawn_pty};

fn minimal_env() -> Vec<(String, String)> {
    vec![
        (
            "SystemRoot".into(),
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()),
        ),
        ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
    ]
}

#[test]
fn conpty_output_is_captured_and_eof_arrives_on_terminal_close() {
    let mut spec = SessionSpec::new(vec![
        "cmd.exe".into(),
        "/c".into(),
        "echo".into(),
        "pty-windows-ok".into(),
    ]);
    spec.env = minimal_env();
    let session = spawn_pty(&spec).expect("spawn ConPTY session");
    let (mut io, mut handle) = session.into_parts();

    let captured: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_reader = Arc::clone(&captured);
    let (eof_tx, eof_rx) = mpsc::channel::<()>();
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match io.reader.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => captured_reader
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .extend_from_slice(&buf[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => panic!("ConPTY reader failed: {error}"),
            }
        }
        let _ = eof_tx.send(());
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let exit = loop {
        match handle.try_wait().expect("try_wait") {
            Some(exit) => break exit,
            None => {
                if Instant::now() >= deadline {
                    let seen = captured.lock().unwrap_or_else(|error| error.into_inner());
                    panic!(
                        "child did not exit in time; ConPTY output so far: {:?}",
                        String::from_utf8_lossy(&seen)
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        eof_rx.try_recv().is_err(),
        "ConPTY output pipe must stay open while the master is alive"
    );

    handle.close_terminal();
    eof_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("EOF after close_terminal");
    reader.join().expect("reader thread");
    let bytes = captured.lock().unwrap_or_else(|error| error.into_inner());
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("pty-windows-ok"),
        "ConPTY output lost: {text:?}"
    );
    assert_eq!(exit.code, Some(0), "cmd /c echo must exit cleanly");
}
