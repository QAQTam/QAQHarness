
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::process::tool_api::ToolExecutionError;
use crate::process::{ExecOutputStream, ExecProgressSender};

#[cfg(windows)]
use super::pipe::pipe_available_bytes;
#[cfg(unix)]
use super::pipe::set_pipe_nonblocking;
use super::pipe::{PipePumpCtx, Readiness, SEAL_JOIN_BUDGET, spawn_pipe_reader, wait_reader_done};
use super::truncate::{strip_ansi, char_truncate};

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn direct_exec(
    argv: &[String],
    env: Option<&[(String, String)]>,
    cwd: Option<&str>,
    max_output_chars: u32,
    timeout_secs: u64,
    background_after_secs: Option<u64>,
    cancel: Option<Arc<AtomicBool>>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: &str,
) -> ExecOutput {
    direct_exec_inner(
        argv,
        env,
        cwd,
        max_output_chars,
        timeout_secs,
        background_after_secs,
        cancel,
        progress_tx,
        tool_call_id,
        None,
        "",
    )
    .unwrap_or_else(|error| panic!("non-sandbox direct_exec must not fail: {error:?}"))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn direct_exec_sandboxed(
    argv: &[String],
    env: Option<&[(String, String)]>,
    cwd: Option<&str>,
    max_output_chars: u32,
    timeout_secs: u64,
    background_after_secs: Option<u64>,
    cancel: Option<Arc<AtomicBool>>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: &str,
    sandbox: &qaqh_sandbox::SandboxSpec,
    command_text: &str,
) -> Result<ExecOutput, ToolExecutionError> {
    direct_exec_inner(
        argv,
        env,
        cwd,
        max_output_chars,
        timeout_secs,
        background_after_secs,
        cancel,
        progress_tx,
        tool_call_id,
        Some(sandbox),
        command_text,
    )
}

#[allow(clippy::too_many_arguments)]
fn direct_exec_inner(
    argv: &[String],
    env: Option<&[(String, String)]>,
    cwd: Option<&str>,
    max_output_chars: u32,
    timeout_secs: u64,
    background_after_secs: Option<u64>,
    cancel: Option<Arc<AtomicBool>>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: &str,
    sandbox: Option<&qaqh_sandbox::SandboxSpec>,
    #[cfg_attr(not(windows), allow(unused_variables))] command_text: &str,
) -> Result<ExecOutput, ToolExecutionError> {
    let start_time = std::time::Instant::now();
    let display_name = if argv.len() > 1 {
        format!("{} ...", argv[0])
    } else {
        argv[0].clone()
    };

    #[cfg(windows)]
    if let Some(spec) = sandbox {
        if spec.enabled {
            // ADR-0080: every enabled Windows sandbox spec runs inside MXC
            // ProcessContainer. There is no bare fallback and no
            // "completed(-1)" pseudo-result for preparation failures.
            return super::mxc_exec::run_one_shot(
                argv,
                env,
                cwd,
                max_output_chars,
                timeout_secs,
                background_after_secs,
                cancel,
                progress_tx,
                tool_call_id,
                &display_name,
                spec,
                command_text,
            );
        }
    }
    let mut cmd = std::process::Command::new(&argv[0]);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    #[cfg(windows)]
    let sandbox_launch = qaqh_sandbox::SandboxLaunch {
        // Reachable only for `!spec.enabled` / no spec: Windows MXC handles
        // enabled specs above and never wraps a host `Command`.
        backend: qaqh_sandbox::SandboxBackend::None,
        request: None,
        sbx_policy_json: None,
        wrapper_env: None,
    };
    #[cfg(not(windows))]
    let child_env = {
        let mut pairs = minimal_child_env();
        pairs.extend(crate::process::exec::env_overlay::snapshot());
        if let Some(env) = env {
            pairs.extend(env.iter().cloned());
        }
        pairs.extend(forced_child_env());
        pairs
    };
    #[cfg(not(windows))]
    let sandbox_launch = match sandbox {
        Some(spec) => match qaqh_sandbox::wrap_command(&mut cmd, argv, cwd, &child_env, spec) {
            Ok(launch) => launch,
            Err(error) => {
                let code = if error.contains("unavailable") || error.contains("not found") {
                    "sandbox_unavailable"
                } else {
                    "sandbox_policy_rejected"
                };
                return Err(crate::file::file_mutate::mutation_error_with_retryable(
                    code,
                    error.clone(),
                    Some(false),
                    Some("The command was not run outside the sandbox. Fix the sandbox backend/policy/environment issue, or request explicit escalated execution."),
                    serde_json::json!({
                        "sandbox": {"stage": "prepare", "code": code, "message": error}
                    }),
                ));
            }
        },
        None => qaqh_sandbox::SandboxLaunch {
            backend: qaqh_sandbox::SandboxBackend::None,
            request: None,
            sbx_policy_json: None,
            wrapper_env: None,
        },
    };
    let sandbox_backend = sandbox_launch.backend;
    let sandbox_request = sandbox_launch.request;

    cmd.env_clear();
    if let Some(wrapper_env) = sandbox_launch.wrapper_env {
        // B3: outer wrapper (`bwrap` / `qaqh-sandbox-exec`) gets ONLY the fixed
        // minimal whitelist; caller env travels inside `sandbox_request`.
        cmd.envs(wrapper_env);
    } else {
        #[cfg(not(windows))]
        cmd.envs(child_env);
        #[cfg(windows)]
        {
            cmd.envs(minimal_child_env());
            cmd.envs(crate::process::exec::env_overlay::snapshot());
            if let Some(env) = env {
                cmd.envs(env.iter().map(|(k, v)| (k, v)));
            }
            cmd.envs(forced_child_env().iter().map(|(k, v)| (k, v)));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {

        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if sandbox_request.is_some() {
        cmd.stdin(std::process::Stdio::piped());
    } else {
        cmd.stdin(std::process::Stdio::null());
    }
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Ok(ExecOutput {
                status: "completed".to_string(),
                command: display_name,
                exit_code: Some(-1),
                output: format!("SPAWN FAILED: {e}"),
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                cancelled: false,
                process_id: None,
                output_omitted_bytes: 0,
                protocol_dropped_bytes: 0,
            });
        }
    };

    if let Some(request) = sandbox_request {
        let write_result = match child.stdin.take() {
            Some(mut stdin) => stdin.write_all(&request),
            None => Err(std::io::Error::other("sandbox helper stdin unavailable")),
        };
        if let Err(error) = write_result {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(ExecOutput {
                status: "completed".to_string(),
                command: display_name,
                exit_code: Some(-1),
                output: format!("SANDBOX REQUEST FAILED: {error}"),
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                cancelled: false,
                process_id: None,
                output_omitted_bytes: 0,
                protocol_dropped_bytes: 0,
            });
        }
    }

    let proc_id = crate::process::process_registry::ProcessRegistry::register(&display_name);

    let (stdout_done_tx, stdout_done_rx) = std::sync::mpsc::channel::<(bool, bool)>();
    let (stderr_done_tx, stderr_done_rx) = std::sync::mpsc::channel::<(bool, bool)>();
    let progress_seq = Arc::new(AtomicU64::new(0));
    let byte_cap = crate::process::process_registry::FULL_CAPTURE_BYTE_CAP;
    let stdout_ctx = PipePumpCtx {
        progress_tx: progress_tx.clone(),
        tool_call_id: tool_call_id.to_string(),
        output_stream: ExecOutputStream::Stdout,
        progress_seq: progress_seq.clone(),
        registry_id: proc_id,
    };
    let stderr_ctx = PipePumpCtx {
        progress_tx: progress_tx.clone(),
        tool_call_id: tool_call_id.to_string(),
        output_stream: ExecOutputStream::Stderr,
        progress_seq: progress_seq.clone(),
        registry_id: proc_id,
    };
    if let Some(p) = child.stdout.take() {
        #[cfg(unix)]
        set_pipe_nonblocking(&p);
        #[cfg(unix)]
        spawn_pipe_reader(
            p,
            byte_cap,
            stdout_ctx,
            |_stream: &mut std::process::ChildStdout| Ok(Readiness::Ready(None)),
            stdout_done_tx,
        );
        #[cfg(windows)]
        spawn_pipe_reader(
            p,
            byte_cap,
            stdout_ctx,
            |stream: &mut std::process::ChildStdout| {
                use std::os::windows::io::AsRawHandle;
                Ok(match pipe_available_bytes(stream.as_raw_handle()) {
                    Some(0) => Readiness::Empty,
                    Some(n) => Readiness::Ready(Some(n as usize)),
                    None => Readiness::Closed,
                })
            },
            stdout_done_tx,
        );
    } else {
        let _ = stdout_done_tx.send((true, false));
    }
    if let Some(p) = child.stderr.take() {
        #[cfg(unix)]
        set_pipe_nonblocking(&p);
        #[cfg(unix)]
        spawn_pipe_reader(
            p,
            byte_cap,
            stderr_ctx,
            |_stream: &mut std::process::ChildStderr| Ok(Readiness::Ready(None)),
            stderr_done_tx,
        );
        #[cfg(windows)]
        spawn_pipe_reader(
            p,
            byte_cap,
            stderr_ctx,
            |stream: &mut std::process::ChildStderr| {
                use std::os::windows::io::AsRawHandle;
                Ok(match pipe_available_bytes(stream.as_raw_handle()) {
                    Some(0) => Readiness::Empty,
                    Some(n) => Readiness::Ready(Some(n as usize)),
                    None => Readiness::Closed,
                })
            },
            stderr_done_tx,
        );
    } else {
        let _ = stderr_done_tx.send((true, false));
    }
    crate::process::process_registry::ProcessRegistry::attach_child(proc_id, child);

    let deadline = start_time + std::time::Duration::from_secs(timeout_secs);

    let handoff_deadline =
        background_after_secs.map(|secs| start_time + std::time::Duration::from_secs(secs));
    let mut exit_code: Option<i32> = None;
    let mut timed_out = false;
    let mut cancelled = false;
    loop {
        match crate::process::process_registry::ProcessRegistry::try_wait(proc_id) {
            Some(code) => {
                exit_code = Some(code);
                break;
            }
            None => {
                if cancel
                    .as_ref()
                    .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
                {

                    crate::process::process_registry::ProcessRegistry::kill(proc_id);
                    cancelled = true;
                    break;
                }
                if std::time::Instant::now() >= deadline {

                    timed_out = true;
                    break;
                }
                if handoff_deadline.is_some_and(|hd| std::time::Instant::now() >= hd) {

                    timed_out = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50)); // ALLOW-POLL: std::process::Child 无带超时 wait，try_wait 是跨平台唯一无 unsafe 的退出巡检面
            }
        }
    }

    if timed_out {
        let info = crate::process::process_registry::ProcessRegistry::get_info(proc_id)
            .unwrap_or_else(|| serde_json::json!({}));
        return Ok(ExecOutput {
            status: "backgrounded".to_string(),
            command: display_name,
            exit_code: None,
            output: serde_json::json!({
                "backgrounded": true,
                "process_id": proc_id,
                "transferred_after_secs": start_time.elapsed().as_secs_f64(),
                "hint": "进程已转入后台（未终止）。用 process(action=\"check\", id=process_id) 查看状态，process(action=\"wait\", id=process_id) 等待完成，process(action=\"kill\", id=process_id) 终止。",
                "info": info,
            })
            .to_string(),
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: true,
            cancelled: false,
            process_id: Some(proc_id),
            output_omitted_bytes: 0,
            protocol_dropped_bytes: 0,
        });
    }

    if cancelled {
        crate::process::process_registry::ProcessRegistry::kill(proc_id);
    } else if let Some(code) = exit_code {
        crate::process::process_registry::ProcessRegistry::mark_exited(proc_id, code);
    }

    let join_deadline = std::time::Instant::now() + SEAL_JOIN_BUDGET;
    let (stdout_eof, stdout_capped) = wait_reader_done(&stdout_done_rx, join_deadline);
    let (stderr_eof, stderr_capped) = wait_reader_done(&stderr_done_rx, join_deadline);

    let hard_trunc = !stdout_eof || !stderr_eof || stdout_capped || stderr_capped;
    let captured_len = crate::process::process_registry::ProcessRegistry::captured_full(proc_id)
        .map(|(out, err)| out.len() + err.len())
        .unwrap_or(0);
    if !stdout_eof || !stderr_eof {
        log::warn!(
            "{}",
            reader_eof_warning(
                proc_id,
                &display_name,
                stdout_eof,
                stderr_eof,
                stdout_capped,
                stderr_capped,
                captured_len,
                exit_code,
                cancelled,
            )
        );
    }
    let (stdout_out, stderr_out) = crate::process::process_registry::ProcessRegistry::captured_full(proc_id)
        .unwrap_or_else(|| {

            log::warn!("[exec] registry full capture missing for process {proc_id}");
            (
                "[WARN] registry full capture missing\n".to_string(),
                String::new(),
            )
        });
    let mut combined = String::new();
    if !stderr_out.is_empty() {
        combined.push_str(&stderr_out);
        if !stdout_out.is_empty() {
            combined.push('\n');
        }
    }
    combined.push_str(&stdout_out);

    let cleaned = strip_ansi(&combined);

    let injected_secrets: Vec<String> = env
        .map(|pairs| {
            pairs
                .iter()
                .map(|(_, value)| value.clone())
                .filter(|value| value.chars().count() >= 8)
                .collect()
        })
        .unwrap_or_default();
    qaqh_sandbox::record_denial_if_any(
        sandbox_backend,
        exit_code,
        &cleaned,
        tool_call_id,
        &display_name,
        &injected_secrets,
    );
    let total_chars = cleaned.chars().count();
    let (output_str, truncated) = if total_chars > max_output_chars as usize || hard_trunc {
        (char_truncate(&cleaned, max_output_chars), true)
    } else {
        (cleaned, false)
    };

    Ok(ExecOutput {
        status: if cancelled {
            "cancelled".to_string()
        } else {
            "completed".to_string()
        },
        command: display_name,
        exit_code,
        output: output_str,
        stdout: strip_ansi(&stdout_out),
        stderr: strip_ansi(&stderr_out),
        truncated,
        timed_out,
        cancelled,
        process_id: Some(proc_id),
        output_omitted_bytes: 0,
        protocol_dropped_bytes: 0,
    })
}

pub(crate) fn minimal_child_env() -> Vec<(String, String)> {
    const PASSTHROUGH: &[&str] = &[

        "PATH",
        "PATHEXT",
        "TMPDIR",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "LANG",
        "LC_ALL",
        "TERM",
        "USER",
        "LOGNAME",

        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "COMSPEC",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMFILES(X86)",
        "USERDOMAIN",
        "USERNAME",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",

        "ANDROID_HOME",
        "ANDROID_SDK_ROOT",
        "ANDROID_NDK_HOME",
        "ANDROID_NDK_ROOT",
        "ANDROID_NDK",
        "NDK_HOME",
        "OHOS_SDK_HOME",
        "DEVECO_SDK_HOME",
        "HOS_SDK_HOME",
        "FLUTTER_ROOT",

        "JAVA_HOME",
        "JDK_HOME",
        "JRE_HOME",
        "GRADLE_HOME",
        "GRADLE_USER_HOME",
        "M2_HOME",
        "MAVEN_HOME",

        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTFLAGS",
        "SCCACHE_DIR",

        "CC",
        "CXX",
        "AR",
        "LD",
        "CFLAGS",
        "CXXFLAGS",
        "LDFLAGS",
        "CMAKE_GENERATOR",
        "CMAKE_TOOLCHAIN_FILE",
        "VCPKG_ROOT",
        "VCPKG_DEFAULT_TRIPLET",
        "LIBCLANG_PATH",
        "LLVM_CONFIG_PATH",
        "PKG_CONFIG_PATH",
        "PKG_CONFIG_LIBDIR",
        "VCTOOLSINSTALLDIR",
        "VSINSTALLDIR",
        "WINDOWSSDKDIR",
        "INCLUDE",
        "LIB",
        "LIBPATH",

        "GOPATH",
        "GOROOT",
        "GOMODCACHE",
        "GOPROXY",
        "DOTNET_ROOT",
        "NVM_HOME",
        "NVM_SYMLINK",
        "FNM_DIR",
        "PNPM_HOME",
        "VOLTA_HOME",
        "CONDA_PREFIX",
        "VIRTUAL_ENV",
        "PYTHONPATH",
        "UV_CACHE_DIR",

        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CARGO_HTTP_CAINFO",
    ];
    let wanted: std::collections::HashSet<String> = PASSTHROUGH
        .iter()
        .map(|name| (*name).to_ascii_uppercase())
        .collect();
    #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
    let mut env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            let matched = if cfg!(windows) {
                wanted.contains(&key.to_ascii_uppercase())
            } else {
                wanted.contains(&key)
            };
            matched.then(|| {
                let value = value.to_string_lossy().into_owned();
                (key, value)
            })
        })
        .collect();
    #[cfg(target_os = "android")]
    {
        const ANDROID_PREPEND_PATH: &str = "/system/usr/local/bin";
        const ANDROID_DEFAULT_PATH: &str =
            "/system/usr/local/bin:/system/bin:/system_ext/bin:/vendor/bin";
        if let Some((_, path_val)) = env.iter_mut().find(|(k, _)| k == "PATH") {
            if !path_val.split(':').any(|p| p == ANDROID_PREPEND_PATH) {
                *path_val = format!("{ANDROID_PREPEND_PATH}:{path_val}");
            }
        } else {
            env.push(("PATH".to_string(), ANDROID_DEFAULT_PATH.to_string()));
        }
    }
    env
}

pub(crate) fn forced_child_env() -> Vec<(String, String)> {
    vec![
        ("PAGER".to_string(), "cat".to_string()),
        ("GIT_PAGER".to_string(), "cat".to_string()),
        ("GH_PAGER".to_string(), "cat".to_string()),
        ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
        ("GIT_EDITOR".to_string(), "true".to_string()),
    ]
}

/// Structured output from a command execution.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct ExecOutput {
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) exit_code: Option<i32>,
    #[serde(default)]
    pub(crate) output: String,
    /// v2 display-only streams. `#[serde(skip)]` keeps them out of model JSON;
    /// they are populated by the direct executor; P4-4 删 display 投影后唯一
    /// 读者是测试断言（合并正文仍由 `output` 承载）。
    #[serde(skip)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) stdout: String,
    #[serde(skip)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) stderr: String,
    #[serde(default)]
    pub(crate) truncated: bool,
    #[serde(default)]
    pub(crate) timed_out: bool,
    #[serde(default)]
    pub(crate) cancelled: bool,
    /// 超时移交后台时的注册表进程 id（由 process 的 action 使用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) process_id: Option<u32>,
    /// 捕获侧省略字节：HeadTailBuffer 中段丢弃（0 = 完整捕获）。
    /// codex `output_omitted_bytes` 同义——模型据此知道看到的是头尾拼合。
    #[serde(default)]
    pub(crate) output_omitted_bytes: u64,
    /// 协议侧丢弃字节：progress 通道满被丢的实时流字节（tool result 的
    /// 权威捕获不受影响；0 = 实时流无损）。
    #[serde(default)]
    pub(crate) protocol_dropped_bytes: u64,
}

impl ExecOutput {

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string(self)
            .unwrap_or_else(|_| r#"{"status":"error","output":"serialization failed"}"#.into())
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reader_eof_warning(
    proc_id: u32,
    command: &str,
    stdout_eof: bool,
    stderr_eof: bool,
    stdout_capped: bool,
    stderr_capped: bool,
    captured_bytes: usize,
    exit_code: Option<i32>,
    cancelled: bool,
) -> String {
    let truncated = !stdout_eof || !stderr_eof || stdout_capped || stderr_capped;

    let exit_code = exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "none".to_string());
    format!(
        "[exec] WARN reader did not reach EOF — proc_id={proc_id}, cmd={command}, \
         stdout_eof={stdout_eof}, stderr_eof={stderr_eof}, \
         stdout_capped={stdout_capped}, stderr_capped={stderr_capped}, \
         captured_bytes={captured_bytes}, exit_code={exit_code}, \
         cancelled={cancelled} — settle gave up on a still-open pipe \
         (grandchild holding the write end?); output may be incomplete \
         (truncated={truncated})"
    )
}
