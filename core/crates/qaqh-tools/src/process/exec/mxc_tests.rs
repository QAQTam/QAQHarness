//! Real Windows MXC ProcessContainer tests for the tools execution layer.
//!
//! These exercise the enabled-spec paths end to end: one-shot MXC execution,
//! write isolation, reviewed toolchain availability, typed failures without a
//! bare fallback, timeout/cancel semantics and disabled-spec ConPTY behavior.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use qaqh_config_schema::policy::{NetworkPolicy, SandboxBackend, SandboxSpec};

use super::direct::{ExecOutput, direct_exec_sandboxed};
use super::mxc_support::{
    CODE_SANDBOX_POLICY_REJECTED, CODE_SANDBOX_TTY_UNSUPPORTED, CODE_SANDBOX_UNAVAILABLE,
};
use crate::process::tool_api::{
    CancellationToken, SandboxMode, ToolCallContext, ToolCallSource, ToolExecutionError,
};

const TEST_CALL: &str = "mxc-test";

fn system_cmd() -> String {
    std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string())
}

fn cmd_argv(script: &str) -> Vec<String> {
    vec![system_cmd(), "/C".to_string(), script.to_string()]
}

fn enabled_spec(ws: &Path) -> SandboxSpec {
    SandboxSpec::workspace_write(ws.to_path_buf())
}

/// Long-running command that needs no network (MXC denies network by default,
/// so ICMP-based sleeps would exit early inside the sandbox).
fn sleep_argv() -> Vec<String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    vec![
        format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-Command".to_string(),
        "Start-Sleep -Seconds 20".to_string(),
    ]
}

struct RunOptions {
    timeout_secs: u64,
    background_after_secs: Option<u64>,
    cancel: Option<Arc<AtomicBool>>,
    env: Option<Vec<(String, String)>>,
    max_output_chars: u32,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            timeout_secs: 60,
            background_after_secs: None,
            cancel: None,
            env: None,
            max_output_chars: 100_000,
        }
    }
}

fn run_mxc(
    ws: &Path,
    spec: &SandboxSpec,
    argv: &[String],
    options: RunOptions,
) -> Result<ExecOutput, ToolExecutionError> {
    let cwd = ws.to_string_lossy().into_owned();
    direct_exec_sandboxed(
        argv,
        options.env.as_deref(),
        Some(&cwd),
        options.max_output_chars,
        options.timeout_secs,
        options.background_after_secs,
        options.cancel,
        None,
        TEST_CALL,
        spec,
        "mxc-test-command",
    )
}

fn expect_ok(result: Result<ExecOutput, ToolExecutionError>) -> ExecOutput {
    match result {
        Ok(output) => output,
        Err(error) => panic!("expected MXC execution, got typed error: {error:?}"),
    }
}

fn expect_err(result: Result<ExecOutput, ToolExecutionError>) -> ToolExecutionError {
    match result {
        Ok(output) => panic!(
            "expected typed sandbox error, got completed output: status={} exit={:?} output={}",
            output.status, output.exit_code, output.output
        ),
        Err(error) => error,
    }
}

fn error_code(error: &ToolExecutionError) -> &str {
    match error {
        ToolExecutionError::Recoverable(tool) => tool.code.as_str(),
        ToolExecutionError::Fatal(_) => "tool_fatal",
    }
}

fn error_details(error: &ToolExecutionError) -> &serde_json::Value {
    match error {
        ToolExecutionError::Recoverable(tool) => {
            tool.details.as_ref().unwrap_or(&serde_json::Value::Null)
        }
        ToolExecutionError::Fatal(_) => &serde_json::Value::Null,
    }
}

fn handler_ctx(ws: &Path, sandbox_spec: SandboxSpec) -> ToolCallContext {
    ToolCallContext {
        call_id: TEST_CALL.to_string(),
        session_id: "mxc-session-test".to_string(),
        workspace_root: ws.to_path_buf(),
        permission_level: crate::process::permission::PermissionLevel::ReadOnly,
        sandbox: SandboxMode::Main,
        sandbox_spec,
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(60),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

#[test]
fn mxc_enabled_spec_allows_workspace_writes_and_denies_escape_and_protected_git() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let spec = enabled_spec(ws.path());

    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("echo mxc-echo-ok"),
        RunOptions::default(),
    ));
    assert_eq!(out.exit_code, Some(0), "output: {}", out.output);
    assert!(
        out.output.contains("mxc-echo-ok"),
        "echo output missing: {}",
        out.output
    );

    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("echo mxc-allowed>allowed.txt"),
        RunOptions::default(),
    ));
    assert_eq!(out.exit_code, Some(0), "output: {}", out.output);
    let allowed = ws.path().join("allowed.txt");
    assert!(allowed.is_file(), "authorized write did not land in workspace");
    let content = std::fs::read_to_string(&allowed).expect("read allowed.txt");
    assert!(content.contains("mxc-allowed"), "content: {content:?}");

    let target = outside.path().join("mxc_escape.txt");
    let script = format!("echo escaped>\"{}\"", target.display());
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv(&script),
        RunOptions::default(),
    ));
    assert!(
        !target.exists(),
        "unauthorized write escaped the MXC sandbox: {} (exit={:?}, output={})",
        target.display(),
        out.exit_code,
        out.output
    );
    assert_ne!(out.exit_code, Some(0), "denied redirect must not exit cleanly");

    // Top-level `.git` is a protected read-only child of the writable root.
    std::fs::create_dir_all(ws.path().join(".git")).expect("create .git dir");
    let git_probe = ws.path().join(".git").join("mxc_probe.txt");
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("echo gitwrite>.git\\mxc_probe.txt"),
        RunOptions::default(),
    ));
    assert!(
        !git_probe.exists(),
        "write into protected .git must be denied: {} (exit={:?}, output={})",
        git_probe.display(),
        out.exit_code,
        out.output
    );
}

#[test]
fn mxc_environment_layer_scrubs_host_identity_and_preserves_override_order() {
    use super::mxc_support::{MxcEnvLayers, MxcScratch, build_environment};
    use super::mxc_toolchain::resolve_from_host;

    let scratch = MxcScratch::create("envtest").expect("scratch");
    let scratch_path = scratch.path().to_path_buf();
    let minimal = vec![
        ("TEMP".to_string(), r"C:\host-temp-not-for-sandbox".to_string()),
        ("USERPROFILE".to_string(), r"C:\Users\host-user".to_string()),
        ("PATH".to_string(), r"C:\host-path-not-reviewed".to_string()),
        ("QAQH_TEST_BASE".to_string(), "minimal".to_string()),
    ];
    let overlay = vec![
        ("QAQH_TEST_BASE".to_string(), "overlay".to_string()),
        ("QAQH_TEST_OVERLAY_ONLY".to_string(), "overlay-only".to_string()),
    ];
    let caller = vec![
        ("QAQH_TEST_BASE".to_string(), "caller".to_string()),
        ("QAQH_TEST_CALLER_ONLY".to_string(), "caller-only".to_string()),
    ];
    let forced = vec![
        ("QAQH_TEST_BASE".to_string(), "forced".to_string()),
        ("PAGER".to_string(), "cat".to_string()),
    ];
    let toolchain = resolve_from_host();
    let env = build_environment(
        &scratch_path,
        &MxcEnvLayers {
            minimal: &minimal,
            overlay: &overlay,
            caller: &caller,
            forced: &forced,
        },
        &toolchain,
    )
    .expect("explicit environment");
    let temp = env.get("TEMP").expect("TEMP present");
    assert!(
        temp.starts_with(&scratch_path.to_string_lossy().into_owned()),
        "TEMP must point at per-execution scratch, got {temp}"
    );
    let profile = env.get("USERPROFILE").expect("USERPROFILE present");
    assert!(
        !profile.eq_ignore_ascii_case(r"C:\Users\host-user"),
        "host profile leaked into sandbox environment: {profile}"
    );
    let path = env.get("PATH").expect("PATH present");
    assert!(
        !path.contains("host-path-not-reviewed"),
        "unreviewed host PATH entry leaked: {path}"
    );
    assert!(
        path.to_ascii_lowercase().contains(r"system32"),
        "system dirs must remain on sandbox PATH: {path}"
    );
    // Last writer wins: forced > caller > overlay > (filtered) minimal.
    assert_eq!(env.get("QAQH_TEST_BASE"), Some("forced"));
    assert_eq!(env.get("QAQH_TEST_OVERLAY_ONLY"), Some("overlay-only"));
    assert_eq!(env.get("QAQH_TEST_CALLER_ONLY"), Some("caller-only"));
    assert_eq!(env.get("PAGER"), Some("cat"));
    assert!(!env.contains_key("QAQH_SANDBOX_EXEC"));
    scratch.cleanup(TEST_CALL);
}

#[test]
fn mxc_environment_rejects_forbidden_and_malformed_keys_fail_closed() {
    use super::mxc_support::{MxcEnvLayers, MxcScratch, build_environment};
    use super::mxc_toolchain::resolve_from_host;

    let toolchain = resolve_from_host();
    for (label, caller) in [
        ("NODE_OPTIONS", vec![("NODE_OPTIONS".to_string(), "--require evil.js".to_string())]),
        ("QAQH_SANDBOX_EXEC", vec![("QAQH_SANDBOX_EXEC".to_string(), "C:\\evil.exe".to_string())]),
        ("BASH_ENV", vec![("BASH_ENV".to_string(), "C:\\evil.sh".to_string())]),
        ("LD_PRELOAD", vec![("LD_PRELOAD".to_string(), "evil.dll".to_string())]),
        ("A=B", vec![("A=B".to_string(), "x".to_string())]),
    ] {
        let scratch = MxcScratch::create("envbad").expect("scratch");
        let empty: Vec<(String, String)> = Vec::new();
        let result = build_environment(
            scratch.path(),
            &MxcEnvLayers {
                minimal: &empty,
                overlay: &empty,
                caller: &caller,
                forced: &empty,
            },
            &toolchain,
        );
        let error = match result {
            Ok(_) => panic!("forbidden caller env {label} must be rejected"),
            Err(error) => error,
        };
        assert_eq!(
            error.code(),
            qaqh_sandbox::mxc::MxcErrorCode::EnvironmentInvalid,
            "unexpected code for {label}: {error}"
        );
        scratch.cleanup(TEST_CALL);
    }
}

#[test]
fn mxc_pwsh_node_cargo_git_run_with_reviewed_readonly_toolchain() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let spec = enabled_spec(ws.path());

    // PowerShell 7 through the reviewed MSIX/Program Files grants.
    let pwsh_argv = super::shell::Shell::PowerShell
        .derive_exec_args_with("Write-Output mxc-pwsh-toolchain-ok", None);
    let out = expect_ok(run_mxc(ws.path(), &spec, &pwsh_argv, RunOptions::default()));
    assert_eq!(out.exit_code, Some(0), "pwsh output: {}\nstderr: {}", out.output, out.stderr);
    assert!(
        out.output.contains("mxc-pwsh-toolchain-ok"),
        "pwsh output missing: {}",
        out.output
    );

    // Node.js resolved through the explicit sandbox PATH.
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("node -e console.log('mxc-node-toolchain-ok')"),
        RunOptions::default(),
    ));
    assert_eq!(out.exit_code, Some(0), "node output: {}\nstderr: {}", out.output, out.stderr);
    assert!(
        out.output.contains("mxc-node-toolchain-ok"),
        "node output missing: {}",
        out.output
    );

    // Cargo + Rustup proxies (read-only bin/toolchains/settings grants).
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("cargo --version && rustc --version"),
        RunOptions::default(),
    ));
    assert_eq!(out.exit_code, Some(0), "cargo output: {}\nstderr: {}", out.output, out.stderr);
    assert!(out.output.contains("cargo "), "cargo output missing: {}", out.output);
    assert!(out.output.contains("rustc "), "rustc output missing: {}", out.output);

    // Git via the reviewed Git install + `.gitconfig` file grant.
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("git --version"),
        RunOptions::default(),
    ));
    assert_eq!(out.exit_code, Some(0), "git output: {}\nstderr: {}", out.output, out.stderr);
    assert!(out.output.contains("git version"), "git output missing: {}", out.output);
}

#[test]
fn mxc_pwsh_captured_utf8_child_output_survives_oem_host() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let spec = enabled_spec(ws.path());
    let command = "$cmd = '[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Write-Output 中文内层输出'; $out = pwsh -NoProfile -NonInteractive -Command $cmd; \"R:[$out]\"";
    let argv = super::shell::Shell::PowerShell.derive_exec_args_with(command, None);
    let out = expect_ok(run_mxc(ws.path(), &spec, &argv, RunOptions::default()));
    assert_eq!(out.exit_code, Some(0), "pwsh output: {}\nstderr: {}", out.output, out.stderr);
    assert!(
        out.output.contains("R:[中文内层输出]"),
        "MXC pwsh UTF-8 child output was corrupted: {:?}",
        out.output
    );
}

#[test]
fn mxc_typed_failures_never_fall_back_to_bare_execution() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let marker = ws.path().join("must_not_exist.txt");
    let script = "echo bare>must_not_exist.txt";

    // Unsupported backend for Windows -> typed policy/unavailable error.
    let mut backend_spec = enabled_spec(ws.path());
    backend_spec.backend = SandboxBackend::LinuxBubblewrap;
    let error = expect_err(run_mxc(
        ws.path(),
        &backend_spec,
        &cmd_argv(script),
        RunOptions::default(),
    ));
    assert_eq!(error_code(&error), CODE_SANDBOX_POLICY_REJECTED, "error: {error:?}");
    assert_eq!(
        error_details(&error)["sandbox"]["code"],
        "unsupported_containment",
        "details: {:?}",
        error_details(&error)
    );
    let unavailable = expect_err(run_mxc(
        ws.path(),
        &{
            let mut spec = enabled_spec(ws.path());
            spec.backend = SandboxBackend::None;
            spec
        },
        &cmd_argv(script),
        RunOptions::default(),
    ));
    assert_eq!(error_code(&unavailable), CODE_SANDBOX_POLICY_REJECTED);
    assert!(!marker.exists(), "failed sandbox launch must not run bare");

    // Redirect/write-rollback is rejected by the MXC planner.
    let mut redirect_spec = enabled_spec(ws.path());
    redirect_spec.redirect = true;
    let error = expect_err(run_mxc(
        ws.path(),
        &redirect_spec,
        &cmd_argv(script),
        RunOptions::default(),
    ));
    assert_eq!(error_code(&error), CODE_SANDBOX_POLICY_REJECTED);
    assert_eq!(error_details(&error)["sandbox"]["code"], "policy_validation");
    assert!(!marker.exists(), "redirect rejection must not run bare");

    // Forbidden environment key from the caller -> typed environment error.
    let error = expect_err(run_mxc(
        ws.path(),
        &enabled_spec(ws.path()),
        &cmd_argv(script),
        RunOptions {
            env: Some(vec![("NODE_OPTIONS".to_string(), "--require evil.js".to_string())]),
            ..RunOptions::default()
        },
    ));
    assert_eq!(error_code(&error), CODE_SANDBOX_POLICY_REJECTED);
    assert_eq!(error_details(&error)["sandbox"]["code"], "environment_invalid");
    assert!(!marker.exists(), "environment rejection must not run bare");

    // Missing working directory -> typed error, never silently replaced.
    let missing = ws.path().join("no-such-dir");
    let error = expect_err(direct_exec_sandboxed(
        &cmd_argv(script),
        None,
        Some(&missing.to_string_lossy()),
        10_000,
        60,
        None,
        None,
        None,
        TEST_CALL,
        &enabled_spec(ws.path()),
        "mxc-test-command",
    ));
    assert_eq!(error_code(&error), CODE_SANDBOX_POLICY_REJECTED);
    assert!(error_details(&error)["sandbox"]["message"]
        .as_str()
        .is_some_and(|message| message.contains("working directory")));
    assert!(!marker.exists(), "missing cwd rejection must not run bare");
    let _ = CODE_SANDBOX_UNAVAILABLE;
}

#[test]
fn mxc_one_shot_timeout_and_cancel_are_reported_without_fake_exit_codes() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let spec = enabled_spec(ws.path());
    let sleeper = sleep_argv();

    let started = Instant::now();
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &sleeper,
        RunOptions {
            timeout_secs: 1,
            ..RunOptions::default()
        },
    ));
    assert!(out.timed_out, "MXC timeout must surface as timed_out: {}", out.output);
    assert!(!out.cancelled);
    assert_eq!(out.exit_code, None, "timed-out MXC run has no exit code");
    assert_eq!(out.status, "completed");
    assert!(out.process_id.is_none());
    assert!(
        started.elapsed() < Duration::from_secs(25),
        "timeout termination took too long: {:?}",
        started.elapsed()
    );

    let flag = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&flag);
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        signal.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &sleeper,
        RunOptions {
            timeout_secs: 60,
            cancel: Some(flag),
            ..RunOptions::default()
        },
    ));
    setter.join().expect("cancel signal thread");
    assert!(out.cancelled, "cancel flag must surface as cancelled: {}", out.output);
    assert!(!out.timed_out);
    assert_eq!(out.exit_code, None);
    assert_eq!(out.status, "cancelled");
    assert!(
        started.elapsed() < Duration::from_secs(25),
        "cancel termination took too long: {:?}",
        started.elapsed()
    );
}

#[test]
fn mxc_one_shot_decodes_streams_strips_ansi_and_truncates_model_output() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let spec = enabled_spec(ws.path());

    let script = "$esc=[char]27; Write-Output \"$esc[31mMXC-RED-TEXT$esc[0m\"; [Console]::Error.WriteLine('MXC-STDERR-TEXT')";
    let argv = super::shell::Shell::PowerShell.derive_exec_args_with(script, None);
    let out = expect_ok(run_mxc(ws.path(), &spec, &argv, RunOptions::default()));
    assert_eq!(out.exit_code, Some(0), "output: {}\nstderr: {}", out.output, out.stderr);
    assert!(out.stdout.contains("MXC-RED-TEXT"), "stdout: {:?}", out.stdout);
    assert!(!out.stdout.contains('\u{1b}'), "stdout kept ANSI: {:?}", out.stdout);
    assert!(out.stderr.contains("MXC-STDERR-TEXT"), "stderr: {:?}", out.stderr);
    assert!(out.output.contains("MXC-RED-TEXT"), "combined: {:?}", out.output);
    assert!(out.output.contains("MXC-STDERR-TEXT"), "combined: {:?}", out.output);
    assert!(!out.output.contains('\u{1b}'), "model output kept ANSI: {:?}", out.output);
    assert!(!out.truncated);

    let out = expect_ok(run_mxc(
        ws.path(),
        &spec,
        &cmd_argv("echo 0123456789abcdefghij"),
        RunOptions {
            max_output_chars: 8,
            ..RunOptions::default()
        },
    ));
    assert!(out.truncated, "long output must be truncated: {}", out.output);
    assert!(out.output.contains("TRUNCATED"), "truncation marker missing: {}", out.output);
    let _ = NetworkPolicy::Deny;
}

#[test]
fn exec_handler_enabled_spec_uses_mxc_and_typed_errors() {
    let ws = tempfile::tempdir().expect("workspace tempdir");
    let ctx = handler_ctx(ws.path(), enabled_spec(ws.path()));
    let r = super::run_exec_for_test(
        &ctx,
        serde_json::json!({
            "command": "Write-Output mxc-handler-ok",
            "shell": "pwsh",
            "cwd": ws.path(),
        }),
        None,
    );
    assert!(r.is_success(), "model text: {}", r.model_text());
    assert!(
        r.model_text().contains("mxc-handler-ok"),
        "model text: {}",
        r.model_text()
    );

    // Enabled spec + tty=true is rejected with a typed error before any ConPTY
    // or bare process could start.
    let marker = ws.path().join("pty_marker.txt");
    let ctx = handler_ctx(ws.path(), enabled_spec(ws.path()));
    let r = super::run_exec_for_test(
        &ctx,
        serde_json::json!({
            "command": "Set-Content -Path pty_marker.txt -Value pty",
            "shell": "pwsh",
            "tty": true,
            "cwd": ws.path(),
        }),
        None,
    );
    assert!(!r.is_success(), "enabled tty must fail: {}", r.model_text());
    assert!(
        r.payload
            .error
            .as_ref()
            .is_some_and(|error| error.code == CODE_SANDBOX_TTY_UNSUPPORTED),
        "error: {:?}, model text: {}",
        r.payload.error,
        r.model_text()
    );
    assert!(!marker.exists(), "rejected tty execution must not run the command");

    // Unsupported backend surfaces a typed handler error and runs nothing.
    let mut bad_spec = enabled_spec(ws.path());
    bad_spec.backend = SandboxBackend::LinuxBubblewrap;
    let ctx = handler_ctx(ws.path(), bad_spec);
    let r = super::run_exec_for_test(
        &ctx,
        serde_json::json!({
            "command": "Set-Content -Path nope_marker.txt -Value nope",
            "shell": "pwsh",
            "cwd": ws.path(),
        }),
        None,
    );
    assert!(!r.is_success(), "backend failure must fail: {}", r.model_text());
    assert!(
        r.payload
            .error
            .as_ref()
            .is_some_and(|error| error.code == CODE_SANDBOX_POLICY_REJECTED),
        "error: {:?}, model text: {}",
        r.payload.error,
        r.model_text()
    );
    assert!(!ws.path().join("nope_marker.txt").exists());
}

#[test]
fn mxc_sandbox_argv_maps_packaged_pwsh_to_reviewed_unpackaged_install() {
    use super::mxc_support::sandbox_argv;
    use super::mxc_toolchain::resolve_from_host;

    let toolchain = resolve_from_host();
    let Some(unpackaged) = toolchain.pwsh_program().map(|path| path.to_path_buf()) else {
        return;
    };
    let local = std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA");
    let packaged = format!(
        r"{local}\Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe"
    );
    let argv = vec![
        packaged,
        "-NoLogo".to_string(),
        "-Command".to_string(),
        "Write-Output x".to_string(),
    ];
    let mapped = sandbox_argv(&argv, &toolchain).expect("packaged pwsh is mapped");
    assert_eq!(
        mapped[0],
        unpackaged.to_string_lossy(),
        "packaged pwsh must map to the unpackaged Program Files install"
    );
    assert_eq!(&mapped[1..], &argv[1..]);

    let bare = vec!["pwsh".to_string(), "-v".to_string()];
    let mapped_bare = sandbox_argv(&bare, &toolchain).expect("bare pwsh is mapped");
    assert_eq!(mapped_bare[0], unpackaged.to_string_lossy());

    let already = vec![unpackaged.to_string_lossy().into_owned(), "-v".to_string()];
    assert_eq!(
        sandbox_argv(&already, &toolchain).expect("unpackaged pwsh stays unchanged"),
        already
    );

    let cmd = vec![system_cmd(), "/C".to_string(), "echo ok".to_string()];
    assert_eq!(
        sandbox_argv(&cmd, &toolchain).expect("non-pwsh argv stays unchanged"),
        cmd
    );
    assert!(sandbox_argv(&[], &toolchain).is_err(), "empty argv must be rejected");
}
