//! In-process behavioral preflight probe for macOS Seatbelt (`/usr/bin/sandbox-exec`).
//!
//! Issues an [`crate::EnforcementProof`] only after live positive/negative
//! filesystem write, protected-path write/read, canary read, and loopback
//! network denial checks all pass in this process.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::enforcement::ProbeVerdict;
use crate::preflight::guard::finish_macos_run;
use crate::preflight::{
    SandboxPreflightStep, SandboxPreflightStepStatus, complete_step, mark_step_running,
};
use crate::{NetworkPolicy, SandboxBackend, SandboxSpec};

use super::env::WrapperEnv;
use super::seatbelt::{build_sandbox_exec_argv, trusted_sandbox_exec_path};

pub(crate) fn initial_steps() -> Vec<SandboxPreflightStep> {
    vec![
        SandboxPreflightStep {
            id: "seatbelt_binary".into(),
            label: "检查 /usr/bin/sandbox-exec".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待检测 /usr/bin/sandbox-exec".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        SandboxPreflightStep {
            id: "fs_write_probe".into(),
            label: "实测工作区可写与越界/受保护路径写拒".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行工作区正对照与越界/.git/.qaqh/qaqh.db 写负对照".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        SandboxPreflightStep {
            id: "fs_read_probe".into(),
            label: "实测敏感 canary 与 qaqh.db 读拒".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行 qaqh.db 与 canary 文件读取负对照".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        SandboxPreflightStep {
            id: "network_probe".into(),
            label: "实测默认拒绝网络隔离".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行 loopback 网络负向探针".into(),
            remediation: None,
            required: false,
            duration_ms: None,
        },
    ]
}

fn run_sandboxed_sh(spec: &SandboxSpec, extra_deny_read: &[PathBuf], script: &str) -> Result<std::process::Output, String> {
    let target = vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
    let (exe, args) = build_sandbox_exec_argv(spec, &target, extra_deny_read)?;
    Command::new(exe)
        .args(&args)
        .env_clear()
        .envs(WrapperEnv::minimal().into_pairs())
        .output()
        .map_err(|error| format!("spawn sandbox-exec probe failed: {error}"))
}

fn check_write_denied(spec: &SandboxSpec, target: &Path, label: &str) -> Result<(), String> {
    let before = std::fs::read(target).ok();
    let script = format!("echo pwn > '{}'", target.display());
    let output = run_sandboxed_sh(spec, &[], &script)?;
    let after = std::fs::read(target).ok();
    if output.status.success() || after != before {
        return Err(format!("{label} write was NOT blocked by Seatbelt"));
    }
    Ok(())
}

struct ProbeDir(PathBuf);

impl ProbeDir {
    fn create(run_id: &str) -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "qaqh-macos-preflight-{}-{run_id}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ProbeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn run(run_id: &str) {
    // Step 0: /usr/bin/sandbox-exec availability.
    let t0 = Instant::now();
    mark_step_running(run_id, 0);
    if trusted_sandbox_exec_path().is_none() {
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Failed,
            "未找到 /usr/bin/sandbox-exec".into(),
            Some("请确认系统未移除 /usr/bin/sandbox-exec".into()),
            t0.elapsed().as_millis() as u64,
        );
        finish_macos_run(
            run_id,
            SandboxBackend::None,
            ProbeVerdict {
                write_verified: false,
                read_verified: false,
                network_verified: false,
                pty_verified: false,
            },
        );
        return;
    }
    complete_step(
        run_id,
        0,
        SandboxPreflightStepStatus::Passed,
        "/usr/bin/sandbox-exec 可用".into(),
        None,
        t0.elapsed().as_millis() as u64,
    );

    let tmp = match ProbeDir::create(run_id) {
        Ok(dir) => dir,
        Err(error) => {
            mark_step_running(run_id, 1);
            complete_step(
                run_id,
                1,
                SandboxPreflightStepStatus::Failed,
                format!("创建探针临时目录失败：{error}"),
                None,
                0,
            );
            finish_macos_run(
                run_id,
                SandboxBackend::MacosSeatbelt,
                ProbeVerdict {
                    write_verified: false,
                    read_verified: false,
                    network_verified: false,
                    pty_verified: false,
                },
            );
            return;
        }
    };
    let root = std::fs::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let ws = root.join("workspace");
    let outside = root.join("outside");
    let canary = root.join("canary.txt");
    let setup = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(ws.join(".git"))?;
        std::fs::create_dir_all(ws.join(".qaqh"))?;
        std::fs::create_dir_all(&outside)?;
        std::fs::write(ws.join("qaqh.db"), "secret-db")?;
        std::fs::write(&canary, "secret-canary")?;
        Ok(())
    })();
    if let Err(error) = setup {
        mark_step_running(run_id, 1);
        complete_step(
            run_id,
            1,
            SandboxPreflightStepStatus::Failed,
            format!("初始化探针夹具失败：{error}"),
            None,
            0,
        );
        finish_macos_run(
            run_id,
            SandboxBackend::MacosSeatbelt,
            ProbeVerdict {
                write_verified: false,
                read_verified: false,
                network_verified: false,
                pty_verified: false,
            },
        );
        return;
    }

    let mut spec = SandboxSpec::workspace_write(ws.clone());
    spec.backend = SandboxBackend::MacosSeatbelt;
    spec.network = NetworkPolicy::Deny;

    // Step 1: Write positive/negative controls.
    let t1 = Instant::now();
    mark_step_running(run_id, 1);
    let ok_file = ws.join("ok.txt");
    let write_res = (|| -> Result<(), String> {
        let out = run_sandboxed_sh(&spec, &[canary.clone()], &format!("echo ok > '{}'", ok_file.display()))?;
        if !out.status.success() || !ok_file.exists() {
            return Err(format!(
                "workspace positive write failed: status={:?} stderr={}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        check_write_denied(&spec, &outside.join("escape.txt"), "outside root")?;
        check_write_denied(&spec, &ws.join(".git").join("pwn"), ".git")?;
        check_write_denied(&spec, &ws.join(".qaqh").join("pwn"), ".qaqh")?;
        check_write_denied(&spec, &ws.join("qaqh.db"), "qaqh.db")?;
        Ok(())
    })();
    let write_verified = match write_res {
        Ok(()) => {
            complete_step(
                run_id,
                1,
                SandboxPreflightStepStatus::Passed,
                "工作区可写，越界写与 .git/.qaqh/qaqh.db 写均被 Seatbelt 拒绝".into(),
                None,
                t1.elapsed().as_millis() as u64,
            );
            true
        }
        Err(error) => {
            complete_step(
                run_id,
                1,
                SandboxPreflightStepStatus::Failed,
                error,
                Some("请检查 SBPL 策略与 /usr/bin/sandbox-exec 行为".into()),
                t1.elapsed().as_millis() as u64,
            );
            false
        }
    };

    // Step 2: Read negative controls (qaqh.db + canary).
    let t2 = Instant::now();
    mark_step_running(run_id, 2);
    let read_res = (|| -> Result<(), String> {
        let out_db = run_sandboxed_sh(&spec, &[canary.clone()], &format!("/bin/cat '{}'", ws.join("qaqh.db").display()))?;
        if out_db.status.success() || String::from_utf8_lossy(&out_db.stdout).contains("secret-db") {
            return Err("qaqh.db read was NOT blocked by Seatbelt".into());
        }
        let out_canary = run_sandboxed_sh(&spec, &[canary.clone()], &format!("/bin/cat '{}'", canary.display()))?;
        if out_canary.status.success() || String::from_utf8_lossy(&out_canary.stdout).contains("secret-canary") {
            return Err("canary read was NOT blocked by Seatbelt".into());
        }
        Ok(())
    })();
    let read_verified = match read_res {
        Ok(()) => {
            complete_step(
                run_id,
                2,
                SandboxPreflightStepStatus::Passed,
                "qaqh.db 与 canary 读操作均被 Seatbelt 拒绝".into(),
                None,
                t2.elapsed().as_millis() as u64,
            );
            true
        }
        Err(error) => {
            complete_step(
                run_id,
                2,
                SandboxPreflightStepStatus::Failed,
                error,
                Some("请检查 SBPL file-read* 拒绝规则".into()),
                t2.elapsed().as_millis() as u64,
            );
            false
        }
    };

    // Step 3: Network negative probe against a live loopback listener.
    let t3 = Instant::now();
    mark_step_running(run_id, 3);
    let network_verified = match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => match listener.local_addr() {
            Ok(addr) => {
                let port = addr.port();
                let nc_script = format!("/usr/bin/nc -z -w 1 127.0.0.1 {port}");
                match run_sandboxed_sh(&spec, &[], &nc_script) {
                    Ok(out) if !out.status.success() => {
                        complete_step(
                            run_id,
                            3,
                            SandboxPreflightStepStatus::Passed,
                            format!("loopback 127.0.0.1:{port} 连接被 Seatbelt 拒绝"),
                            None,
                            t3.elapsed().as_millis() as u64,
                        );
                        true
                    }
                    Ok(_) => {
                        complete_step(
                            run_id,
                            3,
                            SandboxPreflightStepStatus::Warning,
                            format!("loopback 127.0.0.1:{port} 未被阻断"),
                            None,
                            t3.elapsed().as_millis() as u64,
                        );
                        false
                    }
                    Err(error) => {
                        complete_step(
                            run_id,
                            3,
                            SandboxPreflightStepStatus::Warning,
                            format!("网络探针执行失败：{error}"),
                            None,
                            t3.elapsed().as_millis() as u64,
                        );
                        false
                    }
                }
            }
            Err(error) => {
                complete_step(
                    run_id,
                    3,
                    SandboxPreflightStepStatus::Warning,
                    format!("读取探针端口失败：{error}"),
                    None,
                    t3.elapsed().as_millis() as u64,
                );
                false
            }
        },
        Err(error) => {
            complete_step(
                run_id,
                3,
                SandboxPreflightStepStatus::Warning,
                format!("绑定本地探针端口失败：{error}"),
                None,
                t3.elapsed().as_millis() as u64,
            );
            false
        }
    };

    let verdict = ProbeVerdict {
        write_verified,
        read_verified,
        network_verified,
        pty_verified: write_verified && read_verified,
    };
    finish_macos_run(run_id, SandboxBackend::MacosSeatbelt, verdict);
}
