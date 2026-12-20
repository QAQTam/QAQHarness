

#[test]
fn spike_restricted_token_end_to_end() {
    let base = std::env::temp_dir().join(format!(
        "sbx-spike-{}-{}",
        std::process::id(),
        qaqh_sandbox::win::events::now_millis()
    ));
    std::fs::create_dir_all(&base).expect("create spike base dir");
    let report = qaqh_sandbox::win::acceptance::run_all(&base).expect("acceptance run");
    let _ = std::fs::remove_dir_all(&base);

    eprintln!("elevated: {}", report.elevated);
    eprintln!("cap_sid:  {}", report.cap_sid);
    for c in &report.checks {
        let tag = if c.skipped {
            "SKIP"
        } else if c.passed {
            "PASS"
        } else {
            "FAIL"
        };
        eprintln!("  [{tag}] {} ({})", c.name, c.detail);
    }
    assert!(
        !report.elevated,
        "spike must run non-elevated to prove the zero-privilege claim"
    );
    assert!(report.all_passed(), "acceptance checks failed");
}
