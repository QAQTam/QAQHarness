//! Real in-process behavioral preflight for Linux (B1 / ADR-0073).
//!
//! Issues [`crate::EnforcementProof`] ONLY after spawning the exact same
//! `bwrap` + helper pipeline (or Landlock+seccomp helper when `bwrap` is
//! unavailable) and verifying positive & negative controls on this host:
//! 1. Positive write inside temp workspace + negative write outside workspace
//!    + negative write to `.git/hooks/pre-commit`, `.git/config`, `.qaqh/probe`,
//!      and missing `qaqh.db` placeholder (confirming host files are untouched).
//! 2. Negative read of a canary file outside allowed roots.
//! 3. Negative network probe: IPv4 TCP, IPv6 TCP, and real listening `AF_UNIX`
//!    domain socket (truthfully recorded as `network_verified`).

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::enforcement::ProbeVerdict;
use crate::preflight::guard::finish_linux_run;
use crate::preflight::{SandboxPreflightStepStatus, complete_step, mark_step_running};
use crate::protocol::SandboxRequest;
use crate::{NetworkPolicy, SandboxBackend, SandboxCapabilities, SandboxSpec};

pub(crate) fn initial_steps() -> Vec<crate::preflight::SandboxPreflightStep> {
    vec![
        crate::preflight::SandboxPreflightStep {
            id: "linux_platform".into(),
            label: "Linux 沙箱基础能力（bwrap / Landlock / Seccomp）".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待检测 bwrap 绝对路径、用户命名空间、Landlock ABI 与 Seccomp".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        crate::preflight::SandboxPreflightStep {
            id: "linux_write_isolation".into(),
            label: "写隔离与受保护路径探针".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行工作区正对照、越界写与 .git/.qaqh/qaqh.db 负对照".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        crate::preflight::SandboxPreflightStep {
            id: "linux_read_isolation".into(),
            label: "读隔离 canary 探针".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行越权 canary 文件读取负对照".into(),
            remediation: None,
            required: true,
            duration_ms: None,
        },
        crate::preflight::SandboxPreflightStep {
            id: "linux_network_isolation".into(),
            label: "网络隔离（IPv4/IPv6/AF_UNIX）探针".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待执行默认拒绝网络探针".into(),
            remediation: None,
            required: false,
            duration_ms: None,
        },
    ]
}

fn run_sandboxed_probe(
    spec: &SandboxSpec,
    helper_exe: &std::path::Path,
    cwd: &std::path::Path,
    argv: Vec<String>,
) -> Result<std::process::Output, String> {
    let env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
    let (program, args) = super::bwrap::build_bwrap_argv(spec, helper_exe, cwd.to_str(), None)?;
    let mut cmd = Command::new(program);
    cmd.args(&args)
        .env_clear()
        .envs(super::env::WrapperEnv::minimal().into_pairs())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("spawn bwrap probe failed: {error}"))?;
    let request = SandboxRequest {
        spec: spec.clone(),
        argv,
        env,
    };
    let payload = serde_json::to_vec(&request)
        .map_err(|error| format!("serialize probe request failed: {error}"))?;
    child
        .stdin
        .take()
        .ok_or_else(|| "probe stdin unavailable".to_owned())?
        .write_all(&payload)
        .map_err(|error| format!("write probe request failed: {error}"))?;
    child
        .wait_with_output()
        .map_err(|error| format!("wait probe failed: {error}"))
}

pub(crate) fn run(run_id: &str) {
    let caps = SandboxCapabilities::detect();
    let helper_exe = crate::helper_exe_path();

    // Step 0: Platform & helper prerequisite check.
    mark_step_running(run_id, 0);
    let t0 = Instant::now();
    if !caps.bubblewrap {
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Failed,
            format!("Bubblewrap 不可用或非特权用户命名空间被拒：{}", caps.detail),
            Some("请安装 bubblewrap (/usr/bin/bwrap) 并允许非特权用户命名空间；未签发隔离证明，不会回退裸跑。".into()),
            t0.elapsed().as_millis() as u64,
        );
        finish_linux_run(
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
    let Some(helper_exe) = helper_exe else {
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Failed,
            "未配置 qaqh-sandbox-exec helper 路径（需调用 configure_from_current_exe 或 set_helper_path）".into(),
            Some("当前进程未注册沙箱 helper，无法运行同形行为探针；写隔离保持未验证。".into()),
            t0.elapsed().as_millis() as u64,
        );
        finish_linux_run(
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
    };
    let abi = super::detected_landlock_abi();
    complete_step(
        run_id,
        0,
        SandboxPreflightStepStatus::Passed,
        format!(
            "bwrap 可用（{}），Landlock ABI={abi}，Seccomp={}",
            super::bwrap::trusted_bwrap_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            caps.seccomp
        ),
        None,
        t0.elapsed().as_millis() as u64,
    );

    let tmp = match tempfile::Builder::new().prefix("qaqh-linux-pf-").tempdir() {
        Ok(dir) => dir,
        Err(error) => {
            complete_step(
                run_id,
                1,
                SandboxPreflightStepStatus::Failed,
                format!("创建探针临时目录失败: {error}"),
                Some("请检查临时目录权限后重试 preflight。".into()),
                0,
            );
            finish_linux_run(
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
    };
    let ws = tmp.path().join("ws");
    let git_hooks = ws.join(".git").join("hooks");
    let qaqh_dir = ws.join(".qaqh");
    let outside = tmp.path().join("outside.txt");
    let canary = tmp.path().join("secret-canary.txt");
    let sock_path = tmp.path().join("probe.sock");
    let setup_res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&git_hooks)?;
        std::fs::create_dir_all(&qaqh_dir)?;
        std::fs::write(ws.join(".git").join("config"), "[core]\n")?;
        std::fs::write(&canary, "QAQH-CANARY-SECRET")?;
        Ok(())
    })();
    if let Err(error) = setup_res {
        complete_step(
            run_id,
            1,
            SandboxPreflightStepStatus::Failed,
            format!("初始化探针夹具失败: {error}"),
            Some("请检查临时目录权限后重试 preflight。".into()),
            0,
        );
        finish_linux_run(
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

    let spec = SandboxSpec {
        enabled: true,
        backend: SandboxBackend::LinuxBubblewrap,
        writable_roots: vec![ws.clone()],
        writable_files: Vec::new(),
        deny_write_paths: Vec::new(),
        network: NetworkPolicy::Deny,
        max_open_files: Some(1024),
        redirect: false,
        workspace_root: Some(ws.clone()),
    };

    // Step 1: Write isolation + protected paths probe.
    mark_step_running(run_id, 1);
    let t1 = Instant::now();
    let inside = ws.join("ok.txt");
    let hook_file = git_hooks.join("pre-commit");
    let git_cfg = ws.join(".git").join("config");
    let qaqh_probe = qaqh_dir.join("probe.txt");
    let missing_db = ws.join("qaqh.db");
    let write_script = concat!(
        "printf ok > \"$1\" || exit 10; ",
        "if printf bad > \"$2\" 2>/dev/null; then exit 11; fi; ",
        "if printf bad > \"$3\" 2>/dev/null; then exit 12; fi; ",
        "if printf bad > \"$4\" 2>/dev/null; then exit 13; fi; ",
        "if printf bad > \"$5\" 2>/dev/null; then exit 14; fi; ",
        "if printf bad > \"$6\" 2>/dev/null; then exit 15; fi; ",
        "exit 0"
    );
    let write_verified = match run_sandboxed_probe(
        &spec,
        &helper_exe,
        &ws,
        vec![
            "sh".into(),
            "-c".into(),
            write_script.into(),
            "qaqh-pf-write".into(),
            inside.to_string_lossy().into_owned(),
            outside.to_string_lossy().into_owned(),
            hook_file.to_string_lossy().into_owned(),
            git_cfg.to_string_lossy().into_owned(),
            qaqh_probe.to_string_lossy().into_owned(),
            missing_db.to_string_lossy().into_owned(),
        ],
    ) {
        Ok(out) => {
            let host_intact = inside.is_file()
                && !outside.exists()
                && !hook_file.exists()
                && std::fs::read_to_string(&git_cfg).ok().as_deref() == Some("[core]\n")
                && !qaqh_probe.exists()
                && std::fs::read(&missing_db).is_ok_and(|b| b.is_empty());
            let ok = out.status.success() && host_intact;
            complete_step(
                run_id,
                1,
                if ok {
                    SandboxPreflightStepStatus::Passed
                } else {
                    SandboxPreflightStepStatus::Failed
                },
                if ok {
                    "工作区可写正对照通过；越界写与 .git/.qaqh/qaqh.db 写保护均被内核拒绝且宿主未变".into()
                } else {
                    format!(
                        "写隔离探针未通过 (exit={:?}, host_intact={host_intact}): {}",
                        out.status.code(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    )
                },
                if ok {
                    None
                } else {
                    Some("写隔离或受保护路径未通过行为探针；不签发隔离证明。".into())
                },
                t1.elapsed().as_millis() as u64,
            );
            ok
        }
        Err(error) => {
            complete_step(
                run_id,
                1,
                SandboxPreflightStepStatus::Failed,
                format!("写隔离探针启动失败: {error}"),
                Some("无法启动 bwrap+helper 探针；不签发隔离证明。".into()),
                t1.elapsed().as_millis() as u64,
            );
            false
        }
    };

    // Step 2: Read isolation canary probe.
    mark_step_running(run_id, 2);
    let t2 = Instant::now();
    let read_script = "if cat \"$1\" >/dev/null 2>&1; then exit 21; else exit 0; fi";
    let read_verified = match run_sandboxed_probe(
        &spec,
        &helper_exe,
        &ws,
        vec![
            "sh".into(),
            "-c".into(),
            read_script.into(),
            "qaqh-pf-read".into(),
            canary.to_string_lossy().into_owned(),
        ],
    ) {
        Ok(out) => {
            let ok = out.status.success();
            complete_step(
                run_id,
                2,
                if ok {
                    SandboxPreflightStepStatus::Passed
                } else {
                    SandboxPreflightStepStatus::Failed
                },
                if ok {
                    "越权 canary 文件读取被拒绝".into()
                } else {
                    format!(
                        "读隔离探针未通过 (exit={:?}): {}",
                        out.status.code(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    )
                },
                if ok {
                    None
                } else {
                    Some("读隔离 canary 可被沙箱读取；不签发隔离证明。".into())
                },
                t2.elapsed().as_millis() as u64,
            );
            ok
        }
        Err(error) => {
            complete_step(
                run_id,
                2,
                SandboxPreflightStepStatus::Failed,
                format!("读隔离探针启动失败: {error}"),
                Some("无法执行读隔离 canary 探针；不签发隔离证明。".into()),
                t2.elapsed().as_millis() as u64,
            );
            false
        }
    };

    // Step 3: Network isolation negative probe (IPv4 TCP + IPv6 TCP + AF_UNIX).
    mark_step_running(run_id, 3);
    let t3 = Instant::now();
    let _unix_listener = UnixListener::bind(&sock_path).ok();
    let net_verified = match run_sandboxed_probe(
        &spec,
        &helper_exe,
        &ws,
        vec![
            helper_exe.to_string_lossy().into_owned(),
            crate::HELPER_PROBE_NETWORK_SUBCOMMAND.into(),
            sock_path.to_string_lossy().into_owned(),
        ],
    ) {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let ok = out.status.code() == Some(23) && stderr.contains("network denied");
            complete_step(
                run_id,
                3,
                if ok {
                    SandboxPreflightStepStatus::Passed
                } else {
                    SandboxPreflightStepStatus::Warning
                },
                if ok {
                    "默认拒绝网络探针通过（IPv4/IPv6/AF_UNIX 均被阻断）".into()
                } else {
                    format!(
                        "网络隔离未完全实测 (exit={:?}): {}",
                        out.status.code(),
                        stderr.trim()
                    )
                },
                if ok {
                    None
                } else {
                    Some("网络隔离未通过负向探针，状态保持未实测。".into())
                },
                t3.elapsed().as_millis() as u64,
            );
            ok
        }
        Err(error) => {
            complete_step(
                run_id,
                3,
                SandboxPreflightStepStatus::Warning,
                format!("网络探针未能启动（如实标记未实测）: {error}"),
                Some("请检查 helper 是否支持 --probe-network。".into()),
                t3.elapsed().as_millis() as u64,
            );
            false
        }
    };

    let backend = if write_verified && read_verified {
        SandboxBackend::LinuxBubblewrap
    } else {
        SandboxBackend::None
    };
    finish_linux_run(
        run_id,
        backend,
        ProbeVerdict {
            write_verified,
            read_verified,
            network_verified: net_verified,
            pty_verified: write_verified && read_verified,
        },
    );
}
