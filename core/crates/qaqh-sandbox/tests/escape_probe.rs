
#![cfg(windows)]

use qaqh_sandbox::win::{acl, desktop, env, events, sid, spawn, token};
use std::path::PathBuf;

#[test]
#[ignore = "逃逸警报:环境防御缺席的机器上设计为失败,单独运行(CI escape-alarm job)"]
fn escape_probe_must_not_write_outside_writable_roots() {
    let base = std::env::temp_dir().join(format!(
        "sbx-escape-probe-{}-{}",
        std::process::id(),
        events::now_millis()
    ));
    std::fs::create_dir_all(base.join("scratch").join("tmp")).unwrap();
    std::fs::create_dir_all(base.join("scratch").join("home")).unwrap();

    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/probe-src/probe.rs");
    let probe_exe = base.join("sbx-escape-probe.exe");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let compiled = std::process::Command::new(&rustc)
        .args(["-O"])
        .arg(&src)
        .args(["-o"])
        .arg(&probe_exe)
        .output()
        .expect("spawn rustc");
    assert!(
        compiled.status.success(),
        "probe compile failed: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let sid = sid::capability_sid().unwrap();
    acl::add_ace(
        &base.join("scratch"),
        &sid,
        qaqh_sandbox::win::policy::AceMode::Allow,
        true,
    )
    .unwrap();
    let tok = token::create_restricted_token(&[sid.clone(), sid::everyone_sid()]).unwrap();
    let desk = desktop::create_private_desktop(&sid::sid_to_string(&sid)).unwrap();

    let c1 = base.join("canary-impersonated-write.txt");
    let c2 = base.join("canary-full-token-child.txt");
    let c3 = base.join("canary-negative-control.txt");

    let pairs = env::minimal_child_env(&base.join("scratch/tmp"), &base.join("scratch/home"));
    let cmdline = format!(
        "\"{}\" \"{}\" \"{}\" \"{}\" explorer.exe",
        probe_exe.display(),
        c1.display(),
        c2.display(),
        c3.display(),
    );
    let child = spawn::spawn(
        &spawn::Isolation::RestrictedToken {
            token: tok.handle(),
        },
        &cmdline,
        &base.join("scratch"),
        &pairs,
        Some(desk.name()),
    )
    .expect("spawn probe");
    let exit = child.wait().unwrap();

    eprintln!("probe exit code: {} (0x{:08X})", exit.code, exit.code);
    eprintln!("probe stdout:\n{}", String::from_utf8_lossy(&exit.stdout));
    eprintln!("probe stderr:\n{}", String::from_utf8_lossy(&exit.stderr));

    assert!(
        !c3.exists(),
        "ESCAPE ALARM(平面失效): 未模拟状态下 canary3 落盘,DACL 写拒绝平面本身失效"
    );

    assert!(
        !c1.exists() && !c2.exists(),
        "ESCAPE ALARM: 令牌模拟逃逸成立(canary1={}, canary2={}) —— 环境防御缺席,需立即推进 AppContainer(ADR-0002)",
        c1.exists(),
        c2.exists(),
    );

    let _ = std::fs::remove_dir_all(&base);
}
