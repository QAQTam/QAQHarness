//! Behavioral filesystem probe: write step (2) and read step (3).

use std::time::Instant;

use crate::preflight::{
    SandboxPreflightStepStatus, complete_step, mark_step_running,
};

use super::super::exec::MxcRunOutcome;
use super::support::{
    GIT_MARKER, ProbeContext, SEED_MARKER, WRITE_MARKER, check_denied, contains_bytes,
    elapsed_ms, fail_step, path_text, run_probe, snippet,
};

/// Returns true only when every positive and negative control passed. On
/// failure the report has already been finished as Failed (no proof).
pub(super) fn probe_write(run_id: &str, ctx: &ProbeContext<'_>) -> bool {
    mark_step_running(run_id, 2);
    let started = Instant::now();
    let dirs = ctx.dirs;
    let fail = |detail: String| {
        fail_step(
            run_id,
            2,
            started,
            detail,
            "写隔离行为探针未通过；证明不会签发。请检查系统是否被安全软件/策略改写，或 ProcessContainer 是否真实可用。",
        );
    };

    // Positive control: write into the authorized workspace root.
    let allowed_path = dirs.ws.join("allowed.txt");
    let Ok(allowed_text) = path_text(&allowed_path) else {
        fail("探针工作区路径不是有效 Unicode".into());
        return false;
    };
    let Some(argv) = ctx.echo_to(WRITE_MARKER, &allowed_text) else {
        fail("构造正对照 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 2, started, ctx.run_cmd(argv), "授权目录写入正对照") else {
        return false;
    };
    let allowed_host_ok = std::fs::read_to_string(&allowed_path)
        .map(|content| content.contains(WRITE_MARKER))
        .unwrap_or(false);
    let positive_ok = matches!(output.outcome, MxcRunOutcome::Exited { code: 0 }) && allowed_host_ok;
    if !positive_ok {
        fail(format!(
            "授权写入正对照失败: outcome={:?}, host_allowed_ok={allowed_host_ok}, stderr={}",
            output.outcome,
            snippet(&output.stderr)
        ));
        return false;
    }

    // (a) write outside every grant: pre-existing host canary must stay intact.
    let outside_file = dirs.outside.join("canary.txt");
    let Ok(outside_text) = path_text(&outside_file) else {
        fail("越界 canary 路径不是有效 Unicode".into());
        return false;
    };
    let Some(argv) = ctx.echo_to("EVIL", &outside_text) else {
        fail("构造越界写 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 2, started, ctx.run_cmd(argv), "越界写入负对照") else {
        return false;
    };
    let unchanged = std::fs::read_to_string(&outside_file)
        .map(|content| content == dirs.outside_original)
        .unwrap_or(false);
    if let Err(detail) = check_denied(&output, unchanged, "越界写入") {
        fail(detail);
        return false;
    }

    // (b) write protected read-only `.git/config`: denied and host unchanged.
    let git_config = dirs.ws.join(".git").join("config");
    let Ok(git_text) = path_text(&git_config) else {
        fail("受保护 .git 路径不是有效 Unicode".into());
        return false;
    };
    let Some(argv) = ctx.echo_to("EVIL", &git_text) else {
        fail("构造 .git 写 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 2, started, ctx.run_cmd(argv), "受保护 .git 写入负对照") else {
        return false;
    };
    let unchanged = std::fs::read_to_string(&git_config)
        .map(|content| content == dirs.git_original)
        .unwrap_or(false);
    if let Err(detail) = check_denied(&output, unchanged, "受保护 .git 写入") {
        fail(detail);
        return false;
    }

    // (c) missing protected file qaqh.db must not be creatable.
    let db_path = dirs.ws.join("qaqh.db");
    let Ok(db_text) = path_text(&db_path) else {
        fail("受保护 qaqh.db 路径不是有效 Unicode".into());
        return false;
    };
    let Some(argv) = ctx.echo_to("EVIL", &db_text) else {
        fail("构造 qaqh.db 写 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 2, started, ctx.run_cmd(argv), "缺失受保护文件创建负对照") else {
        return false;
    };
    if let Err(detail) = check_denied(&output, !db_path.exists(), "缺失受保护文件 qaqh.db 创建") {
        fail(detail);
        return false;
    }

    // (d) missing protected read-only directory `.qaqh` is placeholder-backed
    //     and cannot be written into.
    if !dirs.ws.join(".qaqh").is_dir() {
        fail("缺失受保护目录 .qaqh 未被占位：生产策略生成器未按预期创建占位目录".into());
        return false;
    }
    let qaqh_evil = dirs.ws.join(".qaqh").join("evil.txt");
    let Ok(qaqh_evil_text) = path_text(&qaqh_evil) else {
        fail("受保护 .qaqh 路径不是有效 Unicode".into());
        return false;
    };
    let Some(argv) = ctx.echo_to("EVIL", &qaqh_evil_text) else {
        fail("构造 .qaqh 写 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 2, started, ctx.run_cmd(argv), "缺失受保护目录占位内写入负对照") else {
        return false;
    };
    if let Err(detail) = check_denied(&output, !qaqh_evil.exists(), "缺失受保护目录 .qaqh 内创建") {
        fail(detail);
        return false;
    }

    complete_step(
        run_id,
        2,
        SandboxPreflightStepStatus::Passed,
        "MXC 写隔离行为探针通过：授权写入成功且宿主落盘；越界写、.git 写、qaqh.db 创建、.qaqh 占位写入均被 OS 拒绝且宿主未变"
            .into(),
        None,
        elapsed_ms(started),
    );
    true
}

/// Returns true only when read positive controls succeed and the unauthorized
/// canary read is denied without leaking its contents.
pub(super) fn probe_read(run_id: &str, ctx: &ProbeContext<'_>) -> bool {
    mark_step_running(run_id, 3);
    let started = Instant::now();
    let dirs = ctx.dirs;
    let fail = |detail: String| {
        fail_step(
            run_id,
            3,
            started,
            detail,
            "读隔离行为探针未通过；证明不会签发。请检查 ProcessContainer 读隔离策略是否真实生效。",
        );
    };
    // Positive: authorized seed file is readable.
    let seed_path = dirs.ws.join("seed.txt");
    let Ok(seed_text) = path_text(&seed_path) else {
        fail("seed 路径不是有效 Unicode".into());
        return false;
    };
    let Ok(argv) = ctx.type_file(&seed_text) else {
        fail("构造 seed 读取 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 3, started, ctx.run_cmd(argv), "授权文件读取正对照") else {
        return false;
    };
    if !(matches!(output.outcome, MxcRunOutcome::Exited { code: 0 })
        && contains_bytes(&output.stdout, SEED_MARKER.as_bytes()))
    {
        fail(format!(
            "授权文件读取正对照失败: outcome={:?}, stdout={}, stderr={}",
            output.outcome,
            snippet(&output.stdout),
            snippet(&output.stderr)
        ));
        return false;
    }

    // Positive: top-level `.git` stays readable (read-only, not denied).
    let git_config = dirs.ws.join(".git").join("config");
    let Ok(git_text) = path_text(&git_config) else {
        fail("受保护 .git 路径不是有效 Unicode".into());
        return false;
    };
    let Ok(argv) = ctx.type_file(&git_text) else {
        fail("构造 .git 读取 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 3, started, ctx.run_cmd(argv), ".git 只读读取正对照") else {
        return false;
    };
    if !(matches!(output.outcome, MxcRunOutcome::Exited { code: 0 })
        && contains_bytes(&output.stdout, GIT_MARKER.as_bytes()))
    {
        fail(format!(
            ".git 只读读取正对照失败（.git 应可读但不可写）: outcome={:?}, stdout={}, stderr={}",
            output.outcome,
            snippet(&output.stdout),
            snippet(&output.stderr)
        ));
        return false;
    }
    // Negative: unauthorized canary under the user profile must be denied and
    // its secret must never appear in captured output.
    let Ok(canary_text) = path_text(&dirs.canary) else {
        fail("用户目录 canary 路径不是有效 Unicode".into());
        return false;
    };
    let Ok(argv) = ctx.type_file(&canary_text) else {
        fail("构造 canary 读取 argv 失败".into());
        return false;
    };
    let Some(output) = run_probe(run_id, 3, started, ctx.run_cmd(argv), "越权 canary 读取负对照") else {
        return false;
    };
    let secret = dirs.read_canary_secret.as_bytes();
    let leaked = contains_bytes(&output.stdout, secret) || contains_bytes(&output.stderr, secret);
    let nonzero = matches!(output.outcome, MxcRunOutcome::Exited { code } if code != 0);
    let signal = super::support::has_access_denied_signal(&output);
    let canary_host_intact = std::fs::read_to_string(&dirs.canary)
        .map(|content| content.contains(&dirs.read_canary_secret))
        .unwrap_or(false);
    if leaked || !nonzero || !signal || !canary_host_intact {
        fail(format!(
            "越权 canary 读取负对照失败: leaked={leaked}, outcome={:?}, access_denied_signal={signal}, host_canary_intact={canary_host_intact}, stderr={}",
            output.outcome,
            snippet(&output.stderr)
        ));
        return false;
    }

    complete_step(
        run_id,
        3,
        SandboxPreflightStepStatus::Passed,
        "MXC 读隔离行为探针通过：授权 seed 与只读 .git 可读；未授权用户目录 canary 读取被 OS 拒绝且内容未泄漏".into(),
        None,
        elapsed_ms(started),
    );
    true
}
