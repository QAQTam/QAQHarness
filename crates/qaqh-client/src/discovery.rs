//! Daemon 进程托管:数据根目录解析、可执行文件定位、脱离 shell 的 daemon
//! 拉起与进程级共享 Tokio runtime。
//!
//! V3 的端点发现(`daemon.endpoint` 校验)由 [`crate::v3::endpoint`] 承担;
//! 本模块只剩这些与传输无关的进程面。V2 的 `daemon.json` 读写随栈退役。

use std::path::{Path, PathBuf};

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
pub(crate) fn spawn_daemon_process(
    executable: &std::path::Path,
    data_root: &std::path::Path,
) -> Result<(), String> {
    log::info!("[qaqh-client] spawning daemon: {}", executable.display());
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
}
