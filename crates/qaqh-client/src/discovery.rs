//! Daemon 进程托管:数据根目录解析、可执行文件定位、脱离 shell 的 daemon
//! 拉起与进程级共享 Tokio runtime。
//!
//! V3 的端点发现(`daemon.endpoint` 校验)由 [`crate::v3::endpoint`] 承担;
//! 本模块只剩这些与传输无关的进程面。V2 的 `daemon.json` 读写随栈退役。

use std::path::{Path, PathBuf};
use std::fs::OpenOptions;

/// 探测 `daemon.lock` 的 OS 咨询锁持有者是否存在(`data_root/daemon.lock`,
/// 与 daemon 的 `acquire_single_instance` 同一路径、同一把锁)。
///
/// - 文件不存在(`NotFound`) = 无 daemon(连锁文件都没建):返回 `false`,**不 create**,
///   避免与正在启动的 daemon 制造空文件竞态噪音;
/// - 其它打开失败(如权限错误/Windows 共享冲突)= 无法证明锁空闲:按 Fail-Closed
///   保守返回 `true`,阻止误删 `daemon.endpoint`;
/// - `try_lock` 成功 = 文件在但无人持有:旧 daemon 已死(进程死亡时内核自动
///   释放 flock/LockFileEx),探测即放,句柄随即 drop;
/// - `try_lock` 失败(`WouldBlock`)= 活 daemon 持有锁。
///
/// 这是判活的**权威口径**:锁文件里的 pid 文本只是诊断记录,不参与判定。
/// 竞态说明:本探测返回 `false` 后调用方才会拉起 daemon,自身流程内探测与
/// daemon 加锁无重叠;唯一窗口是「另一个 daemon 正在 open→try_lock 之间」,
/// 该窗口内探测的锁可能抢先——即便如此,flock 互斥保证最终仍只有一个 daemon
/// 存活并发布端点,自愈流程照常收口。
pub fn daemon_lock_held(data_root: &Path) -> bool {
    let path = data_root.join("daemon.lock");
    match OpenOptions::new().write(true).open(&path) {
        Ok(file) => file.try_lock().is_err(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// qaqh data directory(config, sessions, plans)。纯 std 复刻自
/// `qaqh_types::platform::data_dir`(v4.8 去 qaqh-types 依赖):
/// - `QAQH_DATA_DIR` 覆盖(测试 harness 与多实例 shell);
/// - Windows: `%USERPROFILE%\.qaqh`;
/// - Unix: `$XDG_CONFIG_HOME/qaqh` 或 `$HOME/.config/qaqh`。
///
/// daemon 经同一函数解析数据根,客户端与 daemon 必然同根。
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

/// PATH 查找(纯 std 复刻自 `qaqh_types::platform::find_on_path`):
/// 绝对路径按文件存在性直判;裸名按 PATH 顺序找首个存在的候选
/// (Windows 无扩展名时补 exe/cmd/bat/com)。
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

/// Resolve the daemon executable.
/// Candidate order (first hit wins):
///   1. `QAQH_BACKEND_ROOT/target/debug/qaqh-daemon` — dev layout (explicit
///      env opt-in)
///   2. `<exe_dir>/resources/qaqh-daemon` — packaged layout (installer keeps
///      the daemon inside the shell's resources dir; mirrors Electron sidecar)
///   3. `<exe_dir>/qaqh-daemon` — side-by-side layout
///   4. bare name (PATH lookup) — only with `QAQH_DAEMON_ALLOW_PATH=1`
/// 审计 M5(2026-10-01):候选序**不含当前工作目录**——在含
/// `target/debug/qaqh-daemon` 的目录里启动客户端(如克隆的恶意仓库)时,
/// 旧序会拉起被投放的伪装 daemon 并交出 token。PATH 裸名兜底同理收窄为
/// 显式 opt-in。找不到任何候选时返回错误,绝不静默退回裸名。
pub fn daemon_executable() -> Result<PathBuf, String> {
    let exe = if cfg!(windows) {
        "qaqh-daemon.exe"
    } else {
        "qaqh-daemon"
    };

    if let Some(root) = std::env::var("QAQH_BACKEND_ROOT")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        let p = PathBuf::from(root).join("target").join("debug").join(exe);
        if p.exists() {
            return Ok(p);
        }
    }

    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        for base in [dir.join("resources"), dir.clone()] {
            let p = base.join(exe);
            if p.exists() {
                return Ok(p);
            }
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

    Err(
        "qaqh-daemon executable not found: install it next to the client (or in its \
         resources/ directory), set QAQH_BACKEND_ROOT for the dev layout, or set \
         QAQH_DAEMON_ALLOW_PATH=1 to allow a PATH lookup"
            .to_string(),
    )
}

/// 以「脱离当前 shell」的方式拉起 daemon 进程。**daemon 的唯一 spawn 出口**。
/// **为什么必须脱离**(BUG-2026-09-15-04):daemon 与 shell 同进程组、同会话时,
/// 终端一收尾(关窗、Ctrl+C 打到前台组、父进程被 SIGTERM)daemon 会被一并收走,
/// 来不及清理端点文件,下一个 shell 就可能被陈旧记录卡住。设计上 daemon 本就
/// 该跨 shell 复用(`daemon.lock` 单实例锁)。
/// Unix 用 `process_group(0)` 让 daemon 自成一个进程组(pgid = 自身 pid)——终端
/// 关闭时的 SIGHUP 只发给**前台进程组**,故此一步即足以保命;std 自带,无需引
/// libc。Windows 仍用 `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`。
/// D1-2 层 1 反证用进程级探测熔断：首次探测失败后恒走直接 spawn，
/// 避免容器/无 user D-Bus 环境反复无效 spawn。
#[cfg(target_os = "linux")]
static SYSTEMD_USER_UNAVAILABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// D1-2 层 1（ADR-0051）：探测用户态 `systemd --user` 与 `systemd-run`
/// 可用性。不能仅查 `--version`——容器/无 user D-Bus 环境也会返回 0；
/// 校验 user manager 可达（`systemctl --user is-system-running` 非连接报错），
/// 并以进程级缓存记录首次失败熔断。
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
        // 命令本身不存在/无法执行：无 systemd 用户态。
        SYSTEMD_USER_UNAVAILABLE.store(true, Ordering::Relaxed);
        return false;
    };
    // is-system-running 的退出码语义：0 running / 1 degraded / 失联非 0。
    // 连接失败时 stderr 含 "Failed to connect"——那是不可用；degraded 也算
    // 可用（manager 活着，能接管瞬态 service）。
    let stderr = String::from_utf8_lossy(&output.stderr);
    let available = !stderr.contains("Failed to connect") && !stderr.contains("not booted with");
    if !available {
        SYSTEMD_USER_UNAVAILABLE.store(true, Ordering::Relaxed);
    }
    available
}

/// D1-2 层 1：收集需显式透传给瞬态 service 的调用方环境变量。systemd --user
/// 瞬态 service 继承的是 user manager 激活环境而非调用方 shell 环境，必须
/// 显式 `--setenv`：QAQH_DATA_DIR（权威覆盖）+ 全部 `QAQH_*` + PATH（含
/// fnm 等用户态工具链，防 mcp/node ENOENT）+ 代理与日志变量 + 模型 provider 凭据白名单。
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
        // 模型 provider 凭据与端点覆盖（固定白名单，不扫无关变量）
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

/// D1-2 层 1（纯函数，反证核心）：构造 daemon 瞬态 user service 拉起命令。
/// 语义冻结（ADR-0051 §2.1）：
/// - **非 `--scope`**：瞬态 service 启动即返回，生命周期与前端彻底解耦
///   （关 GPUI 窗口不再连坐 daemon，兑现宪法 #5「断联不杀进程」）；
/// - `--property=OOMPolicy=continue`：本 unit 内 OOM 不停整个 service；
/// - `--property=KillMode=process`：停止单元只杀主进程，不连坐进程组；
/// - `--collect`：daemon 不依赖 scope 归因，正常退出自动卸除 unit；
/// - unit 名 = `qaqh-daemon-<root8>-<nonce8>`（root8 = data_root 规范化
///   路径哈希前 8 hex；nonce8 = uuid 片段）。
/// 返回 `None` = 环境不可用（探测失败），调用方走直接 spawn 回退。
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

/// 纯 argv 构造器（反证核心，不依赖真 systemd）。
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
        format!("--unit=qaqh-daemon-{root8}-{nonce8}"),
        "--property=OOMPolicy=continue".to_string(),
        "--property=KillMode=process".to_string(),
        "--collect".to_string(),
    ];
    for (key, value) in passthrough_env {
        argv.push(format!("--setenv={key}={value}"));
    }
    argv.push("--".to_string());
    argv.push(executable.display().to_string());
    argv.push("run".to_string());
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
    // D1-2 层 1（ADR-0051）：Linux 且 systemd 用户态可用时，daemon 以瞬态
    // user service 拉起（启动即返回、生命周期与前端解耦、OOMPolicy=continue
    // + KillMode=process 防连坐）。`systemd-run --user`（无 --scope）提交完
    // unit 即返回退出码，非零/spawn 失败均记 warn 并回退直接 spawn。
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
        .arg("run")
        .env("QAQH_DATA_DIR", data_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    configure_detached(&mut command);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    // Keep the daemon detached while reaping it when it exits. Dropping Child
    // without wait leaves a zombie under a long-lived desktop client; the
    // stale lock then appears alive and prevents the next daemon launch.
    std::thread::Builder::new()
        .name("qaqh-daemon-reaper".into())
        .spawn(move || {
            if let Err(error) = child.wait() {
                log::warn!("daemon wait failed: {error}");
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// 让 `command` 拉起的子进程脱离调用方的进程组。抽出来是为了可测——这是
/// 「daemon 会不会随 shell 一起死」的唯一开关。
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

/// 进程级共享 Tokio runtime 的句柄(本 crate 全部客户端共用;宿主 shell 无自驱
/// runtime 时借它 `block_on`)。消费方:`qaqh-gpui` 桥、`qaqh-acp` 等。
pub fn runtime_handle() -> tokio::runtime::Handle {
    runtime().handle().clone()
}

/// Global tokio runtime shared by all clients in this process.
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("qaqh-client")
            .build()
            .expect("failed to build qaqh-client runtime")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BUG-2026-09-15-04:daemon 必须**自成进程组**,否则终端收尾时会被连同
    /// shell 的前台进程组一起收走。限定 Linux:读 `/proc/<pid>/stat` 的 pgrp 字段。
    /// 破坏验证:去掉 `configure_detached` 里的 `process_group(0)` → 本测试红。
    #[cfg(target_os = "linux")]
    #[test]
    fn detached_spawn_lands_in_its_own_process_group() {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        configure_detached(&mut command);
        let mut child = command.spawn().expect("spawn sleep");
        let pid = child.id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read stat");
        // `pid (comm) state ppid pgrp session ...`;comm 可能含空格与括号,
        // 故从 `) ` 之后开始数:state / ppid / pgrp。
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

    /// 连锁文件都没有 = 无 daemon,探针不 create、直接判无。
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

    /// 文件在但无人持有(崩溃残留)→ try_lock 即得 → 判无;句柄即放。
    #[test]
    fn lock_probe_reports_vacant_for_an_unlocked_file() {
        let root = temp_root("unlocked");
        std::fs::write(root.join("daemon.lock"), "424242\n").expect("写残留锁文件");
        assert!(!daemon_lock_held(&root), "无人持有 = 已死残留");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 活锁持有者(本测试进程自己充当)→ WouldBlock → 判有。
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

    /// 非 NotFound 的打开失败必须 Fail-Closed（返回 true，阻止误删端点）。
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

    /// D1-2 层 1 反证（spec §7.1）：systemd 瞬态 service 拉起命令必须含
    /// `--user`/`--quiet`/确定性 unit 名/`OOMPolicy=continue`/`KillMode=process`
    /// /`--setenv=QAQH_DATA_DIR=*`/`--setenv=PATH=*` 且**不含** `--scope`
    /// （scope 生命周期跟随调用方 = 要消除的耦合）；探测不可用 → None →
    /// 调用方直 spawn 回退。红证明：拆掉 systemd-run 分支 → 退化为直 spawn。
    #[test]
    fn linux_daemon_launch_escapes_parent_cgroup_when_systemd_available() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("qaqh-daemon");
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
            "--unit=qaqh-daemon-",
            "--property=OOMPolicy=continue",
            "--property=KillMode=process",
            "--setenv=QAQH_DATA_DIR=",
            "--setenv=PATH=",
            "--setenv=QAQH_CHANNEL=",
        ] {
            assert!(text.contains(required), "缺 {required}: {argv:?}");
        }
        assert!(!text.contains("--scope"), "严禁 --scope（生命周期耦合）: {argv:?}");
        assert_eq!(argv.last().unwrap(), "run");
        let unit = argv.iter().find(|arg| arg.starts_with("--unit=qaqh-daemon-")).unwrap();
        assert!(unit.ends_with("-abc123XY"), "确定性 unit 名含 nonce: {unit}");
        // 探测不可用 → None → 调用方回退直 spawn；本机 systemd 可用 → Some。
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

    /// passthrough 透传面：QAQH_DATA_DIR 权威覆盖恒在场，且调用方全部
    /// `QAQH_*` 与代理/PATH 变量显式透传（user manager 不继承 shell 环境）。
    #[test]
    fn collect_daemon_passthrough_env_covers_data_dir_and_qaqh_vars() {
        // SAFETY: 测试进程内单次设置；本模块测试间无并发改写同键。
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
