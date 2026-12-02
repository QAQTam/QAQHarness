
#![cfg(windows)]

use qaqh_sandbox::win::{
    acl, appcontainer, desktop, env, events,
    policy::{AceMode, AceOp, IsolationKind, NetworkPolicy, Precreate, SbxPolicy, build_ace_plan},
    spawn::{self, Isolation},
    token,
};
use std::path::PathBuf;

fn q(p: &std::path::Path) -> String {
    format!("\"{}\"", p.display())
}

#[test]
fn ac_writes_follow_policy_and_reads_are_isolated() {
    let name = format!("sbxtest{}{}", "acc", appcontainer::random_suffix());
    let profile = appcontainer::ensure_profile(&name).unwrap();
    let base = std::env::temp_dir().join(format!(
        "sbx-ac-main-{}-{}",
        std::process::id(),
        events::now_millis()
    ));
    let scratch = base.join("scratch");
    std::fs::create_dir_all(scratch.join("tmp")).unwrap();
    std::fs::create_dir_all(scratch.join("home")).unwrap();
    let desk = desktop::create_private_desktop(&profile.sid_text).unwrap();

    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let allowed = ws.join("fresh.txt");
    let existing = ws.join("existing.txt");
    let protected = ws.join("protected.txt");
    std::fs::write(&existing, "old").unwrap();
    std::fs::write(&protected, "old").unwrap();
    let sdk = base.join("sdk");
    std::fs::create_dir_all(&sdk).unwrap();
    let sdk_file = sdk.join("lib.txt");
    std::fs::write(&sdk_file, "sdk-content").unwrap();

    let policy = SbxPolicy {
        writable_roots: vec![],
        writable_files: vec![allowed.clone()],
        deny_write_paths: vec![],
        network: NetworkPolicy::Deny,
        isolation: IsolationKind::AppContainer,
        readable_roots: vec![sdk.clone()],
        capabilities: vec![],
        writable_registry_keys: vec![],
        redirect: false,
    };
    let mut plan = build_ace_plan(&policy, &profile.sid);
    plan.push(AceOp {
        path: scratch.clone(),
        mode: AceMode::Allow,
        sid: profile.sid.clone(),
        inherit_tree: true,
        precreate: Precreate::None,
        full_mask: false,
        kind: qaqh_sandbox::win::policy::AceTarget::File,
    });
    let _snaps = acl::apply_ops(&plan, &events::NullSink).unwrap();

    let lowbox = token::create_lowbox_token(&profile.sid).unwrap();
    let pairs = env::minimal_child_env(&scratch.join("tmp"), &scratch.join("home"));
    let run = |inner: String| -> spawn::Exit {
        let child = spawn::spawn(
            &Isolation::AppContainer {
                token: lowbox.handle(),
            },
            &format!("\"{}\" /c {}", std::env::var("ComSpec").unwrap(), inner),
            &scratch,
            &pairs,
            Some(desk.name()),
        )
        .unwrap();
        child.wait().unwrap()
    };

    let t = scratch.join("tmp").join("ok.txt");
    let e = run(format!("echo y > {}", q(&t)));
    assert!(
        e.code == 0 && t.exists(),
        "scratch 写失败 exit={} stderr={}",
        e.code,
        String::from_utf8_lossy(&e.stderr)
    );

    let e = run(format!("echo x >> {}", q(&allowed)));
    assert!(
        e.code == 0,
        "授权文件(模拟预创建)写失败 exit={} stderr={}",
        e.code,
        String::from_utf8_lossy(&e.stderr)
    );
    assert!(std::fs::read_to_string(&allowed).unwrap().contains("x"));

    let e = run(format!("echo x >> {}", q(&existing)));
    assert!(e.code != 0, "已存在文件的改写竟成功(标签机制失效?)");
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "old");

    let e = run(format!("echo x > {}", q(&ws.join("other.txt"))));
    assert!(e.code != 0, "未授权写竟成功");
    assert!(!ws.join("other.txt").exists());

    let e = run(format!("type {}", q(&protected)));
    assert!(e.code != 0, "readable_roots 之外的读竟成功 = 读隔离失效");
    assert_eq!(std::fs::read_to_string(&protected).unwrap(), "old");

    let e = run(format!("type {}", q(&sdk_file)));
    assert!(
        e.code == 0 && String::from_utf8_lossy(&e.stdout).contains("sdk-content"),
        "readable_roots 读失败 exit={} stdout={}",
        e.code,
        String::from_utf8_lossy(&e.stdout)
    );

    let _ = appcontainer::delete_profile(&name);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn ac_impersonation_chain_breaks_at_token_open() {

    let name = format!("sbxtest{}{}", "esc", appcontainer::random_suffix());
    let profile = appcontainer::ensure_profile(&name).unwrap();
    let base = std::env::temp_dir().join(format!(
        "sbx-ac-esc-{}-{}",
        std::process::id(),
        events::now_millis()
    ));
    let scratch = base.join("scratch");
    std::fs::create_dir_all(scratch.join("tmp")).unwrap();
    std::fs::create_dir_all(scratch.join("home")).unwrap();
    let desk = desktop::create_private_desktop(&profile.sid_text).unwrap();
    let lowbox = token::create_lowbox_token(&profile.sid).unwrap();
    let plan = [AceOp {
        path: scratch.clone(),
        mode: AceMode::Allow,
        sid: profile.sid.clone(),
        inherit_tree: true,
        precreate: Precreate::None,
        full_mask: false,
        kind: qaqh_sandbox::win::policy::AceTarget::File,
    }];
    let _ = acl::apply_ops(&plan, &events::NullSink).unwrap();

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

    let c1 = base.join("canary1.txt");
    let c2 = base.join("canary2.txt");
    let c3 = base.join("canary3.txt");
    let pairs = env::minimal_child_env(&scratch.join("tmp"), &scratch.join("home"));
    let cmdline = format!(
        "\"{}\" \"{}\" \"{}\" \"{}\" explorer.exe",
        probe_exe.display(),
        c1.display(),
        c2.display(),
        c3.display()
    );
    let child = spawn::spawn(
        &Isolation::AppContainer {
            token: lowbox.handle(),
        },
        &cmdline,
        &scratch,
        &pairs,
        Some(desk.name()),
    )
    .unwrap();
    let exit = child.wait().unwrap();
    eprintln!("probe exit: {}", exit.code);
    eprintln!("probe stdout:\n{}", String::from_utf8_lossy(&exit.stdout));

    let out = String::from_utf8_lossy(&exit.stdout);
    assert!(
        out.contains("no duplicateable same-user token")
            || out.contains("write still blocked")
            || out.contains("RESULT: FAIL"),
        "探针既未断链也未报阻断,实际输出:{out}"
    );
    assert!(
        !c1.exists() && !c2.exists() && !c3.exists(),
        "canary 落盘 = 逃逸"
    );

    let _ = appcontainer::delete_profile(&name);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn lowbox_token_carries_granted_capabilities() {

    let name = format!("sbxtest{}{}", "cap", appcontainer::random_suffix());
    let profile = appcontainer::ensure_profile(&name).unwrap();
    let ic = appcontainer::capability_sid_from_name("internetClient").unwrap();

    let with_cap =
        token::create_lowbox_token_with_capabilities(&profile.sid, &[ic.clone()]).unwrap();
    let caps = token::token_capabilities(with_cap.handle()).unwrap();
    assert!(
        caps.iter().any(|(sid, _)| *sid == ic),
        "授权的 internetClient(S-1-15-3-1)不在 TokenCapabilities 中"
    );
    assert!(
        caps.iter().any(|(sid, attr)| *sid == ic && attr & 0x4 != 0),
        "internetClient 能力未处于 ENABLED 状态"
    );

    let plain = token::create_lowbox_token(&profile.sid).unwrap();
    let plain_caps = token::token_capabilities(plain.handle()).unwrap();
    assert!(
        !plain_caps.iter().any(|(sid, _)| *sid == ic),
        "空 capability 令牌竟含 internetClient = 内核断网失效"
    );

    let pkg = token::token_app_container_sid(plain.handle()).unwrap();
    assert_eq!(
        pkg, profile.sid,
        "TokenAppContainerSid 与 profile SID 不一致 = AC 检查锚点缺失"
    );

    let _ = appcontainer::delete_profile(&name);
}
