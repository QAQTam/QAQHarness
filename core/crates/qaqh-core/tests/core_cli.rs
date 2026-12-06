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