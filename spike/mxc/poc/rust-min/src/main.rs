// Minimal crates.io mxc-sdk 1.3.0 consumer for the mxc-poc spike (not product code).
use mxc_sdk::v1::policy::FilesystemPolicy;
use mxc_sdk::v1::{self, ContainerRequest, Containment, WaitResult};

fn main() {
    let ps = v1::platform_support();
    println!("platform_support: is_supported={} reason={:?} available_methods={:?}", ps.is_supported, ps.reason, ps.available_methods);
    let backends = v1::available_backends();
    println!("available_backends: {}", backends.len());
    for b in &backends {
        println!("  backend={} tier={:?} capabilities={:?} warnings={:?}", b.backend, b.tier, b.capabilities, b.warnings);
    }
    let ws = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());
    let request = ContainerRequest {
        containment: Containment::Process,
        filesystem: Some(FilesystemPolicy {
            readwrite_paths: vec![ws.clone()],
            ..Default::default()
        }),
        working_directory: Some(ws),
        timeout_ms: Some(15_000),
        ..ContainerRequest::new("cmd.exe /c echo RUST_SDK_OK & type readable.txt")
    };
    match v1::probe(Some(&request)) {
        Ok(p) => println!("probe: tier={:?} warnings={:?} error={:?} probes={:?}", p.tier, p.warnings, p.error, p.probes),
        Err(e) => println!("probe error: {e:?}"),
    }
    match v1::run(request, Default::default()) {
        Ok(r) => {
            println!("run outcome={:?} warnings={:?}", r.outcome, r.warnings);
            println!("stdout={}", String::from_utf8_lossy(&r.stdout));
            println!("stderr={}", String::from_utf8_lossy(&r.stderr));
            if let WaitResult::Exited(code) = r.outcome { println!("exit_code={code}"); }
        }
        Err(e) => println!("run error: {e:?}"),
    }
}
