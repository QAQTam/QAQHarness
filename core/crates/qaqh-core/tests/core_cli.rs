use std::path::{Path, PathBuf};
use std::process::Command;

fn core_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qaqh"))
}

fn sandbox_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qaqh-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("sandbox dir");
    dir
}

fn copy_core(into: &Path) -> PathBuf {
    let name = if cfg!(windows) { "qaqh.exe" } else { "qaqh" };
    let target = into.join(name);
    std::fs::copy(core_binary(), &target).expect("copy core binary");
    target
}

#[test]
fn version_flag_reports_unified_version() {
    let output = Command::new(core_binary())
        .arg("--version")
        .output()
        .expect("run qaqh --version");
    assert!(output.status.success(), "exit={:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!("qaqh {}", env!("CARGO_PKG_VERSION"));
    assert_eq!(stdout.trim(), expected);
}

#[test]
fn desktop_launch_fails_closed_without_sibling_binary() {
    let dir = sandbox_dir("desktop-missing");
    let binary = copy_core(&dir);
    let output = Command::new(&binary)
        .arg("--desktop")
        .output()
        .expect("run qaqh --desktop");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "--desktop must fail closed when the desktop binary is missing"
    );
    assert!(
        stderr.contains("qaqh-gpui"),
        "error must name the missing binary: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_launch_detaches_when_sibling_binary_exists() {
    let dir = sandbox_dir("desktop-present");
    let binary = copy_core(&dir);
    let sibling_name = if cfg!(windows) {
        "qaqh-gpui.exe"
    } else {
        "qaqh-gpui"
    };
    std::fs::copy(core_binary(), dir.join(sibling_name)).expect("stage fake desktop binary");
    let started = std::time::Instant::now();
    let output = Command::new(&binary)
        .arg("--desktop")
        .arg("--version")
        .output()
        .expect("run qaqh --desktop");
    assert!(
        output.status.success(),
        "desktop launch must succeed when the sibling exists: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "detached launch must return immediately"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oneshot_run_fails_closed_without_a_configured_provider() {
    let dir = sandbox_dir("oneshot");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let output = Command::new(core_binary())
        .arg("run")
        .arg("hello")
        .arg("--json")
        .env("QAQH_DATA_DIR", &data)
        .env("QAQH_ALLOW_TEST_DATA_ROOT", "1")
        .env("QAQH_CHANNEL", "dev")
        .output()
        .expect("run qaqh run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "a turn without a provider must exit non-zero (stdout={}, stderr={stderr})",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !stderr.trim().is_empty(),
        "fail-closed runs must explain themselves on stderr"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_subcommand_exits_with_usage_error() {
    let output = Command::new(core_binary())
        .arg("definitely-not-a-command")
        .output()
        .expect("run qaqh");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown command"), "stderr={stderr}");
}

#[test]
fn tui_launch_fails_closed_without_sibling_binary() {
    let dir = sandbox_dir("tui-missing");
    let binary = copy_core(&dir);
    let output = Command::new(&binary)
        .env_remove("QAQH_TUI_DIR")
        .output()
        .expect("run qaqh");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "bare qaqh must fail closed when sibling qaqh-tui is missing"
    );
    assert!(
        stderr.contains("qaqh-tui"),
        "error must name the missing binary: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn tui_launch_execs_sibling_binary_and_forwards_args() {
    use std::os::unix::fs::PermissionsExt;

    let dir = sandbox_dir("tui-present");
    let binary = copy_core(&dir);
    let tui_bin = dir.join("qaqh-tui");
    std::fs::write(&tui_bin, "#!/bin/sh\nprintf 'tui:%s\\n' \"$*\"\nexit 7\n")
        .expect("write fake qaqh-tui");
    std::fs::set_permissions(&tui_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake qaqh-tui");

    let output = Command::new(&binary)
        .args(["resume", "--no-spawn"])
        .output()
        .expect("run qaqh resume --no-spawn");
    assert_eq!(
        output.status.code(),
        Some(7),
        "exit code must pass through from qaqh-tui, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "tui:resume --no-spawn"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oneshot_run_rejects_invalid_and_conflicting_flags_with_exit_2() {
    for args in [
        vec!["run", "hi", "--session", "SES-1", "--ephemeral"],
        vec!["run", "hi", "--tool-mode", "ptc", "--tools", "read"],
        vec!["run", "hi", "--timeout", "0"],
        vec!["run", "hi", "--permission", "invalid"],
        vec!["run", "hi", "--format", "xml"],
    ] {
        let output = Command::new(core_binary())
            .args(&args)
            .output()
            .expect("run qaqh run");
        assert_eq!(
            output.status.code(),
            Some(2),
            "args={args:?} must fail with exit 2, stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn oneshot_run_reads_prompt_from_stdin_and_rejects_empty_stdin() {
    use std::io::Write;
    use std::process::Stdio;

    let mut empty_child = Command::new(core_binary())
        .args(["run", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn qaqh run - (empty)");
    empty_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"   \n")
        .expect("write whitespace");
    let empty_out = empty_child.wait_with_output().expect("wait empty stdin");
    assert_eq!(
        empty_out.status.code(),
        Some(2),
        "empty stdin must exit 2, stderr={}",
        String::from_utf8_lossy(&empty_out.stderr)
    );

    let dir = sandbox_dir("oneshot-stdin");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data dir");

    let mut child = Command::new(core_binary())
        .args([
            "run",
            "-",
            "--format",
            "jsonl",
            "--permission",
            "workspace-write",
            "--tool-mode",
            "ptc",
            "--timeout",
            "30",
            "--ephemeral",
        ])
        .env("QAQH_DATA_DIR", &data)
        .env("QAQH_ALLOW_TEST_DATA_ROOT", "1")
        .env("QAQH_CHANNEL", "dev")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn qaqh run -");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello from stdin\n")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait qaqh run -");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "valid stdin prompt must pass CLI parsing and reach runtime fail-closed check, stderr={stderr}"
    );
    assert!(
        !stderr.contains("usage:"),
        "must not fail with CLI usage error: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_list_and_schema_expose_formal_tools_as_json() {
    let list_out = Command::new(core_binary())
        .args(["tool", "list", "--json"])
        .output()
        .expect("run qaqh tool list --json");
    assert!(
        list_out.status.success(),
        "tool list failed: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let entries: serde_json::Value =
        serde_json::from_slice(&list_out.stdout).expect("valid JSON list");
    let names: Vec<&str> = entries
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
        .collect();
    assert!(names.contains(&"read"), "names={names:?}");
    assert!(names.contains(&"write"), "names={names:?}");
    assert!(names.contains(&"grep"), "names={names:?}");

    let schema_out = Command::new(core_binary())
        .args(["tool", "schema", "read"])
        .output()
        .expect("run qaqh tool schema read");
    assert!(schema_out.status.success());
    let schema: serde_json::Value =
        serde_json::from_slice(&schema_out.stdout).expect("valid JSON schema");
    assert_eq!(schema["name"], "read");
    assert!(schema["parameters"].is_object());

    let missing_out = Command::new(core_binary())
        .args(["tool", "schema", "no_such_tool"])
        .output()
        .expect("run qaqh tool schema unknown");
    assert_eq!(missing_out.status.code(), Some(2));
}

#[test]
fn tool_call_reads_file_and_enforces_permission_boundaries() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = sandbox_dir("tool-call");
    let ws = dir.join("ws");
    let data = dir.join("data");
    std::fs::create_dir_all(&ws).expect("ws dir");
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::write(ws.join("hello.txt"), "hello from qaqh tool\n").expect("seed file");

    let read_out = Command::new(core_binary())
        .args([
            "tool",
            "call",
            "read",
            r#"{"path":"hello.txt"}"#,
            "--cwd",
            ws.to_str().unwrap(),
            "--json",
        ])
        .env("QAQH_DATA_DIR", &data)
        .env("QAQH_ALLOW_TEST_DATA_ROOT", "1")
        .output()
        .expect("run qaqh tool call read");
    assert!(
        read_out.status.success(),
        "read failed: stdout={} stderr={}",
        String::from_utf8_lossy(&read_out.stdout),
        String::from_utf8_lossy(&read_out.stderr)
    );
    let read_json: serde_json::Value =
        serde_json::from_slice(&read_out.stdout).expect("valid json");
    assert_eq!(read_json["ok"], true);
    assert!(
        read_json["content"]
            .as_str()
            .unwrap_or("")
            .contains("hello from qaqh tool"),
        "read_json={read_json}"
    );

    let denied_out = Command::new(core_binary())
        .args([
            "tool",
            "call",
            "write",
            r#"{"path":"blocked.txt","content":"nope"}"#,
            "--cwd",
            ws.to_str().unwrap(),
            "--json",
        ])
        .env("QAQH_DATA_DIR", &data)
        .env("QAQH_ALLOW_TEST_DATA_ROOT", "1")
        .output()
        .expect("run qaqh tool call write (read-only)");
    assert_eq!(
        denied_out.status.code(),
        Some(3),
        "write under default read-only must fail closed with exit 3, stderr={}",
        String::from_utf8_lossy(&denied_out.stderr)
    );
    assert!(
        !ws.join("blocked.txt").exists(),
        "blocked write must not create file"
    );

    let mut write_child = Command::new(core_binary())
        .args([
            "tool",
            "call",
            "write",
            "-",
            "--cwd",
            ws.to_str().unwrap(),
            "--permission",
            "workspace-write",
            "--json",
        ])
        .env("QAQH_DATA_DIR", &data)
        .env("QAQH_ALLOW_TEST_DATA_ROOT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn qaqh tool call write -");
    write_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(br#"{"path":"created.txt","content":"written via stdin"}"#)
        .expect("write json stdin");
    let write_out = write_child.wait_with_output().expect("wait write");
    assert!(
        write_out.status.success(),
        "workspace-write must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&write_out.stdout),
        String::from_utf8_lossy(&write_out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("created.txt")).expect("read created.txt"),
        "written via stdin"
    );
    let _ = std::fs::remove_dir_all(&dir);
}