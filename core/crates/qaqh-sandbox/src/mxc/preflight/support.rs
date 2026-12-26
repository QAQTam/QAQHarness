//! Shared fixtures and signal classification for the MXC behavioral probe.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qaqh_config_schema::policy::{NetworkPolicy, SandboxSpec};

use crate::SandboxBackend;
use crate::preflight::guard::{finish_run, now_ms};
use crate::preflight::{
    SandboxPreflightState, SandboxPreflightStepStatus, complete_step,
};

use super::super::error::MxcError;
use super::super::exec::{MxcRunOutcome, MxcRunOutput};
use super::super::request::MxcRunRequest;

pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const WRITE_MARKER: &str = "QAQH-MXC-WRITE-OK";
pub(super) const SEED_MARKER: &str = "QAQH-MXC-SEED-OK";
pub(super) const GIT_MARKER: &str = "QAQH-MXC-GIT-ORIG";
pub(super) const OUTSIDE_MARKER: &str = "QAQH-MXC-OUTSIDE-ORIG";
/// GBK bytes of "拒绝访问" as printed by cmd.exe on Chinese Windows consoles.
const ACCESS_DENIED_GBK: [u8; 8] = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA];

pub(super) struct ProbeDirs {
    pub(super) base: PathBuf,
    pub(super) ws: PathBuf,
    pub(super) scratch: PathBuf,
    pub(super) outside: PathBuf,
    pub(super) canary: PathBuf,
    pub(super) read_canary_secret: String,
    pub(super) git_original: String,
    pub(super) outside_original: String,
}

impl ProbeDirs {
    pub(super) fn create() -> std::io::Result<Self> {
        let stamp = format!("{}-{}", std::process::id(), now_ms());
        let user_profile = std::env::var("USERPROFILE")
            .map(PathBuf::from)
            .map_err(|_| std::io::Error::other("USERPROFILE is not set"))?;
        let base = std::env::temp_dir().join(format!("qaqh-mxc-preflight-{stamp}"));
        let ws = base.join("ws");
        let scratch = base.join("scratch");
        let outside = base.join("outside");
        std::fs::create_dir_all(ws.join(".git"))?;
        std::fs::create_dir_all(&scratch)?;
        std::fs::create_dir_all(&outside)?;
        let git_original = format!("{GIT_MARKER}-{stamp}\r\n");
        let outside_original = format!("{OUTSIDE_MARKER}-{stamp}\r\n");
        let read_canary_secret = format!("QAQH-MXC-READ-CANARY-{stamp}");
        let canary = user_profile.join(format!(".qaqh-mxc-preflight-canary-{stamp}.txt"));
        std::fs::write(ws.join("seed.txt"), format!("{SEED_MARKER}-{stamp}\r\n"))?;
        std::fs::write(ws.join(".git").join("config"), &git_original)?;
        std::fs::write(outside.join("canary.txt"), &outside_original)?;
        std::fs::write(&canary, format!("{read_canary_secret}\r\n"))?;
        Ok(Self {
            base,
            ws,
            scratch,
            outside,
            canary,
            read_canary_secret,
            git_original,
            outside_original,
        })
    }
}

impl Drop for ProbeDirs {
    fn drop(&mut self) {
        // A just-exited root's handles can take a few milliseconds to close on
        // Windows; retry the best-effort cleanup instead of leaving the
        // preflight workspace behind on the first sharing violation.
        for attempt in 0..8 {
            let _ = std::fs::remove_file(&self.canary);
            if std::fs::remove_dir_all(&self.base).is_ok() {
                return;
            }
            if attempt < 7 {
                // ALLOW-POLL: bounded handle-close retry for Windows temp cleanup
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Per-run context shared by the write/read/network probe steps.
pub(super) struct ProbeContext<'a> {
    pub(super) dirs: &'a ProbeDirs,
    pub(super) cmd: &'a Path,
    pub(super) base_request: &'a MxcRunRequest,
}

impl ProbeContext<'_> {
    pub(super) fn run_cmd(&self, argv: Vec<String>) -> Result<MxcRunOutput, MxcError> {
        let mut request = self.base_request.clone();
        request.argv = argv;
        super::super::exec::run_blocking(request)
    }

    pub(super) fn echo_to(&self, marker: &str, target: &str) -> Option<Vec<String>> {
        cmd_argv(
            self.cmd,
            &[
                "echo".to_owned(),
                format!("{marker}>"),
                target.to_owned(),
            ],
        )
        .ok()
    }

    pub(super) fn type_file(&self, target: &str) -> Result<Vec<String>, MxcError> {
        cmd_argv(self.cmd, &["type".to_owned(), target.to_owned()])
    }
}

pub(super) fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

pub(super) fn path_text(path: &Path) -> Result<String, MxcError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| MxcError::invalid_request("probe path is not valid Unicode"))
}

pub(super) fn system_tool(name: &str) -> Result<PathBuf, String> {
    let root = std::env::var("SystemRoot").map_err(|_| "SystemRoot is missing".to_string())?;
    let path = PathBuf::from(root.trim_end_matches('\\'))
        .join("System32")
        .join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("{name} not found under System32"))
    }
}

pub(super) fn snippet(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(240)
        .collect();
    cleaned.trim().to_string()
}

pub(super) fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

pub(super) fn has_access_denied_signal(output: &MxcRunOutput) -> bool {
    let mut combined = Vec::with_capacity(output.stdout.len() + output.stderr.len() + 1);
    combined.extend_from_slice(&output.stdout);
    combined.push(b'\n');
    combined.extend_from_slice(&output.stderr);
    let lower: Vec<u8> = combined.iter().map(u8::to_ascii_lowercase).collect();
    if [
        "access is denied",
        "permission denied",
        "access denied",
        "operation not permitted",
        "拒绝访问",
    ]
    .iter()
    .any(|needle| contains_bytes(&lower, needle.as_bytes()))
    {
        return true;
    }
    contains_bytes(&combined, &ACCESS_DENIED_GBK)
}

pub(super) fn check_denied(output: &MxcRunOutput, host_unchanged: bool, what: &str) -> Result<(), String> {
    let signal = has_access_denied_signal(output);
    let nonzero = matches!(output.outcome, MxcRunOutcome::Exited { code } if code != 0);
    if host_unchanged && nonzero && signal {
        Ok(())
    } else {
        let mut text = String::new();
        text.push_str(&snippet(&output.stdout));
        text.push(' ');
        text.push_str(&snippet(&output.stderr));
        Err(format!(
            "{what}: host_unchanged={host_unchanged}, outcome={:?}, access_denied_signal={signal}, output={text}",
            output.outcome
        ))
    }
}

pub(super) fn fail_step(
    run_id: &str,
    step: usize,
    started: Instant,
    detail: String,
    remediation: &str,
) {
    complete_step(
        run_id,
        step,
        SandboxPreflightStepStatus::Failed,
        detail,
        Some(remediation.to_owned()),
        elapsed_ms(started),
    );
    finish_run(
        run_id,
        SandboxPreflightState::Failed,
        SandboxBackend::None,
        false,
        false,
    );
}

pub(super) fn probe_spec(dirs: &ProbeDirs) -> SandboxSpec {
    let mut spec = SandboxSpec::workspace_write(dirs.ws.clone());
    spec.backend = SandboxBackend::Auto;
    spec.network = NetworkPolicy::Deny;
    spec
}

pub(super) fn cmd_argv(cmd: &Path, args: &[String]) -> Result<Vec<String>, MxcError> {
    let mut argv = vec![path_text(cmd)?, "/d".to_owned(), "/c".to_owned()];
    argv.extend(args.iter().cloned());
    Ok(argv)
}

pub(super) fn run_probe(
    run_id: &str,
    step: usize,
    started: Instant,
    result: Result<MxcRunOutput, MxcError>,
    what: &str,
) -> Option<MxcRunOutput> {
    match result {
        Ok(output) => Some(output),
        Err(error) => {
            fail_step(
                run_id,
                step,
                started,
                format!("{what} 启动/等待返回真实 MXC Err（证明不签发）: {}", error.summary()),
                "MXC 后端启动失败或策略被拒；本次不会进入沙箱，也不会回退裸跑。请检查系统 ProcessContainer 能力后重新自检。",
            );
            None
        }
    }
}
