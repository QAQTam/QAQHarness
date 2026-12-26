//! Windows preflight: static MXC preconditions plus a real, in-process,
//! production-shaped behavioral probe that is the ONLY source of
//! [`crate::EnforcementProof`].
//!
//! Probe workspace layout (under the host TEMP directory, removed on drop):
//! ```text
//! <base>/ws/                  read-write root (also cwd)
//! <base>/ws/.git/config       existing top-level protected read-only file
//! <base>/ws/seed.txt          authorized read positive control
//! <base>/scratch/             extra writable root; TEMP/HOME/APPDATA point here
//! <base>/outside/canary.txt   pre-existing file outside all grants
//! %USERPROFILE%/.qaqh-mxc-preflight-canary-<id>.txt  read-isolation canary
//! ```
//! Every behavioral run goes through the same `MxcRunRequest` ->
//! `mxc::policy::prepare` generator as production execution. Steps 2-4 live in
//! `filesystem.rs` / `network.rs`; shared fixtures live in `support.rs`.

mod filesystem;
mod network;
mod support;

use std::time::Instant;

use crate::SandboxBackend;
use crate::enforcement::ProbeVerdict;
use crate::preflight::guard::finish_mxc_run;
use crate::preflight::{
    SandboxPreflightStep, SandboxPreflightStepStatus, complete_step, mark_step_running,
};

use super::env::SandboxEnvironment;
use super::error::classify_warnings;
use super::policy;
use super::request::MxcRunRequest;

use network::NetworkVerdict;
use support::{
    PROBE_TIMEOUT, ProbeContext, ProbeDirs, elapsed_ms, fail_step, path_text, probe_spec,
    system_tool,
};

pub(crate) const MXC_PLATFORM_REMEDIATION: &str =
    "ProcessContainer 需要受支持的 Windows 11 26H2（build >= 26300.9550）与 PSEC；不可用时不签发隔离证明，不会因缺少证明而自动放行，也不会回退裸跑；普通批准仍须进入 MXC 沙箱（后端不可用则失败），只有显式提升权限并获逐条批准才在沙箱外运行。";

pub(crate) fn initial_steps() -> Vec<SandboxPreflightStep> {
    let step = |id: &str, label: &str, detail: &str, required: bool| SandboxPreflightStep {
        id: id.to_string(),
        label: label.to_string(),
        status: SandboxPreflightStepStatus::Pending,
        detail: detail.to_string(),
        remediation: None,
        required,
        duration_ms: None,
    };
    vec![
        step(
            "mxc_platform",
            "MXC ProcessContainer 平台与后端预检（advisory）",
            "等待检查 platform_support / available_backends 是否报告 processcontainer(base-container)",
            true,
        ),
        step(
            "mxc_policy_shape",
            "MXC 生产同形策略生成与静态前置 probe",
            "等待生成生产同形策略并执行 probe(Some(template))；probe 仅作前置，不是证明",
            true,
        ),
        step(
            "mxc_write_isolation",
            "MXC 行为探针：授权写入正对照与越界/受保护路径写入拒绝",
            "等待真实 ProcessContainer 运行：授权目录写成功；越界写、.git 写、qaqh.db 创建、.qaqh 占位写被拒且宿主未变",
            true,
        ),
        step(
            "mxc_read_isolation",
            "MXC 行为探针：授权读取正对照与越权 canary 读取拒绝",
            "等待真实 ProcessContainer 运行：授权文件与 .git 可读；未授权用户目录 canary 不可读",
            true,
        ),
        step(
            "mxc_network_isolation",
            "MXC 行为探针：默认拒绝宿主 loopback 网络",
            "等待真实 ProcessContainer 连接宿主自起的 127.0.0.1 一次性监听；无法建立负向测试时如实记为 NotVerified",
            true,
        ),
        step(
            "win_layered_iso_psec",
            "双层隔离探针：Windows 11 26H2 智能体账户 × PSEC 原生 ConPTY（可选增强）",
            "等待检测 IsolationSession 可用性并实测 Variant C ConPTY(100x30) + Low IL + .git/断网",
            false,
        ),
    ]
}

pub(crate) fn run(run_id: &str) {
    // ---- step 0: advisory platform/backend gate ---------------------------
    mark_step_running(run_id, 0);
    let t0 = Instant::now();
    let host = policy::host_report();
    let platform_ok = host.is_supported
        && host.process_container_backend_available
        && host
            .available_methods
            .iter()
            .any(|method| method.eq_ignore_ascii_case("processcontainer"));
    if !platform_ok {
        fail_step(
            run_id,
            0,
            t0,
            format!(
                "MXC ProcessContainer 平台预检未通过（advisory）: is_supported={} processcontainer_available={} methods={:?} tier={:?} reason={:?}",
                host.is_supported,
                host.process_container_backend_available,
                host.available_methods,
                host.process_container_tier,
                host.reason
            ),
            MXC_PLATFORM_REMEDIATION,
        );
        return;
    }
    complete_step(
        run_id,
        0,
        SandboxPreflightStepStatus::Passed,
        format!(
            "MXC 平台前置通过（advisory，不是证明）: methods={:?} tier={:?}",
            host.available_methods, host.process_container_tier
        ),
        None,
        elapsed_ms(t0),
    );

    // ---- step 1: production-shaped policy + static probe -------------------
    mark_step_running(run_id, 1);
    let t1 = Instant::now();
    let dirs = match ProbeDirs::create() {
        Ok(dirs) => dirs,
        Err(error) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("创建行为探针临时目录/canary 失败: {error}"),
                "请检查系统 TEMP 与用户目录的读写权限及剩余磁盘空间。",
            );
            return;
        }
    };
    let env = match SandboxEnvironment::windows_default(&dirs.scratch) {
        Ok(env) => env,
        Err(error) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("构造显式沙箱环境失败: {}", error.summary()),
                "请检查 SystemRoot 与 TEMP 环境；沙箱环境必须显式构造，不能继承调用方环境。",
            );
            return;
        }
    };
    let cmd = match system_tool("cmd.exe") {
        Ok(path) => path,
        Err(reason) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("行为探针无法定位 cmd.exe: {reason}"),
                "请确认 %SystemRoot%\\System32\\cmd.exe 存在；缺少系统命令时无法执行行为自检。",
            );
            return;
        }
    };
    let cmd_text = match path_text(&cmd) {
        Ok(text) => text,
        Err(error) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("cmd.exe 路径不是有效 Unicode: {}", error.summary()),
                "请检查 SystemRoot 路径。",
            );
            return;
        }
    };
    let base_request = MxcRunRequest::new(
        probe_spec(&dirs),
        Vec::new(),
        dirs.ws.clone(),
        env.clone(),
    )
    .with_scratch(dirs.scratch.clone())
    .with_timeout(PROBE_TIMEOUT);
    let mut template = base_request.clone();
    template.argv = vec![
        cmd_text.clone(),
        "/d".into(),
        "/c".into(),
        "exit".into(),
        "0".into(),
    ];
    let prepared = match policy::prepare(template) {
        Ok(prepared) => prepared,
        Err(error) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("生产同形策略生成失败: {}", error.summary()),
                "策略路径/保护形态校验未通过；修复策略输入前不会启动任何进程。",
            );
            return;
        }
    };
    let static_probe = match prepared.static_probe() {
        Ok(probe) => probe,
        Err(error) => {
            fail_step(
                run_id,
                1,
                t1,
                format!("MXC 静态 probe 调用失败: {}", error.summary()),
                "请检查本机 MXC ProcessContainer 能力。",
            );
            return;
        }
    };
    let (probe_security, _) = classify_warnings(&static_probe.warnings);
    let unmet = static_probe.unmet_requirements();
    if !unmet.is_empty() || !probe_security.is_empty() {
        fail_step(
            run_id,
            1,
            t1,
            format!(
                "MXC 静态前置未满足: [{}]; error={:?}; warnings={:?}",
                unmet.join(", "),
                static_probe.error,
                static_probe.warnings
            ),
            "本机 ProcessContainer 不满足生产策略（deniedPaths 等）的能力要求；不会进入行为探针或签发证明。",
        );
        return;
    }
    complete_step(
        run_id,
        1,
        SandboxPreflightStepStatus::Passed,
        format!(
            "生产同形策略已生成并经 probe(tier={:?}, deny_paths={}) 前置；probe 仅作准入，不是证明",
            static_probe.tier, static_probe.base_container_supports_deny_paths
        ),
        None,
        elapsed_ms(t1),
    );

    // ---- steps 2 & 3: filesystem behavioral probes -------------------------
    let ctx = ProbeContext {
        dirs: &dirs,
        cmd: &cmd,
        base_request: &base_request,
    };
    if !filesystem::probe_write(run_id, &ctx) {
        return;
    }
    if !filesystem::probe_read(run_id, &ctx) {
        return;
    }

    // ---- step 4: default-deny loopback network ----------------------------
    mark_step_running(run_id, 4);
    let t4 = Instant::now();
    let (network_verified, detail, remediation) = match network::probe_network(&base_request) {
        NetworkVerdict::Verified(detail) => (true, detail, None),
        NetworkVerdict::NotVerified(reason) => (
            false,
            format!("网络维度 NotVerified: {reason}（未实测，证明如实记录 network_isolation_enforced=false）"),
            Some("无法建立有效的 loopback 负向测试；网络隔离保持“未实测”。修复环境后请重新自检。".to_owned()),
        ),
        NetworkVerdict::Broken(detail) => {
            fail_step(
                run_id,
                4,
                t4,
                format!("MXC 网络隔离行为探针失败: {detail}"),
                "默认拒绝策略下仍能访问宿主 loopback；隔离被破坏，证明不会签发。",
            );
            return;
        }
        NetworkVerdict::LaunchError(error) => {
            fail_step(
                run_id,
                4,
                t4,
                format!("MXC 网络探针真实启动失败（证明不签发）: {}", error.summary()),
                "MXC 后端启动失败；请修复系统 ProcessContainer 后重新自检。",
            );
            return;
        }
    };
    complete_step(
        run_id,
        4,
        if network_verified {
            SandboxPreflightStepStatus::Passed
        } else {
            SandboxPreflightStepStatus::Warning
        },
        detail,
        remediation,
        elapsed_ms(t4),
    );

    // ---- step 5 (optional): Windows 11 26H2+ layered IsolationSession × PSEC ----
    mark_step_running(run_id, 5);
    let t5 = Instant::now();
    let (effective_backend, pty_verified) = match crate::helper_exe_path() {
        Some(helper) if crate::win_iso::is_available() => {
            match crate::win_iso::probe_layered_conpty_psec(&helper) {
                Ok(summary) => {
                    complete_step(
                        run_id,
                        5,
                        SandboxPreflightStepStatus::Passed,
                        summary,
                        None,
                        elapsed_ms(t5),
                    );
                    (SandboxBackend::WindowsLayeredIsolationPsec, true)
                }
                Err(err) => {
                    complete_step(
                        run_id,
                        5,
                        SandboxPreflightStepStatus::Warning,
                        format!("双层隔离行为探针未通过（已安全回落至单层 MXC ProcessContainer，沙箱内真 PTY 保持关闭）: {err}"),
                        Some("当前已自动回落单层 MXC 沙箱继续保护工作区；如需双层隔离与沙箱真 PTY，请检查 Windows 11 26H2 IsolationSession 服务状态后重试。".to_owned()),
                        elapsed_ms(t5),
                    );
                    (SandboxBackend::WindowsProcessContainer, false)
                }
            }
        }
        None => {
            complete_step(
                run_id,
                5,
                SandboxPreflightStepStatus::Skipped,
                "未注册沙箱 helper 路径，跳过双层 ConPTY 探针（保持单层 MXC ProcessContainer）".to_owned(),
                None,
                elapsed_ms(t5),
            );
            (SandboxBackend::WindowsProcessContainer, false)
        }
        Some(_) => {
            complete_step(
                run_id,
                5,
                SandboxPreflightStepStatus::Skipped,
                "当前系统不支持 Windows 11 26H2 IsolationSession 或处于非交互会话（Session 0）；已安全保持单层 MXC ProcessContainer".to_owned(),
                None,
                elapsed_ms(t5),
            );
            (SandboxBackend::WindowsProcessContainer, false)
        }
    };

    finish_mxc_run(
        run_id,
        effective_backend,
        ProbeVerdict {
            write_verified: true,
            read_verified: true,
            network_verified,
            pty_verified,
        },
    );
}
