use std::sync::{Arc, atomic::AtomicU64};
use std::time::Duration;

use crate::process::tool_api::ToolExecutionError;

use crate::process::{ExecOutputStream, ExecProgressEvent};

use super::*;

impl Shell {

    fn derive_exec_args(&self, command: &str) -> Vec<String> {
        self.derive_exec_args_with_uutils(command, None, None)
    }
}

#[test]
fn shell_from_name_resolves_known_shells() {
    assert_eq!(Shell::from_name("pwsh"), Some(Shell::PowerShell));
    assert_eq!(
        Shell::from_name("powershell"),
        Some(Shell::WindowsPowerShell)
    );
    assert_eq!(Shell::from_name("bash4windows"), Some(Shell::Bash));
    assert_eq!(Shell::from_name("cmd"), Some(Shell::Cmd));
    assert_eq!(Shell::from_name("zsh"), Some(Shell::Zsh));
    assert_eq!(Shell::from_name("sh"), Some(Shell::Sh));
    assert_eq!(Shell::from_name("bash"), Some(Shell::Bash));
    assert_eq!(Shell::from_name("fish"), None);
    assert_eq!(Shell::from_name(""), None);
}

#[test]
fn platform_shell_priority_is_fixed() {
    #[cfg(windows)]
    {
        use super::shell::niubash_shim;

        if niubash_shim().is_some() {
            assert_eq!(
                Shell::auto_candidates(),
                &[
                    Shell::Bash,
                    Shell::PowerShell,
                    Shell::WindowsPowerShell,
                    Shell::Cmd
                ]
            );

            assert!(Shell::Bash.available());
            let argv = Shell::Bash.derive_exec_args("true");
            assert_eq!(argv[0], niubash_shim().unwrap());
            assert_eq!(&argv[1..3], ["-c", "true"]);
        } else {
            assert_eq!(
                Shell::auto_candidates(),
                &[
                    Shell::PowerShell,
                    Shell::Bash,
                    Shell::WindowsPowerShell,
                    Shell::Cmd
                ]
            );
        }
    }
    #[cfg(target_os = "linux")]
    assert_eq!(
        Shell::auto_candidates(),
        &[Shell::Bash, Shell::Zsh, Shell::Sh]
    );
    #[cfg(target_os = "macos")]
    assert_eq!(Shell::auto_candidates(), &[Shell::Zsh, Shell::Bash]);
}

fn shell_test_context(exec_default_shell: Option<&str>) -> crate::process::tool_api::ToolCallContext {
    let workspace_root = std::env::current_dir().expect("test cwd");
    crate::process::tool_api::ToolCallContext {
        call_id: "exec-shell-config-test".to_string(),
        session_id: "exec-shell-config-seed".to_string(),
        workspace_root: workspace_root.clone(),
        permission_level: crate::process::permission::PermissionLevel::SkipPermissions,
        sandbox: crate::process::tool_api::SandboxMode::Main,
        sandbox_spec: crate::process::tool_api::SandboxSpec::workspace_write(workspace_root),
        exec_default_shell: exec_default_shell.map(str::to_string),
        exec_max_output_chars: None,
        timeout: Duration::from_secs(30),
        cancellation: crate::process::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: crate::process::tool_api::ToolCallSource::Model,
    }
}

fn shell_test_args(command: &str, shell: Option<&str>) -> super::handler::ExecArgs {
    let mut value = serde_json::json!({ "command": command });
    if let Some(shell) = shell {
        value["shell"] = serde_json::json!(shell);
    }
    serde_json::from_value(value).expect("exec args")
}

#[test]
fn exec_uses_configured_default_shell() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(Some("bash"));
    let output = run_exec(
        &ctx,
        shell_test_args("echo configured-shell-ok", None),
        None,
        None,
    )
    .expect("configured shell execution");
    assert!(
        output.stdout.contains("configured-shell-ok"),
        "stdout: {:?}",
        output.stdout
    );
}

#[test]
fn explicit_shell_overrides_configured_default_shell() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(Some("not-a-shell"));
    let output = run_exec(
        &ctx,
        shell_test_args("echo explicit-shell-ok", Some("bash")),
        None,
        None,
    )
    .expect("explicit shell execution");
    assert!(
        output.stdout.contains("explicit-shell-ok"),
        "stdout: {:?}",
        output.stdout
    );
}

#[test]
fn invalid_configured_default_shell_fails_closed() {
    let ctx = shell_test_context(Some("not-a-shell"));
    let error = run_exec(&ctx, shell_test_args("echo must-not-run", None), None, None)
        .expect_err("invalid configured shell must fail");
    match error {
        ToolExecutionError::Recoverable(error) => {
            assert_eq!(error.code.as_str(), "unknown_shell")
        }
        ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {error:?}"),
    }
}

#[test]
fn rg_habit_fix_command_mode() {

    assert_eq!(
        normalize_command_rg("rg -rn \"pat\" | head"),
        "rg -n \"pat\" | head"
    );

    assert_eq!(normalize_command_rg("rg -rni foo"), "rg -ni foo");

    assert_eq!(
        normalize_command_rg("rg --files | rg -rn foo"),
        "rg --files | rg -n foo"
    );
    assert_eq!(normalize_command_rg("RG.EXE -rn foo"), "RG.EXE -n foo");

    assert_eq!(normalize_command_rg("rg -r x pat"), "rg -r x pat");
    assert_eq!(
        normalize_command_rg("rg --replace x pat"),
        "rg --replace x pat"
    );
    assert_eq!(normalize_command_rg("grep -rn foo"), "grep -rn foo");

    assert_eq!(normalize_command_rg("cargo test"), "cargo test");
}

#[test]
fn shell_derive_args_are_shell_specific() {

    let bash = Shell::Bash.derive_exec_args("ls -la");
    assert!(
        bash[0].ends_with("bash") || bash[0].ends_with("bash.exe"),
        "argv[0]={}",
        bash[0]
    );
    assert_eq!(bash[1], "-c");
    assert_eq!(bash[2], "ls -la");

    let pwsh = Shell::PowerShell.derive_exec_args("Get-ChildItem");

    assert!(
        pwsh[0].ends_with("pwsh.exe") || pwsh[0].ends_with("pwsh"),
        "argv[0]={}",
        pwsh[0]
    );
    assert_eq!(
        &pwsh[1..11],
        [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-InputFormat",
            "Text",
            "-OutputFormat",
            "Text",
            "-EncodedCommand"
        ]
    );
    assert_eq!(pwsh.len(), 12);

    let expected_script =
        format!("{PS_UTF8_PREAMBLE}\n$global:LASTEXITCODE = 0\nGet-ChildItem\n{PS_EXIT_CODE_TAIL}");
    assert_eq!(pwsh[11], ps_encode(&expected_script));
    let decoded = {
        let bytes = base64_decode(&pwsh[11]).expect("valid base64");
        let utf16: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&utf16).expect("valid utf16le")
    };
    assert_eq!(decoded, expected_script);

    let cmd = Shell::Cmd.derive_exec_args("dir");

    assert!(
        cmd[0].ends_with("cmd.exe") || cmd[0].ends_with("cmd"),
        "argv[0]={}",
        cmd[0]
    );
    assert_eq!(cmd[1], "/c");
    assert_eq!(cmd[2], "dir");
}

#[test]
fn resolved_shell_paths_are_absolute_when_available() {
    for shell in [
        Shell::PowerShell,
        Shell::WindowsPowerShell,
        Shell::Cmd,
        Shell::Bash,
        Shell::Zsh,
        Shell::Sh,
    ] {
        if !shell.available() {
            continue;
        }
        let path = shell.path();
        assert!(
            std::path::Path::new(path).is_absolute(),
            "{path:?} resolved for an available shell must be absolute"
        );
    }
}

#[test]
fn command_with_args_contract_is_dollar_args_only() {
    let args = vec!["中文测试".to_string()];
    let argv =
        Shell::PowerShell.derive_exec_args_with_uutils("Write-Output $args[0]", Some(&args), None);

    let script_at = argv
        .iter()
        .position(|token| token.contains("Write-Output $args[0]"))
        .expect("script token");
    assert_eq!(argv[script_at + 1..], args[..]);
    assert_eq!(argv.len(), script_at + 2);
    assert_eq!(argv[script_at - 1], "-CommandWithArgs");
}

#[test]
fn pwsh_command_with_args_uses_command_with_args() {
    let args = vec![
        "arg1".to_string(),
        "hello world".to_string(),
        "a\"b".to_string(),
    ];
    let command = "Write-Output $args[0]; Write-Output $args[1]";
    let pwsh = Shell::PowerShell.derive_exec_args_with_uutils(command, Some(&args), None);

    assert!(
        pwsh[0].ends_with("pwsh.exe") || pwsh[0].ends_with("pwsh"),
        "argv[0]={}",
        pwsh[0]
    );

    let expected_script =
        format!("{PS_UTF8_PREAMBLE}\n$global:LASTEXITCODE = 0\n{command}\n{PS_EXIT_CODE_TAIL}");
    let expected_script = expected_script.as_str();
    assert_eq!(
        &pwsh[1..12],
        [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-InputFormat",
            "Text",
            "-OutputFormat",
            "Text",
            "-CommandWithArgs",
            expected_script
        ]
    );
    assert_eq!(&pwsh[12..], &args);
    assert_eq!(pwsh.len(), 15);

    let pwsh2 = Shell::PowerShell.derive_exec_args_with_uutils("Get-ChildItem", Some(&[]), None);
    assert!(pwsh2.contains(&"-EncodedCommand".to_string()));
    assert!(!pwsh2.contains(&"-CommandWithArgs".to_string()));
}

#[test]
fn uutils_pwsh_prefix_composition() {
    assert_eq!(uutils::pwsh_script_prefix(None), PS_UTF8_PREAMBLE);

    let prefix = uutils::pwsh_script_prefix(Some(std::path::Path::new(
        "C:\\Program Files\\coreutils\\bin",
    )));
    assert!(
        prefix.starts_with(&format!("{PS_UTF8_PREAMBLE}\n")),
        "prefix: {prefix}"
    );
    assert!(
        prefix.contains("$env:PATH = 'C:\\Program Files\\coreutils\\bin;' + $env:PATH"),
        "prefix: {prefix}"
    );
    for alias in [
        "Alias:ls",
        "Alias:cp",
        "Alias:mv",
        "Alias:rm",
        "Alias:cat",
        "Alias:echo",
        "Alias:pwd",
        "Alias:sleep",
        "Alias:kill",
    ] {
        assert!(prefix.contains(alias), "{alias} missing: {prefix}");
    }
    assert!(prefix.contains("Function:mkdir"), "prefix: {prefix}");
    for kept in ["Alias:sort", "Alias:tee", "Alias:where", "Alias:select"] {
        assert!(!prefix.contains(kept), "{kept} must stay: {prefix}");
    }
}

#[test]
fn pwsh_derive_matches_coreutils_detection_state() {
    let detected = uutils::detect_coreutils_bin();
    let argv = Shell::PowerShell.derive_exec_args_with("Get-ChildItem", None);
    let script = {
        let units: Vec<u16> = base64_decode(&argv[11])
            .expect("valid base64")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&units).expect("valid utf16le")
    };
    match detected {
        Some(dir) => assert!(
            script.starts_with(&format!(
                "{PS_UTF8_PREAMBLE}\n$env:PATH = '{};' + $env:PATH",
                dir.display()
            )),
            "script: {script}"
        ),
        None => assert_eq!(
            script,
            format!(
                "{PS_UTF8_PREAMBLE}\n$global:LASTEXITCODE = 0\nGet-ChildItem\n{PS_EXIT_CODE_TAIL}"
            )
        ),
    }
}

#[test]
fn shell_availability_probe_matches_the_derived_shell() {

    for shell in [Shell::Bash, Shell::Zsh, Shell::Sh] {
        let argv0 = shell
            .derive_exec_args("echo probe")
            .into_iter()
            .next()
            .expect("derive must yield argv[0]");
        assert_eq!(
            shell_available(shell),
            executable_on_path(&argv0),
            "可用性探测必须与派生 argv[0] 一致：{shell:?} 派生 {argv0} path={} avail={} onpath={}",
            shell.path(),
            shell_available(shell),
            executable_on_path(&argv0)
        );
    }

    for shell in [Shell::Bash, Shell::Zsh, Shell::Sh] {
        let first = shell_available(shell);
        assert_eq!(first, shell_available(shell), "{shell:?} 探测必须幂等");
    }

    let detected = Shell::detect();
    assert!(
        shell_available(detected),
        "detect() 选中的壳 {:?} 必须可用（path={}）",
        detected,
        detected.path()
    );
}

#[test]
fn posix_shell_args_become_positional_params() {

    for shell in [Shell::Bash, Shell::Zsh, Shell::Sh] {
        let args = vec!["hello world".to_string(), "a\"b".to_string()];
        let v = shell.derive_exec_args_with("echo $1; echo $2", Some(&args));
        assert_eq!(&v[1..4], ["-c", "echo $1; echo $2", "_"]);
        assert_eq!(&v[4..], &args);
        assert_eq!(v.len(), 6);
    }

    let bare = Shell::Bash.derive_exec_args("ls -la");
    assert_eq!(bare.len(), 3);
    let empty = Shell::Bash.derive_exec_args_with("ls -la", Some(&[]));
    assert_eq!(empty.len(), 3);
    assert!(!empty.contains(&"_".to_string()));
}

macro_rules! skip_without_shell {
    ($shell:expr, $label:expr) => {{
        if !shell_available($shell) {
            let required = std::env::var("QAQH_REQUIRE_SHELL").is_ok_and(|v| v == "1");
            assert!(
                !required,
                "SKIPPED-BUT-REQUIRED: {} 不可用，而 QAQH_REQUIRE_SHELL=1 要求真跑",
                $label
            );
            eprintln!(
                "SKIPPED: {} 不可用（未执行，勿当通过）；设 QAQH_REQUIRE_SHELL=1 可强制失败",
                $label
            );
            return;
        }
    }};
}

fn pwsh_regression_runner_ready() -> bool {
    shell_available(Shell::PowerShell)
}

fn bash_positional_quote_roundtrip_ok() -> bool {
    let argv =
        Shell::Bash.derive_exec_args_with(r#"printf %s "$1""#, Some(&[r#"x"y"#.to_string()]));
    let out = super::direct::direct_exec(
        &argv,
        None,
        None,
        1000,
        15,
        None,
        None,
        None,
        "probe-quote-roundtrip",
    );
    out.status == "completed" && out.exit_code == Some(0) && out.output.trim() == r#"x"y"#
}

#[test]
fn exec_with_bash_shell_and_args_executes_via_positional_params() {
    skip_without_shell!(Shell::Bash, "bash");
    if !bash_positional_quote_roundtrip_ok() {
        let required = std::env::var("QAQH_REQUIRE_SHELL").is_ok_and(|v| v == "1");
        assert!(
            !required,
            "SKIPPED-BUT-REQUIRED: bash positional quote roundtrip is broken (MSYS bash 5.3+)，而 QAQH_REQUIRE_SHELL=1 要求真跑"
        );
        eprintln!(
            "SKIPPED: bash positional quote roundtrip is broken on this bash (MSYS 5.3 `\\\"` mangling)；未执行，勿当通过"
        );
        return;
    }
    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "echo \"$1\"; echo \"$2\"", "shell": "bash", "args": ["hello world", "a\"b"], "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());
    let v: serde_json::Value = serde_json::from_str(r.model_text()).expect("valid json");
    let output = v.get("output").and_then(|x| x.as_str()).unwrap_or("");
    assert!(output.contains("hello world"), "output: {output}");
    assert!(output.contains("a\"b"), "output: {output}");
}

#[test]
fn cmd_tool_with_args_rejected() {

    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "dir", "shell": "cmd", "args": ["x"], "cwd": std::env::current_dir().unwrap() }),
    );
    let r = crate::process::exec::run_exec_for_test(&ctx.ctx, ctx.args, Some(Shell::Cmd));
    assert!(!r.is_success(), "cmd + args must fail");
    assert!(
        r.payload
            .error
            .as_ref()
            .is_some_and(|e| e.code == "args_not_supported"),
        "error code: {:?}, model text: {}",
        r.payload.error,
        r.model_text()
    );
}

#[test]
fn pwsh_tool_with_args_executes_via_command_with_args() {
    if !pwsh_regression_runner_ready() {
        skip_without_shell!(Shell::PowerShell, "pwsh");
    }
    assert!(shell_available(Shell::PowerShell));
    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "$args | % { \"arg: $_\" }", "shell": "pwsh", "args": ["hello world", "a\"b"], "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());

    let v: serde_json::Value = serde_json::from_str(r.model_text()).expect("valid json");
    let output = v.get("output").and_then(|x| x.as_str()).unwrap_or("");
    assert!(output.contains("hello world"), "output: {output}");
    assert!(output.contains("a\"b"), "output: {output}");
}

#[test]
fn pwsh_tool_with_chinese_args_via_command_with_args() {
    if !pwsh_regression_runner_ready() {
        skip_without_shell!(Shell::PowerShell, "pwsh");
    }
    assert!(shell_available(Shell::PowerShell));
    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "Write-Output $args[0]", "shell": "pwsh", "args": ["中文测试"], "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());
    assert!(
        r.model_text().contains("中文测试"),
        "output: {}",
        r.model_text()
    );
}

#[test]
fn pwsh_captured_utf8_child_output_survives_oem_host() {
    if !pwsh_regression_runner_ready() {
        skip_without_shell!(Shell::PowerShell, "pwsh");
    }
    assert!(shell_available(Shell::PowerShell));

    let ctx = make_ctx(
        "exec",
        serde_json::json!({
            "command": "$cmd = '[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Write-Output 中文内层输出'; $out = pwsh -NoProfile -NonInteractive -Command $cmd; \"R:[$out]\"",
            "shell": "pwsh",
            "cwd": std::env::current_dir().unwrap(),
        }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());
    let v: serde_json::Value = serde_json::from_str(r.model_text()).expect("valid json");
    let output = v.get("output").and_then(|x| x.as_str()).unwrap_or("");
    assert!(
        output.contains("R:[中文内层输出]"),
        "捕获型 UTF-8 子进程输出被转码损坏，output: {output}"
    );
}
#[test]
fn test_git_status_returns_output() {
    let argv = vec!["git".to_string(), "status".to_string()];
    let result = direct_exec(&argv, None, None, 10000, 10, None, None, None, "test");
    eprintln!(
        "exit_code={:?} timed_out={}",
        result.exit_code, result.timed_out
    );
    assert!(!result.timed_out, "timed out");
    assert!(!result.output.is_empty(), "no output");
}

#[test]
fn test_git_diff_returns_output() {
    let argv = vec!["git".to_string(), "diff".to_string(), "--stat".to_string()];
    let result = direct_exec(&argv, None, None, 10000, 10, None, None, None, "test");
    eprintln!(
        "exit_code={:?} timed_out={}",
        result.exit_code, result.timed_out
    );
    assert!(!result.timed_out, "timed out");
}

#[test]
fn test_cargo_check_returns_output() {
    let argv = vec![
        "cargo".to_string(),
        "check".to_string(),
        "-p".to_string(),
        "qaqh-types".to_string(),
    ];
    let result = direct_exec(&argv, None, None, 10000, 60, None, None, None, "test");
    eprintln!(
        "exit_code={:?} timed_out={}",
        result.exit_code, result.timed_out
    );
    assert!(!result.timed_out, "timed out");
    assert!(!result.output.is_empty(), "no output");
}

#[cfg(windows)]
#[test]
fn per_call_cancel_stops_only_the_running_command() {
    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        "ping -n 6 127.0.0.1 >NUL".to_string(),
    ];
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        signal.store(true, std::sync::atomic::Ordering::SeqCst);
    });

    let result = direct_exec(
        &argv,
        None,
        None,
        100,
        10,
        None,
        Some(cancel.as_ref()),
        None,
        "test",
    );
    assert!(
        result.cancelled,
        "per-call cancellation should stop the child"
    );
}

#[cfg(not(windows))]
#[test]
fn per_call_cancel_stops_only_the_running_command() {
    let argv = vec!["sleep".to_string(), "6".to_string()];
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        signal.store(true, std::sync::atomic::Ordering::SeqCst);
    });

    let result = direct_exec(
        &argv,
        None,
        None,
        100,
        10,
        None,
        Some(cancel.as_ref()),
        None,
        "test",
    );
    assert!(
        result.cancelled,
        "per-call cancellation should stop the child"
    );
}

#[cfg(not(windows))]
#[test]
fn grandchild_holding_pipe_write_end_collects_bounded() {
    let argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        "sleep 5 & echo GRANDCHILD-HOLDS-PIPE".to_string(),
    ];
    let start = std::time::Instant::now();
    let result = direct_exec(&argv, None, None, 10000, 10, None, None, None, "test");
    let elapsed = start.elapsed();
    assert!(
        result.output.contains("GRANDCHILD-HOLDS-PIPE"),
        "registry snapshot must retain child output: {}",
        result.output
    );
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "collect must not wait for grandchild-held pipe EOF, took {elapsed:?}"
    );
}

#[cfg(not(windows))]
#[test]
fn reader_threads_terminate_after_grandchild_settle_even_without_eof() {
    let argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        "echo settled; sleep 5 &".to_string(),
    ];
    let (tx, rx) = crate::process::bounded_exec_progress_channel();
    let start = std::time::Instant::now();
    let _result = direct_exec(&argv, None, None, 10000, 10, None, None, Some(tx), "test");
    let deadline = start + std::time::Duration::from_secs(5);
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(_) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "读线程必须在 settle 预算内退出（sender drop → Disconnected）"
                );
            }
        }
    }
}

#[cfg(not(windows))]
#[test]
fn seal_uses_full_registry_capture_not_tail_when_grandchild_holds_pipe() {
    let argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        "seq 1 3000; sleep 5 &".to_string(),
    ];
    let result = direct_exec(&argv, None, None, 100000, 10, None, None, None, "test");
    assert!(
        result.output.contains("3000"),
        "末行必须存活: {:?}",
        result.output.get(..200)
    );
    assert!(
        result.output.lines().count() >= 2999,
        "3000 行输出不得被 tail 裁剪，实际 {} 行",
        result.output.lines().count()
    );
}

#[cfg(windows)]
#[test]
fn grandchild_holding_pipe_write_end_collects_bounded() {
    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        "start /b cmd /c \"timeout /t 5 >NUL\" & echo GRANDCHILD-HOLDS-PIPE".to_string(),
    ];
    let start = std::time::Instant::now();
    let result = direct_exec(&argv, None, None, 10000, 10, None, None, None, "test");
    let elapsed = start.elapsed();
    assert!(
        result.output.contains("GRANDCHILD-HOLDS-PIPE"),
        "registry snapshot must retain child output: {}",
        result.output
    );
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "collect must not wait for grandchild-held pipe EOF, took {elapsed:?}"
    );
}

#[test]
fn truncated_output_instructs_the_model_to_retry_narrowly() {
    let text = "token ".repeat(1_000);
    let truncated = char_truncate(&text, 10);
    assert!(truncated.contains("Call exec again with a narrower command or a filtering pipeline."));
}

#[test]
fn pipe_reader_forwards_retained_chunks_with_the_call_id() {
    let (tx, rx) = crate::process::bounded_exec_progress_channel();

    let proc_id = crate::process::process_registry::ProcessRegistry::register("reader-test");
    let mut stream = std::io::Cursor::new(b"first\nsecond\n".to_vec());
    let ctx = PipePumpCtx {
        progress_tx: Some(tx),
        tool_call_id: "call-stream-1".to_string(),
        output_stream: ExecOutputStream::Stdout,
        progress_seq: Arc::new(AtomicU64::new(0)),
        registry_id: proc_id,
    };
    let (saw_eof, capped) =
        drain_pipe_to_registry(&mut stream, 1024, &ctx, &mut |_s: &mut std::io::Cursor<
            Vec<u8>,
        >| {
            Ok(Readiness::Ready(None))
        });

    let chunks: Vec<_> = rx.try_iter().collect();
    let (full_out, _) = crate::process::process_registry::ProcessRegistry::captured_full(proc_id)
        .expect("registry entry must exist");
    assert_eq!(full_out, "first\nsecond\n");
    assert!(saw_eof, "Cursor 读尽即 EOF");
    assert!(!capped);
    assert_eq!(
        chunks,
        vec![ExecProgressEvent {
            tool_call_id: "call-stream-1".to_string(),
            stream: ExecOutputStream::Stdout,
            seq: 0,
            chunk: "first\nsecond\n".to_string(),

            bytes_total: "first\nsecond\n".len() as u64,
        }]
    );
}

#[cfg(windows)]
#[test]
fn exec_forwards_stdout_to_the_progress_channel_before_returning() {
    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        "echo streamed-output".to_string(),
    ];
    let (tx, rx) = crate::process::bounded_exec_progress_channel();

    let result = direct_exec(
        &argv,
        None,
        None,
        100,
        10,
        None,
        None,
        Some(tx),
        "call-stream-2",
    );
    let chunks: Vec<_> = rx.try_iter().collect();

    assert!(result.output.contains("streamed-output"));
    assert!(chunks.iter().any(|event| {
        event.tool_call_id == "call-stream-2"
            && event.stream == ExecOutputStream::Stdout
            && event.chunk.contains("streamed-output")
    }));
}

#[test]
fn reader_settle_gives_up_without_eof_for_a_live_stream() {
    let proc_id = crate::process::process_registry::ProcessRegistry::register("no-eof-test");

    crate::process::process_registry::ProcessRegistry::mark_exited(proc_id, 0);
    struct BlockingStream;
    impl std::io::Read for BlockingStream {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
        }
    }
    let ctx = PipePumpCtx {
        progress_tx: None,
        tool_call_id: "no-eof".to_string(),
        output_stream: ExecOutputStream::Stdout,
        progress_seq: Arc::new(AtomicU64::new(0)),
        registry_id: proc_id,
    };
    let start = std::time::Instant::now();
    let (saw_eof, capped) = drain_pipe_to_registry(
        &mut BlockingStream,
        1024,
        &ctx,
        &mut |_s: &mut BlockingStream| Ok(Readiness::Empty),
    );
    assert!(
        !saw_eof,
        "未读到 Ok(0) 就必须报 saw_eof=false（truncated 保守提示的来源）"
    );
    assert!(!capped);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "settle 兜底必须在有界预算内返回，实测 {:?}",
        start.elapsed()
    );
}

#[test]
fn missing_eof_warning_carries_the_diagnostic_evidence() {
    let warning = reader_eof_warning(7, "rg ...", false, true, false, true, 42, Some(0), false);
    for needle in [
        "proc_id=7",
        "cmd=rg ...",
        "stdout_eof=false",
        "stderr_eof=true",
        "stdout_capped=false",
        "stderr_capped=true",
        "captured_bytes=42",
        "exit_code=0",
        "cancelled=false",
        "truncated=true",
    ] {
        assert!(warning.contains(needle), "warn 正文缺 {needle}: {warning}");
    }
    assert!(
        warning.contains("WARN") || warning.contains("not reached EOF"),
        "warn 正文需能自证是缺 EOF 路径: {warning}"
    );
}

#[test]
fn byte_cap_exhaustion_keeps_draining_until_eof() {
    let proc_id = crate::process::process_registry::ProcessRegistry::register("cap-drain-test");
    let mut input = vec![b'x'; 1024];
    input.extend(std::iter::repeat_n(b'y', 512));
    let mut stream = std::io::Cursor::new(input);
    let ctx = PipePumpCtx {
        progress_tx: None,
        tool_call_id: "cap-drain".to_string(),
        output_stream: ExecOutputStream::Stdout,
        progress_seq: Arc::new(AtomicU64::new(0)),
        registry_id: proc_id,
    };
    let (saw_eof, capped) =
        drain_pipe_to_registry(&mut stream, 1024, &ctx, &mut |_s: &mut std::io::Cursor<
            Vec<u8>,
        >| {
            Ok(Readiness::Ready(None))
        });
    assert!(capped, "超出预算的字节必须置 capped");
    assert!(
        saw_eof,
        "预算耗尽只丢数据不停止排空：既有语义是继续读到 Ok(0)"
    );
    let (full_out, _) = crate::process::process_registry::ProcessRegistry::captured_full(proc_id)
        .expect("registry entry must exist");
    assert_eq!(full_out.len(), 1024, "超限部分丢弃，预算内的字节全保留");
}

#[test]
fn pipe_reader_keeps_split_utf8_characters_intact_for_the_ui() {
    let (tx, rx) = crate::process::bounded_exec_progress_channel();
    let mut input = vec![b'a'; 8191];
    input.extend_from_slice("中".as_bytes());
    let proc_id = crate::process::process_registry::ProcessRegistry::register("utf8-reader-test");
    let mut stream = std::io::Cursor::new(input);
    let ctx = PipePumpCtx {
        progress_tx: Some(tx),
        tool_call_id: "utf8".to_string(),
        output_stream: ExecOutputStream::Stdout,
        progress_seq: Arc::new(AtomicU64::new(0)),
        registry_id: proc_id,
    };
    let (saw_eof, capped) = drain_pipe_to_registry(
        &mut stream,
        16 * 1024,
        &ctx,
        &mut |_s: &mut std::io::Cursor<Vec<u8>>| Ok(Readiness::Ready(None)),
    );
    assert!(saw_eof);
    assert!(!capped);
    let (full_out, _) = crate::process::process_registry::ProcessRegistry::captured_full(proc_id)
        .expect("registry entry must exist");
    assert!(full_out.ends_with('中'));
    assert!(!full_out.contains('\u{fffd}'));
    let text: String = rx.try_iter().map(|event| event.chunk).collect();
    assert!(text.ends_with('中'));
    assert!(!text.contains('\u{fffd}'));
}

#[cfg(windows)]
#[test]
fn windows_oem_output_is_decoded_without_utf8_beta_mode() {

    assert_eq!(
        decode_windows_oem(&[0xD5, 0xFD, 0xD4, 0xDA]),
        Some("正在".to_string())
    );
}

#[test]
fn bounded_progress_queue_drops_updates_without_blocking_pipe_readers() {
    let (tx, _rx) = crate::process::bounded_exec_progress_channel();
    for seq in 0..=crate::process::EXEC_PROGRESS_CHANNEL_CAPACITY {
        tx.try_send(ExecProgressEvent {
            tool_call_id: "bounded".to_string(),
            stream: ExecOutputStream::Stdout,
            seq: seq as u64,
            chunk: "x".to_string(),
            bytes_total: 0,
        });
    }
    assert_eq!(tx.dropped_bytes(), 1);

    assert_eq!(
        tx.totals().total_bytes(),
        crate::process::EXEC_PROGRESS_CHANNEL_CAPACITY as u64 + 1
    );
}

#[test]
fn wait_for_returns_promptly_on_per_call_cancel() {
    let id = crate::process::process_registry::ProcessRegistry::register("wait-cancel-test");

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        signal.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let start = std::time::Instant::now();
    let info = crate::process::process_registry::ProcessRegistry::wait_for(id, 30, Some(&cancel))
        .expect("wait_for 必须返回");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "取消必须立即打破 wait_for 阻塞"
    );
    assert_eq!(info["wait_interrupted_by_cancel"], serde_json::json!(true));
}

#[cfg(not(windows))]
#[test]
fn exec_tool_full_lifecycle_smoke_foreground_handoff_kill() {
    skip_without_shell!(Shell::Bash, "bash");
    let cwd = std::env::current_dir().unwrap();

    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "echo SMOKE-FOREGROUND-OK", "cwd": cwd }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "foreground: {}", r.model_text());
    assert!(r.model_text().contains("SMOKE-FOREGROUND-OK"));

    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "sleep 30", "cwd": cwd, "background_after_secs": 1 }),
    );
    let r = handle_run_exec(ctx);
    let v: serde_json::Value =
        serde_json::from_str(r.model_text()).expect("exec 工具结果必须是 ExecOutput JSON");
    assert_eq!(v["status"], "backgrounded", "移交状态: {v}");
    let pid = v["process_id"].as_u64().expect("移交必须携带 process_id") as u32;

    let info =
        crate::process::process_registry::ProcessRegistry::get_info(pid).expect("移交后条目必须在注册表");
    assert_eq!(info["status"], "running");

    assert_eq!(
        crate::process::process_registry::ProcessRegistry::kill(pid),
        crate::process::process_registry::KillOutcome::Killed,
        "在册进程 kill 应成功"
    );
    let after = crate::process::process_registry::ProcessRegistry::get_info(pid).expect("仍被跟踪");
    assert_eq!(after["status"], "killed");

    let final_info = crate::process::process_registry::ProcessRegistry::wait_for(pid, 10, None)
        .expect("wait_for 必须返回");
    assert_eq!(final_info["status"], "killed");
}

#[test]
fn background_derivation_detection_boundaries() {
    assert!(detect_background_derivation("nohup ./x run > log 2>&1 &"));
    assert!(detect_background_derivation("sleep 30 &"));
    assert!(detect_background_derivation("a & b"));

    assert!(!detect_background_derivation("cargo test && cargo clippy"));
    assert!(!detect_background_derivation("cmd >f 2>&1"));
    assert!(!detect_background_derivation("cmd &>f"));
    assert!(!detect_background_derivation("echo ok"));
}

#[cfg(not(windows))]
#[test]
fn exec_tool_appends_background_derivation_hint() {
    skip_without_shell!(Shell::Bash, "bash");
    let ctx = make_ctx(
        "exec",
        serde_json::json!({
            "command": "sleep 1 & echo HINT-E2E",
            "cwd": std::env::current_dir().unwrap()
        }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "result: {}", r.model_text());
    assert!(r.model_text().contains("HINT-E2E"));
    assert!(
        r.model_text().contains("[!] 后台派生检测"),
        "强提示必须随结果输出"
    );
}

#[test]
fn shell_detect_finds_available_shell() {
    let shell = Shell::detect();
    let path = shell.path();

    let status = std::process::Command::new(path)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    assert!(
        status.is_ok(),
        "detected shell '{path}' should be runnable (got {:?})",
        shell
    );
}

#[test]
fn command_mode_uses_detected_shell() {

    let argv = Shell::detect().derive_exec_args("echo hello-from-shell");
    let result = direct_exec(&argv, None, None, 100, 10, None, None, None, "shell-test");
    assert_eq!(
        result.exit_code,
        Some(0),
        "shell exec failed: {}",
        result.output
    );

    assert!(
        result.output.contains("hello-from-shell"),
        "expected 'hello-from-shell' in output, got: '{}'",
        result.output
    );
}

#[cfg(windows)]
#[test]
fn explicit_bash_shell_resolves_git_bash() {

    let argv = Shell::from_name("bash")
        .expect("bash name resolves")
        .derive_exec_args("echo posix-ok | tr a-z A-Z");
    let result = direct_exec(&argv, None, None, 100, 10, None, None, None, "bash-test");
    assert_eq!(
        result.exit_code,
        Some(0),
        "bash exec failed: {}",
        result.output
    );
    assert!(
        result.output.contains("POSIX-OK"),
        "bash pipeline output missing marker: {}",
        result.output
    );
}

#[test]
fn shell_discovery_does_not_execute_path_candidates() {
    let root = std::env::temp_dir().join(format!("qaqh-exec-shell-probe-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    #[cfg(windows)]
    let candidate = root.join("probe-shell.exe");
    #[cfg(not(windows))]
    let candidate = root.join("probe-shell");
    #[cfg(windows)]
    std::fs::write(&candidate, b"not an executable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&candidate, b"#!/bin/sh\n: > \"$0.ran\"\n").unwrap();
        std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    assert!(executable_in_dirs(
        "probe-shell",
        std::iter::once(root.clone())
    ));
    assert!(!root.join("probe-shell.ran").exists());

    let _ = std::fs::remove_file(candidate);
    let _ = std::fs::remove_dir(root);
}

#[cfg(windows)]
#[test]
fn timeout_transfers_process_to_background_registry() {

    let argv = vec![
        "powershell".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "Start-Sleep -Seconds 8; Write-Output done".to_string(),
    ];
    let result = direct_exec(&argv, None, None, 100, 3, None, None, None, "bg-test");
    assert!(result.timed_out, "应超时");
    assert_eq!(result.status, "backgrounded", "超时 = 移交后台");
    let pid = result.process_id.expect("移交必须携带 process_id");

    let info = crate::process::process_registry::ProcessRegistry::get_info(pid).expect("进程必须在注册表");
    assert_eq!(info["status"], "running", "移交后进程不得被杀");
    assert!(
        result.output.contains("process(action="),
        "提示应指向 process 检查动作"
    );

    let final_info = crate::process::process_registry::ProcessRegistry::wait_for(pid, 15, None)
        .expect("wait_for 必须返回");
    eprintln!("final_info: {final_info}");
    assert_eq!(final_info["status"], "exited", "ping 自然结束后应为 exited");

    assert!(final_info["output"].is_string() || final_info.get("output_tail").is_some());
}

#[cfg(windows)]
#[test]
fn backgrounded_process_check_sees_running_then_kill_tree() {

    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        "ping -n 8 127.0.0.1 >NUL".to_string(),
    ];
    let result = direct_exec(&argv, None, None, 100, 2, None, None, None, "bg-kill");
    let pid = result.process_id.expect("process_id");
    assert_eq!(
        crate::process::process_registry::ProcessRegistry::get_info(pid).unwrap()["status"],
        "running"
    );

    assert_eq!(
        crate::process::process_registry::ProcessRegistry::kill(pid),
        crate::process::process_registry::KillOutcome::Killed,
        "在册进程 kill 应成功"
    );
    let after = crate::process::process_registry::ProcessRegistry::get_info(pid).expect("still tracked");
    assert_eq!(after["status"], "killed");
}

#[cfg(windows)]
#[test]
fn background_after_secs_handoff_before_timeout() {

    let argv = vec![
        "powershell".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "Start-Sleep -Seconds 8; Write-Output done".to_string(),
    ];
    let started = std::time::Instant::now();
    let result = direct_exec(&argv, None, None, 100, 60, Some(3), None, None, "bg-fast");
    let elapsed = started.elapsed().as_secs_f64();
    assert!(result.timed_out, "观察窗口到期应移交");
    assert_eq!(result.status, "backgrounded");
    assert!(
        elapsed < 10.0,
        "移交必须远早于 timeout=60s，实际 {elapsed}s"
    );
    let pid = result.process_id.expect("移交必须携带 process_id");
    let info = crate::process::process_registry::ProcessRegistry::get_info(pid).expect("in registry");
    assert_eq!(info["status"], "running", "移交后进程存活");
    assert!(
        result.output.contains("transferred_after_secs"),
        "backgrounded 输出应包含移交耗时字段"
    );

    let final_info = crate::process::process_registry::ProcessRegistry::wait_for(pid, 15, None)
        .expect("wait_for 必须返回");
    assert_eq!(final_info["status"], "exited");
}

#[cfg(windows)]
#[test]
fn backgrounded_status_refreshes_when_child_exits_while_grandchild_holds_pipe() {

    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        "start /b cmd /c ping -n 6 127.0.0.1 >NUL & ping -n 2 127.0.0.1 >NUL & exit 0".to_string(),
    ];
    let result = direct_exec(
        &argv,
        None,
        None,
        100,
        15,
        Some(1),
        None,
        None,
        "bg-grandchild",
    );
    assert_eq!(result.status, "backgrounded", "1 秒观察窗到期应移交");
    let pid = result.process_id.expect("process_id");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut status = String::new();
    while std::time::Instant::now() < deadline {
        let _ = crate::process::process_registry::ProcessRegistry::try_wait(pid);
        status = crate::process::process_registry::ProcessRegistry::get_info(pid)
            .map(|i| i["status"].as_str().unwrap_or("").to_string())
            .unwrap_or_default();
        if status == "exited" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_eq!(
        status, "exited",
        "子进程退出后状态必须刷新（不依赖孙进程管道 EOF）"
    );

    assert_eq!(
        crate::process::process_registry::ProcessRegistry::kill(pid),
        crate::process::process_registry::KillOutcome::Killed,
        "在册进程 kill 应成功"
    );
    let after = crate::process::process_registry::ProcessRegistry::get_info(pid).expect("still tracked");
    assert_eq!(after["status"], "killed");
}

fn make_ctx(name: &str, args: serde_json::Value) -> TestCall {

    let workspace = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .to_string_lossy()
        .into_owned();
    TestCall {
        ctx: crate::process::tool_api::ToolCallContext {
            call_id: "exec-test".into(),
            session_id: String::new(),
            workspace_root: crate::process::permission::resolve_target_path(std::path::PathBuf::from(
                &workspace,
            )),
            permission_level: crate::process::permission::PermissionLevel::ReadOnly,
            sandbox: crate::process::tool_api::SandboxMode::Main,
            sandbox_spec: crate::process::tool_api::SandboxSpec::workspace_write(std::path::PathBuf::from(
                workspace,
            )),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: std::time::Duration::from_secs(30),
            cancellation: crate::process::tool_api::CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: crate::process::tool_api::ToolCallSource::Model,
        },
        args,
        _name: name.into(),
    }
}

struct TestCall {
    ctx: crate::process::tool_api::ToolCallContext,
    args: serde_json::Value,
    _name: String,
}

fn handle_run_exec(call: TestCall) -> crate::process::test_wire::TestToolResult {
    crate::process::exec::run_exec_for_test(&call.ctx, call.args, None)
}

#[test]
fn exec_args_schema_keeps_shell_whitelist_and_no_argv() {

    let schema = crate::process::tool_api::schema::schema_of::<super::handler::ExecArgs>();
    let props = schema
        .get("properties")
        .expect("ExecArgs must be an object schema");

    let shell = &props["shell"];
    assert!(
        shell["description"].as_str().is_some_and(|d| {
            d.contains("pwsh | bash | bash4windows | zsh | sh") && !d.contains("powershell")
        }),
        "exec.shell description must enumerate accepted shells: {:?}",
        shell["description"]
    );
    assert!(props.get("command").is_some());
    assert!(
        props.get("argv").is_none(),
        "argv support must stay removed"
    );
    assert!(props.get("args").is_some());

    assert!(
        schema
            .get("required")
            .and_then(|r| r.as_array())
            .is_none_or(|r| !r.contains(&serde_json::json!("command"))),
        "command is serde(default); required set comes from the type"
    );
}

#[test]
fn exec_tool_executes_command_through_default_shell() {
    skip_without_shell!(Shell::Bash, "bash");

    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "echo shell-tool-ok", "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());
    assert!(r.model_text().contains("shell-tool-ok"));
}

#[test]
fn pwsh_tool_executes_command_through_fixed_shell() {
    skip_without_shell!(Shell::PowerShell, "pwsh");
    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "command": "Write-Output shell-tool-ok", "shell": "pwsh", "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(r.is_success(), "model text: {}", r.model_text());
    assert!(r.model_text().contains("shell-tool-ok"));
}

#[test]
fn exec_injects_config_env_overlay_and_model_env_wins() {
    skip_without_shell!(Shell::Bash, "bash");

    let _guard = crate::process::exec::env_overlay::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    crate::process::exec::env_overlay::apply(&std::collections::BTreeMap::from([
        (
            "QAQH_OVERLAY_TEST_VAR".to_string(),
            "from-overlay".to_string(),
        ),
        (
            "QAQH_OVERLAY_ONLY".to_string(),
            "only-in-overlay".to_string(),
        ),
    ]));
    let ctx = make_ctx(
        "exec",
        serde_json::json!({
            "command": "echo o=$QAQH_OVERLAY_TEST_VAR p=$QAQH_OVERLAY_ONLY m=$QAQH_MODEL_TEST_VAR",
            "shell": "bash",
            "env": {
                "QAQH_OVERLAY_TEST_VAR": "from-model",
                "QAQH_MODEL_TEST_VAR": "from-model-env"
            },
            "cwd": std::env::current_dir().unwrap()
        }),
    );
    let r = handle_run_exec(ctx);

    crate::process::exec::env_overlay::apply(&std::collections::BTreeMap::new());
    assert!(r.is_success(), "model text: {}", r.model_text());

    assert!(
        r.model_text()
            .contains("o=from-model p=only-in-overlay m=from-model-env"),
        "overlay 层序失效: {}",
        r.model_text()
    );
}

#[test]
fn exec_rejects_removed_argv_and_requires_command() {
    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "argv": ["echo", "hi"], "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(!r.is_success(), "removed argv must fail");
    assert!(
        r.payload.error
            .as_ref()
            .is_some_and(|e| e.code == "invalid_arguments"),
        "error code: {:?}, model text: {}",
        r.payload.error,
        r.model_text()
    );

    let ctx = make_ctx(
        "exec",
        serde_json::json!({ "cwd": std::env::current_dir().unwrap() }),
    );
    let r = handle_run_exec(ctx);
    assert!(!r.is_success(), "missing command must fail");
    assert!(
        r.payload.error
            .as_ref()
            .is_some_and(|e| e.code == "missing_command"),
        "error code: {:?}, model text: {}",
        r.payload.error,
        r.model_text()
    );
}

#[cfg(windows)]
#[test]
fn sbx_bypass_authorized_write_lands_and_unauthorized_denied() {
    use crate::process::exec::direct::direct_exec_sandboxed;
    use qaqh_config::policy::{NetworkPolicy, SandboxBackend, SandboxSpec};

    if is_elevated() {
        eprintln!("skipped: elevated process");
        return;
    }

    let ws = tempfile::tempdir().expect("workspace tempdir");
    let ws_root = ws.path().to_path_buf();
    let ws_str = ws_root.to_string_lossy().into_owned();

    let mut spec = SandboxSpec::workspace_write(ws_root.clone());
    spec.backend = SandboxBackend::WindowsToken;
    spec.network = NetworkPolicy::Deny;

    let argv = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "echo sbx-ok".to_string(),
    ];
    let out = direct_exec_sandboxed(
        &argv,
        None,
        Some(&ws_str),
        10000,
        60,
        None,
        None,
        None,
        "sbx-smoke-echo",
        &spec,
        "echo sbx-ok",
    );
    assert_eq!(out.exit_code, Some(0), "output: {}", out.output);
    assert!(
        out.output.contains("sbx-ok"),
        "echo output missing: {}",
        out.output
    );

    let argv = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "echo sbx-data > sbx_smoke.txt".to_string(),
    ];
    let out = direct_exec_sandboxed(
        &argv,
        None,
        Some(&ws_str),
        10000,
        60,
        None,
        None,
        None,
        "sbx-smoke-allow",
        &spec,
        "echo sbx-data > sbx_smoke.txt",
    );
    assert_eq!(out.exit_code, Some(0), "output: {}", out.output);
    assert!(
        ws_root.join("sbx_smoke.txt").is_file(),
        "authorized write did not land in workspace"
    );

    let outside = tempfile::tempdir().expect("outside tempdir");
    let target = outside.path().join("sbx_escape_probe.txt");
    let argv = vec![
        "cmd".to_string(),
        "/c".to_string(),
        format!("echo escape > {}", target.display()),
    ];
    let out = direct_exec_sandboxed(
        &argv,
        None,
        None,
        10000,
        60,
        None,
        None,
        None,
        "sbx-smoke-deny",
        &spec,
        &format!("echo escape > {}", target.display()),
    );
    assert!(
        !target.exists(),
        "unauthorized write ESCAPED the token plane: {}",
        target.display()
    );
    let _ = out;
}

#[cfg(windows)]
#[test]
fn sbx_auto_session_spec_unauthorized_write_is_enforced() {
    use crate::process::exec::direct::direct_exec_sandboxed;
    use qaqh_config::policy::SandboxSpec;

    if is_elevated() {
        eprintln!("skipped: elevated process");
        return;
    }

    let ws = tempfile::tempdir().expect("workspace tempdir");
    let ws_root = ws.path().to_path_buf();
    let ws_str = ws_root.to_string_lossy().into_owned();

    let spec = SandboxSpec::workspace_write(ws_root.clone());

    let argv = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "echo auto-ok > sbx_auto_probe.txt".to_string(),
    ];
    let out = direct_exec_sandboxed(
        &argv,
        None,
        Some(&ws_str),
        10000,
        60,
        None,
        None,
        None,
        "sbx-auto-allow",
        &spec,
        "echo auto-ok > sbx_auto_probe.txt",
    );
    assert_eq!(out.exit_code, Some(0), "output: {}", out.output);
    assert!(
        ws_root.join("sbx_auto_probe.txt").is_file(),
        "authorized write did not land in workspace"
    );

    let outside = tempfile::tempdir().expect("outside tempdir");
    let target = outside.path().join("sbx_auto_escape.txt");
    let argv = vec![
        "cmd".to_string(),
        "/c".to_string(),
        format!("echo escape > {}", target.display()),
    ];
    let out = direct_exec_sandboxed(
        &argv,
        None,
        None,
        10000,
        60,
        None,
        None,
        None,
        "sbx-auto-deny",
        &spec,
        &format!("echo escape > {}", target.display()),
    );
    assert!(
        !target.exists(),
        "AUTO-spec unauthorized write ESCAPED (plain spawn despite windows_token log): {} — output: {}",
        target.display(),
        out.output
    );
    let _ = out;
}

#[cfg(windows)]
fn is_elevated() -> bool {
    let probe = std::path::PathBuf::from("C:/Program Files/qaqh-sbx-elevation-probe.tmp");
    let Ok(_) = std::fs::write(&probe, b"probe") else {
        return false;
    };
    let _ = std::fs::remove_file(&probe);
    true
}

#[cfg(any(unix, windows))]
fn pty_args(value: serde_json::Value) -> super::handler::ExecArgs {
    serde_json::from_value(value).expect("exec args")
}

#[cfg(unix)]
#[test]
fn tty_exec_returns_output_and_exit_code() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({"command": "echo pty-tty-ok", "tty": true})),
        None,
        None,
    )
    .expect("tty exec");
    assert_eq!(output.exit_code, Some(0), "output: {}", output.output);
    assert!(
        output.stdout.contains("pty-tty-ok"),
        "stdout: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.is_empty(),
        "PTY 合流后 stderr 恒空: {:?}",
        output.stderr
    );
    assert!(!output.truncated);
    assert!(!output.timed_out);
}

#[cfg(unix)]
#[test]
fn tty_exec_merges_stderr_into_terminal_stream() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "echo pty-err-line >&2",
            "tty": true
        })),
        None,
        None,
    )
    .expect("tty exec");
    assert!(
        output.stdout.contains("pty-err-line"),
        "stderr 必须合流进终端流: {:?}",
        output.stdout
    );
}

#[cfg(unix)]
#[test]
fn tty_exec_allocates_a_real_terminal() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "test -t 0 && test -t 1 && echo PTY-ISATTY",
            "tty": true
        })),
        None,
        None,
    )
    .expect("tty exec");
    assert_eq!(output.exit_code, Some(0), "output: {}", output.output);
    assert!(
        output.stdout.contains("PTY-ISATTY"),
        "stdin/stdout 必须是终端: {:?}",
        output.stdout
    );
}

#[cfg(unix)]
#[test]
fn tty_exec_timeout_kills_the_process_group() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let start = std::time::Instant::now();
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "sleep 30",
            "tty": true,
            "timeout_secs": 1
        })),
        None,
        None,
    )
    .expect("tty exec");
    let elapsed = start.elapsed();
    assert!(output.timed_out, "oneshot 语义：超时必须标记 timed_out");
    assert_eq!(output.exit_code, None, "SIGKILL 组杀 → code None");
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "超时必须及时终止（实际 {elapsed:?}）"
    );
}

#[cfg(unix)]
#[test]
fn tty_exec_rejects_background_after_secs() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let error = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "echo x",
            "tty": true,
            "background_after_secs": 1
        })),
        None,
        None,
    )
    .expect_err("tty + background_after_secs 必须报参数错");
    match error {
        ToolExecutionError::Recoverable(error) => {
            assert_eq!(error.code.as_str(), "tty_background_unsupported");
        }
        ToolExecutionError::Fatal(error) => {
            panic!("unexpected fatal: {}", error.message)
        }
    }
}

#[cfg(unix)]
#[test]
fn tty_exec_streams_raw_ansi_to_progress_but_strips_it_for_the_model() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let (tx, rx) = crate::process::bounded_exec_progress_channel();
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "printf '\\033[31mPTY-RED\\033[0m\\n'",
            "tty": true
        })),
        None,
        Some(tx),
    )
    .expect("tty exec");
    let chunks: Vec<_> = rx.try_iter().collect();

    assert!(
        chunks
            .iter()
            .any(|event: &ExecProgressEvent| event.chunk.contains("\x1b[31m")),
        "progress 必须携带原始 ANSI: {:?}",
        chunks.iter().map(|event| &event.chunk).collect::<Vec<_>>()
    );

    assert!(
        output.output.contains("PTY-RED") && !output.output.contains('\x1b'),
        "模型侧必须剥 ANSI: {:?}",
        output.output
    );

    assert!(
        output.stdout.contains("PTY-RED") && output.stdout.contains('\x1b'),
        "stdout 必须保留原始终端流（含 ANSI）: {:?}",
        output.stdout
    );
}

#[cfg(windows)]
#[test]
fn tty_exec_runs_on_windows_conpty() {
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({"command": "echo pty-tty-ok", "tty": true})),
        None,
        None,
    )
    .expect("tty exec");
    assert_eq!(output.exit_code, Some(0), "output: {}", output.output);
    assert!(
        output.stdout.contains("pty-tty-ok"),
        "stdout: {:?}",
        output.stdout
    );
}

#[cfg(unix)]
#[test]
fn tty_flood_reports_omitted_bytes_instead_of_silent_truncation() {
    if !shell_available(Shell::Bash)
        || std::process::Command::new("python3")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
            == false
    {
        return;
    }
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "python3 -c \"import sys; sys.stdout.write('y'*2097152)\"",
            "tty": true,
            "timeout_secs": 60
        })),
        None,
        None,
    )
    .expect("tty flood exec");

    assert!(
        output.output_omitted_bytes > 0,
        "洪峰必须触发 omitted 记账: {}",
        output.output_omitted_bytes
    );
    assert!(output.output.contains('y'), "头/尾样本必须保留");
    assert!(output.truncated, "头部拼合输出应带 truncated 提示");
}

#[cfg(unix)]
#[test]
fn tty_exec_collects_bounded_when_grandchild_holds_pty_slave() {
    if !shell_available(Shell::Bash) {
        return;
    }
    let ctx = shell_test_context(None);
    let start = std::time::Instant::now();
    let output = run_exec(
        &ctx,
        pty_args(serde_json::json!({
            "command": "sleep 10 & echo PTY-GRANDCHILD-OK",
            "tty": true,
            "timeout_secs": 30
        })),
        None,
        None,
    )
    .expect("tty grandchild holding slave exec");
    let elapsed = start.elapsed();
    assert!(
        output.stdout.contains("PTY-GRANDCHILD-OK"),
        "stdout must contain output: {:?}",
        output.stdout
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "collect must not hang waiting for grandchild-held slave EOF, took {elapsed:?}"
    );
}

#[test]
fn forced_child_env_reaches_the_child() {
    skip_without_shell!(Shell::Bash, "bash");
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        shell_test_args(
            "echo PAGER=$PAGER GIT_PAGER=$GIT_PAGER GH_PAGER=$GH_PAGER GIT_TERMINAL_PROMPT=$GIT_TERMINAL_PROMPT GIT_EDITOR=$GIT_EDITOR",
            Some("bash"),
        ),
        None,
        None,
    )
    .expect("forced env execution");
    assert!(
        output
            .stdout
            .contains("PAGER=cat GIT_PAGER=cat GH_PAGER=cat GIT_TERMINAL_PROMPT=0 GIT_EDITOR=true"),
        "stdout: {:?}",
        output.stdout
    );
}

#[test]
fn pwsh_exit_code_survives_trailing_cmdlet() {
    skip_without_shell!(Shell::PowerShell, "pwsh");
    let ctx = shell_test_context(None);
    let output = run_exec(
        &ctx,
        shell_test_args("cmd /c exit 5; 'done'", Some("pwsh")),
        None,
        None,
    )
    .expect("pwsh exit code propagation");
    assert_eq!(output.exit_code, Some(5), "stdout: {:?}", output.stdout);
}

#[test]
fn model_requested_legacy_windows_shells_are_rejected() {
    let ctx = shell_test_context(None);
    for name in ["powershell", "cmd"] {
        let error = run_exec(
            &ctx,
            shell_test_args("echo must-not-run", Some(name)),
            None,
            None,
        )
        .expect_err("legacy shell must be rejected for model requests");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "unknown_shell", "{name}");
                assert!(
                    error.detail.contains("not selectable"),
                    "{name}: {}",
                    error.detail
                );
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {error:?}"),
        }
    }
}

#[test]
fn exec_command_shell_arg_whitelist_is_enum_enforced() {
    use crate::process::exec_session::{ExecCommandArgs, ShellName};
    let ok: ExecCommandArgs =
        serde_json::from_value(serde_json::json!({ "cmd": "x", "shell": "pwsh" }))
            .expect("pwsh is whitelisted");
    assert!(matches!(ok.shell, Some(ShellName::Pwsh)));
    for rejected in ["node", "python", "powershell", "cmd"] {
        assert!(
            serde_json::from_value::<ExecCommandArgs>(serde_json::json!({
                "cmd": "x",
                "shell": rejected
            }))
            .is_err(),
            "{rejected} must fail schema validation"
        );
    }
}

#[test]
fn minimal_child_env_passes_toolchain_vars_and_blocks_secrets() {
    let _guard = crate::process::exec::env_overlay::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev_android = std::env::var_os("ANDROID_HOME");
    let prev_ndk = std::env::var_os("ANDROID_NDK_HOME");
    let prev_java = std::env::var_os("JAVA_HOME");
    let prev_secret = std::env::var_os("QAQH_TEST_SECRET_API_KEY");

    unsafe {
        std::env::set_var("ANDROID_HOME", "D:\\sdk");
        std::env::set_var("ANDROID_NDK_HOME", "D:\\sdk\\ndk\\test");
        std::env::set_var("JAVA_HOME", "C:\\jdk");
        std::env::set_var("QAQH_TEST_SECRET_API_KEY", "super-secret-value");
    }

    let env: std::collections::HashMap<String, String> = super::direct::minimal_child_env()
        .into_iter()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();

    unsafe {
        match prev_android {
            Some(v) => std::env::set_var("ANDROID_HOME", v),
            None => std::env::remove_var("ANDROID_HOME"),
        }
        match prev_ndk {
            Some(v) => std::env::set_var("ANDROID_NDK_HOME", v),
            None => std::env::remove_var("ANDROID_NDK_HOME"),
        }
        match prev_java {
            Some(v) => std::env::set_var("JAVA_HOME", v),
            None => std::env::remove_var("JAVA_HOME"),
        }
        match prev_secret {
            Some(v) => std::env::set_var("QAQH_TEST_SECRET_API_KEY", v),
            None => std::env::remove_var("QAQH_TEST_SECRET_API_KEY"),
        }
    }

    assert_eq!(env.get("ANDROID_HOME").map(String::as_str), Some("D:\\sdk"));
    assert_eq!(
        env.get("ANDROID_NDK_HOME").map(String::as_str),
        Some("D:\\sdk\\ndk\\test")
    );
    assert_eq!(env.get("JAVA_HOME").map(String::as_str), Some("C:\\jdk"));
    assert!(!env.contains_key("QAQH_TEST_SECRET_API_KEY"));
}
