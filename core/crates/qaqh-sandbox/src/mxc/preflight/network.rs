//! Behavioral network probe: default-deny loopback negative control.

use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::super::error::MxcError;
use super::super::exec::{MxcRunOutcome, run_blocking};
use super::super::request::MxcRunRequest;
use super::support::{path_text, snippet, system_tool};

const NETWORK_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) enum NetworkVerdict {
    Verified(String),
    NotVerified(String),
    Broken(String),
    LaunchError(MxcError),
}

pub(super) fn probe_network(base_request: &MxcRunRequest) -> NetworkVerdict {
    let curl = match system_tool("curl.exe") {
        Ok(path) => path,
        Err(reason) => return NetworkVerdict::NotVerified(reason),
    };
    let Ok(curl_text) = path_text(&curl) else {
        return NetworkVerdict::NotVerified("curl.exe path is not valid Unicode".into());
    };
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
        Ok(listener) => listener,
        Err(error) => {
            return NetworkVerdict::NotVerified(format!(
                "binding 127.0.0.1 listener failed: {error}"
            ));
        }
    };
    let addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(error) => {
            return NetworkVerdict::NotVerified(format!("listener address failed: {error}"));
        }
    };
    if let Err(error) = listener.set_nonblocking(true) {
        return NetworkVerdict::NotVerified(format!("listener nonblocking failed: {error}"));
    }
    let hits = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_thread = Arc::clone(&hits);
    let stop_thread = Arc::clone(&stop);
    let handle = std::thread::Builder::new()
        .name("qaqh-mxc-netprobe".into())
        .spawn(move || {
            while !stop_thread.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_thread.fetch_add(1, Ordering::AcqRel);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // ALLOW-POLL: nonblocking loopback probe listener backoff
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // ALLOW-POLL: transient accept error backoff on probe listener
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            return NetworkVerdict::NotVerified(format!("listener thread spawn failed: {error}"));
        }
    };
    // Host-side positive control: the same listener must accept a host connection.
    if let Err(error) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        stop.store(true, Ordering::Release);
        let _ = handle.join();
        return NetworkVerdict::NotVerified(format!("host self-test connection failed: {error}"));
    }
    let self_test_deadline = Instant::now() + Duration::from_secs(2);
    while hits.load(Ordering::Acquire) == 0 && Instant::now() < self_test_deadline {
        // ALLOW-POLL: bounded wait for loopback self-test hit
        std::thread::sleep(Duration::from_millis(5));
    }
    let baseline = hits.load(Ordering::Acquire);
    if baseline == 0 {
        stop.store(true, Ordering::Release);
        let _ = handle.join();
        return NetworkVerdict::NotVerified("host self-test connection was not observed".into());
    }
    let mut request = base_request.clone();
    request.argv = vec![
        curl_text,
        "--connect-timeout".into(),
        "1".into(),
        "--max-time".into(),
        "2".into(),
        "-sS".into(),
        format!("http://{addr}/qaqh-mxc-probe"),
    ];
    request.timeout = Some(NETWORK_PROBE_TIMEOUT);
    let result = run_blocking(request);
    // ALLOW-POLL: grace window for delayed loopback connect packet
    std::thread::sleep(Duration::from_millis(150));
    stop.store(true, Ordering::Release);
    let _ = handle.join();
    let after = hits.load(Ordering::Acquire);
    let new_hits = after.saturating_sub(baseline);
    let output = match result {
        Ok(output) => output,
        Err(error) => return NetworkVerdict::LaunchError(error),
    };
    if new_hits > 0 {
        return NetworkVerdict::Broken(format!(
            "sandbox curl connected to host loopback listener ({new_hits} new hits)"
        ));
    }
    match output.outcome {
        MxcRunOutcome::Exited { code: 0 } => NetworkVerdict::Broken(
            "sandbox curl exited 0 against the host loopback listener".into(),
        ),
        MxcRunOutcome::Exited { code } if code == 7 || code == 28 => NetworkVerdict::Verified(
            format!(
                "默认拒绝策略下 sandbox curl 连接宿主 127.0.0.1:{} 失败（curl exit {code}），宿主监听命中 0（self-test baseline {baseline}）",
                addr.port()
            ),
        ),
        MxcRunOutcome::Exited { code } => NetworkVerdict::NotVerified(format!(
            "sandbox curl exited {code}, not a recognized connection-denied code; stderr={}",
            snippet(&output.stderr)
        )),
        MxcRunOutcome::TimedOut => NetworkVerdict::NotVerified(
            "sandbox curl hit the host-side probe timeout instead of a clean connection denial"
                .into(),
        ),
        MxcRunOutcome::Cancelled => {
            NetworkVerdict::NotVerified("network probe was cancelled".into())
        }
    }
}
