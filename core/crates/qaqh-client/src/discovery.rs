
use std::path::{Path, PathBuf};
use std::fs::OpenOptions;

pub fn daemon_lock_held(data_root: &Path) -> bool {
    let path = data_root.join("daemon.lock");
    match OpenOptions::new().write(true).open(&path) {
        Ok(file) => file.try_lock().is_err(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("QAQH_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        home_dir().join(".qaqh")
    } else {
        std::env::var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home_dir().join(".config"))
            .join("qaqh")
    }
}

fn home_dir() -> PathBuf {
    if cfg!(windows) {
        std::env::var("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
    } else {
        std::env::var("HOME").map(PathBuf::from).unwrap_or_default()
    }
}

fn find_on_path(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let base = Path::new(command);
    let candidates: Vec<PathBuf> = if cfg!(windows) && path.extension().is_none() {
        ["exe", "cmd", "bat", "com"]
            .into_iter()
            .map(|extension| base.with_extension(extension))
            .collect()
    } else {
        vec![base.to_path_buf()]
    };
    std::env::split_paths(&path_var).find_map(|dir| {
        candidates
            .iter()
            .map(|candidate| dir.join(candidate))
            .find(|candidate| candidate.is_file())
    })
}

pub fn daemon_executable() -> Result<PathBuf, String> {
    let exe = if cfg!(windows) { "qaqh.exe" } else { "qaqh" };
    let mut searched: Vec<PathBuf> = Vec::new();

    if let Some(root) = std::env::var("QAQH_BACKEND_ROOT")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        for profile in ["debug", "release"] {
            let candidate = PathBuf::from(&root).join("target").join(profile).join(exe);
            if candidate.exists() {
                return Ok(candidate);
            }
            searched.push(candidate);
        }
    }

    let current_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));

    if let Some(dir) = current_dir.as_ref() {
        for base in [dir.join("resources"), dir.clone()] {
            let candidate = base.join(exe);
            if candidate.exists() {
                return Ok(candidate);
            }
            searched.push(candidate);
        }
        for candidate in monorepo_candidates(dir, exe) {
            if candidate.exists() {
                return Ok(candidate);
            }
            searched.push(candidate);
        }
    }

    let path_lookup_allowed = std::env::var("QAQH_DAEMON_ALLOW_PATH")
        .map(|value| matches!(value.trim(), "1" | "true" | "yes"))
        .unwrap_or(false);
    if path_lookup_allowed {
        return match find_on_path(exe) {
            Some(found) => Ok(found),
            None => Err(format!(
                "QAQH_DAEMON_ALLOW_PATH=1 is set but '{exe}' was not found on PATH"
            )),
        };
    }

    let hits = searched
        .iter()
        .take(6)
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join("\n  ");
    Err(format!(
        "qaqh core executable not found: `{exe}` must sit next to the client (or in its \
         resources/ directory) for an installed layout, or under \
         <repo>/core/target/{{debug,release}}/ for the monorepo dev layout; \
         set QAQH_BACKEND_ROOT to override, or QAQH_DAEMON_ALLOW_PATH=1 to allow a PATH lookup.\n\
         searched:\n  {hits}"
    ))
}

fn monorepo_candidates(client_dir: &Path, exe: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for ancestor in client_dir.ancestors().take(5) {
        for profile in ["debug", "release"] {
            out.push(ancestor.join("core").join("target").join(profile).join(exe));
        }
    }
    out
}

#[cfg(target_os = "linux")]
static SYSTEMD_USER_UNAVAILABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn systemd_user_run_available() -> bool {
    use std::sync::atomic::Ordering;
    if SYSTEMD_USER_UNAVAILABLE.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(output) = std::process::Command::new("systemctl")
        .arg("--user")
        .arg("is-system-running")
        .output()
    else {

        SYSTEMD_USER_UNAVAILABLE.store(true, Ordering::Relaxed);
        return false;
    };

    let stderr = String::from_utf8_lossy(&output.stderr);
    let available = !stderr.contains("Failed to connect") && !stderr.contains("not booted with");
    if !available {
        SYSTEMD_USER_UNAVAILABLE.store(true, Ordering::Relaxed);
    }
    available
}

#[cfg(target_os = "linux")]
fn collect_daemon_passthrough_env(data_root: &Path) -> Vec<(String, String)> {
    let passthrough_keys = [
        "PATH",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "RUST_LOG",
        "RUST_BACKTRACE",

        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "DEEPSEEK_API_KEY",
        "OPENROUTER_API_KEY",
        "XAI_API_KEY",
        "GROQ_API_KEY",
        "MOONSHOT_API_KEY",
        "GATEWAY_API_KEY",
        "OPENAI_BASE_URL",
        "ANTHROPIC_BASE_URL",
    ];
    let mut out = Vec::new();
    out.push(("QAQH_DATA_DIR".to_string(), data_root.display().to_string()));
    for (key, value) in std::env::vars_os() {
        let Ok(key) = key.into_string() else {
            continue;
        };
        let Ok(value) = value.into_string() else {
            continue;
        };
        if key.starts_with("QAQH_") && key != "QAQH_DATA_DIR" {
            out.push((key, value));
        }
    }
    for key in passthrough_keys {
        if let Ok(value) = std::env::var(key) {
            out.push((key.to_string(), value));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn build_daemon_systemd_run_command(
    executable: &Path,
    data_root: &Path,
    nonce: &str,
    passthrough_env: &[(String, String)],
) -> Option<Vec<String>> {
    if !systemd_user_run_available() {
        return None;
    }
    Some(daemon_systemd_run_argv(executable, data_root, nonce, passthrough_env))
}

#[cfg(target_os = "linux")]
fn daemon_systemd_run_argv(
    executable: &Path,
    data_root: &Path,
    nonce: &str,
    passthrough_env: &[(String, String)],
) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let canonical = std::fs::canonicalize(data_root).unwrap_or_else(|_| data_root.to_path_buf());
    let root8 = format!(
        "{:08x}",
        Sha256::digest(canonical.display().to_string().as_bytes())[0..4]
            .iter()
            .fold(0u32, |acc, byte| (acc << 8) | *byte as u32)
    );
    let nonce8: String = nonce.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let mut argv = vec![
        "systemd-run".to_string(),
        "--user".to_string(),
        "--quiet".to_string(),
        format!("--unit=qaqh-core-{root8}-{nonce8}"),
        "--property=OOMPolicy=continue".to_string(),
        "--property=KillMode=process".to_string(),
        "--collect".to_string(),
    ];
    for (key, value) in passthrough_env {
        argv.push(format!("--setenv={key}={value}"));
    }
    argv.push("--".to_string());
    argv.push(executable.display().to_string());
    argv.push("serve".to_string());
    argv
}

#[cfg(target_os = "linux")]
fn try_launch_transient_service(argv: &[String]) -> Result<(), String> {
    let Some((program, args)) = argv.split_first() else {
        return Err("empty systemd-run command".to_string());
    };
    let output = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        Err(format!("exited with {}", output.status))
    } else {
        Err(format!("exited with {}: {detail}", output.status))
    }
}

pub(crate) fn spawn_daemon_process(
    executable: &std::path::Path,
    data_root: &std::path::Path,
) -> Result<(), String> {
    log::info!("[qaqh-client] spawning daemon: {}", executable.display());

    #[cfg(target_os = "linux")]
    if let Some(argv) = build_daemon_systemd_run_command(
        executable,
        data_root,
        &uuid::Uuid::new_v4().simple().to_string(),
        &collect_daemon_passthrough_env(data_root),
    ) {
        log::info!(
            "[qaqh-client] launching daemon as transient user service: {}",
            argv.first().unwrap_or(&String::new())
        );
        match try_launch_transient_service(&argv) {
            Ok(()) => return Ok(()),
            Err(error) => {
                log::warn!(
                    "[qaqh-client] systemd-run daemon launch failed ({error}); falling back to direct spawn"
                );
            }
        }
    }
    let mut command = std::process::Command::new(executable);
    command
        .arg("serve")
        .env("QAQH_DATA_DIR", data_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    configure_detached(&mut command);
    let mut child = command.spawn().map_err(|error| error.to_string())?;

    std::thread::Builder::new()
        .name("qaqh-core-reaper".into())
        .spawn(move || {
            if let Err(error) = child.wait() {
                log::warn!("daemon wait failed: {error}");
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn configure_detached(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

pub fn runtime_handle() -> tokio::runtime::Handle {
    runtime().handle().clone()
}

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .thread_keep_alive(std::time::Duration::from_secs(15))
            .enable_all()
            .thread_name("qaqh-client")
            .build()
            .expect("failed to build qaqh-client runtime")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_runtime_builder_enforces_bounded_workers() {
        assert!(
            runtime().metrics().num_workers() <= 2,
            "qaqh-client runtime must not exceed 2 worker threads"
        );
        assert_eq!(runtime().metrics().num_workers(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detached_spawn_lands_in_its_own_process_group() {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        configure_detached(&mut command);
        let mut child = command.spawn().expect("spawn sleep");
        let pid = child.id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read stat");

        let pgrp: u32 = stat
            .rsplit_once(") ")
            .expect("comm 以 `) ` 收尾")
            .1
            .split_whitespace()
            .nth(2)
            .expect("pgrp 字段")
            .parse()
            .expect("pgrp 是数字");
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(pgrp, pid, "daemon 必须自成一个进程组(pgid == 自身 pid)");
    }

    fn temp_root(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qaqh-client-lock-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("建临时目录");
        path
    }

    #[test]
    fn monorepo_candidates_cover_core_target_profiles() {
        let client_dir = Path::new("D:/repo/desktop/target/release");
        let candidates = monorepo_candidates(client_dir, "qaqh.exe");
        assert!(
            candidates
                .iter()
                .any(|path| path.ends_with("core/target/debug/qaqh.exe")),
            "dev layout must probe core/target/debug: {candidates:?}"
        );
        assert!(
            candidates
                .iter()
                .any(|path| path.ends_with("core/target/release/qaqh.exe")),
            "dev layout must probe core/target/release: {candidates:?}"
        );
    }

    #[test]
    fn lock_probe_reports_vacant_when_file_is_absent() {
        let root = temp_root("absent");
        assert!(!daemon_lock_held(&root));
        assert!(
            !root.join("daemon.lock").exists(),
            "探针不得顺手 create 锁文件"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lock_probe_reports_vacant_for_an_unlocked_file() {
        let root = temp_root("unlocked");
        std::fs::write(root.join("daemon.lock"), "424242\n").expect("写残留锁文件");
        assert!(!daemon_lock_held(&root), "无人持有 = 已死残留");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lock_probe_reports_held_while_a_live_holder_exists() {
        let root = temp_root("held");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("daemon.lock"))
            .expect("开锁文件");
        file.try_lock().expect("测试进程取得锁");
        assert!(daemon_lock_held(&root), "活持有者在 → 判有");
        drop(file);
        assert!(!daemon_lock_held(&root), "释放后 → 判无");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lock_probe_fails_closed_when_lock_path_cannot_be_opened_for_non_missing_reason() {
        let root = temp_root("dir-as-lock");
        std::fs::create_dir(root.join("daemon.lock")).expect("建同名目录模拟非 NotFound 失败");
        assert!(
            daemon_lock_held(&root),
            "非 NotFound 打开错误必须保守判为持有（Fail-Closed）"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod discovery_oom_guard_tests {
    use super::*;

    #[test]
    fn linux_daemon_launch_escapes_parent_cgroup_when_systemd_available() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("qaqh");
        let passthrough = vec![
            ("QAQH_DATA_DIR".to_string(), dir.path().display().to_string()),
            ("QAQH_CHANNEL".to_string(), "test".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("RUST_LOG".to_string(), "info".to_string()),
        ];
        let argv = daemon_systemd_run_argv(&exe, dir.path(), "abc123XY", &passthrough);
        let text = argv.join("\u{1f}");
        for required in [
            "systemd-run",
            "--user",
            "--quiet",
            "--unit=qaqh-core-",
            "--property=OOMPolicy=continue",
            "--property=KillMode=process",
            "--setenv=QAQH_DATA_DIR=",
            "--setenv=PATH=",
            "--setenv=QAQH_CHANNEL=",
        ] {
            assert!(text.contains(required), "缺 {required}: {argv:?}");
        }
        assert!(!text.contains("--scope"), "严禁 --scope（生命周期耦合）: {argv:?}");
        assert_eq!(argv.last().unwrap(), "serve");
        let unit = argv.iter().find(|arg| arg.starts_with("--unit=qaqh-core-")).unwrap();
        assert!(unit.ends_with("-abc123XY"), "确定性 unit 名含 nonce: {unit}");

        let built = build_daemon_systemd_run_command(
            &exe,
            dir.path(),
            "abc123XY",
            &passthrough,
        );
        if systemd_user_run_available() {
            assert!(
                built.is_some(),
                "systemd 用户态可用的实机必须产出瞬态 service 命令"
            );
        } else {
            assert!(built.is_none(), "探测不可用必须返回 None 走回退");
        }
    }

    #[test]
    fn collect_daemon_passthrough_env_covers_data_dir_and_qaqh_vars() {

        unsafe {
            std::env::set_var("QAQH_TEST_PASSTHROUGH_MARKER", "1");
            std::env::set_var("OPENAI_API_KEY", "sk-test-passthrough");
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let collected = collect_daemon_passthrough_env(dir.path());
        assert!(collected.iter().any(|(k, _)| k == "QAQH_DATA_DIR"));
        assert!(
            collected.iter().any(|(k, _)| k == "QAQH_TEST_PASSTHROUGH_MARKER"),
            "调用方 QAQH_* 必须显式透传"
        );
        assert!(
            collected.iter().any(|(k, _)| k == "OPENAI_API_KEY"),
            "模型 provider 凭据白名单必须透传"
        );
        assert!(collected.iter().any(|(k, _)| k == "PATH"), "PATH 必须透传（防 mcp/node ENOENT）");
        assert!(
            collected.iter().all(|(k, _)| k != "HOME"),
            "不扫无关变量（固定白名单）"
        );
    }

    #[test]
    fn systemd_run_nonzero_exit_triggers_fallback_error() {
        let argv = vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo unit conflict >&2; exit 1".to_string(),
        ];
        let err = try_launch_transient_service(&argv).unwrap_err();
        assert!(err.contains("unit conflict"), "非零退出必须保留 stderr 供 warn 回退: {err}");
    }
}
