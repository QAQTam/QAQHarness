
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

pub use qaqh_config_schema::policy::SandboxBackend;

#[cfg(target_os = "linux")]
const USER_NAMESPACE_FAILURES: [&str; 4] = [
    "loopback: Failed RTM_NEWADDR",
    "loopback: Failed RTM_NEWLINK",
    "setting up uid map: Permission denied",
    "No permissions to create a new namespace",
];

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BubblewrapSupport {
    available: bool,
    detail: String,
}

#[cfg(target_os = "linux")]
static BUBBLEWRAP_SUPPORT: OnceLock<BubblewrapSupport> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    Android,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxCapabilities {
    pub platform: Platform,
    pub backend: SandboxBackend,
    pub landlock: bool,
    pub seccomp: bool,
    pub bubblewrap: bool,
    pub filesystem_write_isolation: bool,
    pub network_isolation: bool,
    pub process_hardening: bool,
    pub detail: String,
}

impl SandboxCapabilities {

    pub fn platform_str(&self) -> &'static str {
        match self.platform {
            Platform::Linux => "linux",
            Platform::Macos => "macOS",
            Platform::Windows => "Windows",
            Platform::Android => "android",
            Platform::Other => std::env::consts::OS,
        }
    }

    /// B1/B2：能力报告只有在持有本进程内仍有效的 [`crate::EnforcementProof`]、
    /// 且该证明针对报告中同一个后端签发时，才可宣称“写隔离已实测通过”。
    ///
    /// 未运行 preflight、预检失败、证明失效或后端不一致时一律返回 `false`
    /// （fail-closed）。注意这与 `filesystem_write_isolation` 布尔报告不同：
    /// 后者在 Linux 上仍只是能力探测结论（包 C 范围）。
    pub fn write_isolation_proven(&self, proof: &crate::EnforcementProof) -> bool {
        self.filesystem_write_isolation && proof.holds_for(self.backend)
    }

    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        {
            return detect_linux();
        }
        #[cfg(target_os = "macos")]
        {
            let available = crate::macos::seatbelt::trusted_sandbox_exec_path().is_some();
            if !available {
                return Self {
                    platform: Platform::Macos,
                    backend: SandboxBackend::None,
                    landlock: false,
                    seccomp: false,
                    bubblewrap: false,
                    filesystem_write_isolation: false,
                    network_isolation: false,
                    process_hardening: false,
                    detail: "macOS /usr/bin/sandbox-exec not found (fail-closed)".into(),
                };
            }
            let (write_proven, network_proven, proof_note) = match crate::enforcement::current() {
                Some(proof) if proof.holds_for(SandboxBackend::MacosSeatbelt) => (
                    proof.write_enforced() && proof.read_enforced(),
                    proof.network_enforced(),
                    format!(
                        "live behavioral proof in this process: write/read={}, network={}",
                        proof.write_enforced() && proof.read_enforced(),
                        proof.network_enforced()
                    ),
                ),
                _ => (
                    false,
                    false,
                    "no live behavioral proof in this process yet (fail-closed until preflight passes)".to_owned(),
                ),
            };
            return Self {
                platform: Platform::Macos,
                backend: SandboxBackend::MacosSeatbelt,
                landlock: false,
                seccomp: false,
                bubblewrap: false,
                filesystem_write_isolation: write_proven,
                network_isolation: network_proven,
                process_hardening: true,
                detail: format!("macOS Seatbelt (/usr/bin/sandbox-exec) available; {proof_note}"),
            };
        }
        #[cfg(target_os = "windows")]
        {
            // B1/B10: booleans are derived ONLY from the live enforcement proof
            // issued by the in-process MXC behavioral probe. Static MXC
            // platform/probe facts never fill these fields.
            let proof = crate::enforcement::current();
            let (write, network, detail) = match &proof {
                Some(proof) => (
                    proof.write_enforced() && proof.read_enforced(),
                    proof.network_enforced(),
                    format!(
                        "MXC ProcessContainer (mxc-sdk 1.3.0): write/read verified={}, network verified={} (live behavioral proof in this process)",
                        proof.write_enforced() && proof.read_enforced(),
                        proof.network_enforced()
                    ),
                ),
                None => (
                    false,
                    false,
                    "MXC ProcessContainer (mxc-sdk 1.3.0): no live behavioral proof in this process yet (fail-closed until preflight passes)".to_owned(),
                ),
            };
            return Self {
                platform: Platform::Windows,
                backend: SandboxBackend::WindowsProcessContainer,
                landlock: false,
                seccomp: false,
                bubblewrap: false,
                filesystem_write_isolation: write,
                network_isolation: network,
                process_hardening: true,
                detail,
            };
        }
        #[cfg(target_os = "android")]
        {
            return Self {
                platform: Platform::Android,
                backend: SandboxBackend::None,
                landlock: false,
                seccomp: false,
                bubblewrap: false,
                filesystem_write_isolation: false,
                network_isolation: false,
                process_hardening: true,
                detail: "Android UID + SELinux app sandbox active; Landlock/bwrap not used"
                    .into(),
            };
        }
        #[allow(unreachable_code)]
        Self {
            platform: Platform::Other,
            backend: SandboxBackend::None,
            landlock: false,
            seccomp: false,
            bubblewrap: false,
            filesystem_write_isolation: false,
            network_isolation: false,
            process_hardening: false,
            detail: "unsupported platform".into(),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn seccomp_mode_from_status(status: &str) -> Option<u8> {
    status.lines().find_map(|line| {
        let value = line.strip_prefix("Seccomp:")?.trim();
        value.parse::<u8>().ok().filter(|mode| *mode <= 2)
    })
}

/// 从给定的 `/proc/<pid>/status` 路径读取真实的 `Seccomp:` 字段。
///
/// 字段缺失、读取失败或取值非法都判定为不可用（fail-closed）；仅凭文件存在
/// 不能说明内核暴露了 seccomp 状态。
#[cfg(any(target_os = "linux", test))]
fn seccomp_supported_at(status_path: &std::path::Path) -> bool {
    match std::fs::read_to_string(status_path) {
        Ok(status) => seccomp_mode_from_status(&status).is_some(),
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn detect_linux() -> SandboxCapabilities {
    let lsm = std::fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
    let landlock_lsm = lsm.split(',').any(|entry| entry.trim() == "landlock");
    let landlock_abi = if landlock_lsm {
        crate::linux::detected_landlock_abi()
    } else {
        0
    };
    let landlock = landlock_lsm && landlock_abi >= 4;

    let seccomp = seccomp_supported_at(std::path::Path::new("/proc/self/status"));
    let bubblewrap = bubblewrap_support();

    let (backend, detail) = if bubblewrap.available {
        (
            SandboxBackend::LinuxBubblewrap,
            format!(
                "bubblewrap available ({}); landlock_abi={landlock_abi}, seccomp={seccomp}",
                bubblewrap.detail
            ),
        )
    } else if landlock && seccomp {
        (
            SandboxBackend::LinuxLandlockSeccomp,
            format!(
                "Landlock ABI {landlock_abi} + seccomp-bpf available; bubblewrap unavailable: {}",
                bubblewrap.detail
            ),
        )
    } else {
        (
            SandboxBackend::ProcessHardening,
            format!(
                "sandbox unavailable (landlock_lsm={landlock_lsm}, landlock_abi={landlock_abi}, seccomp={seccomp}); bubblewrap unavailable: {}",
                bubblewrap.detail
            ),
        )
    };

    let (write_proven, network_proven, proof_note) = match crate::enforcement::current() {
        Some(proof) if proof.holds_for(backend) => (
            proof.write_enforced() && proof.read_enforced(),
            proof.network_enforced(),
            format!(
                "live behavioral proof in this process: write/read={}, network={}",
                proof.write_enforced() && proof.read_enforced(),
                proof.network_enforced()
            ),
        ),
        _ => (
            false,
            false,
            "no live behavioral proof in this process yet (fail-closed until preflight passes)"
                .to_owned(),
        ),
    };

    SandboxCapabilities {
        platform: Platform::Linux,
        backend,
        landlock,
        seccomp,
        bubblewrap: bubblewrap.available,
        filesystem_write_isolation: write_proven,
        network_isolation: network_proven,
        process_hardening: true,
        detail: format!("{detail}; {proof_note}"),
    }
}

#[cfg(target_os = "linux")]
fn bubblewrap_support() -> &'static BubblewrapSupport {
    BUBBLEWRAP_SUPPORT.get_or_init(|| {
        let Some(bwrap_exe) = crate::linux::bwrap::trusted_bwrap_path() else {
            return BubblewrapSupport {
                available: false,
                detail: "trusted bwrap binary (/usr/bin/bwrap or /bin/bwrap) not found".into(),
            };
        };
        let version = match Command::new(bwrap_exe)
            .arg("--version")
            .env_clear()
            .envs(crate::linux::env::WrapperEnv::minimal().into_pairs())
            .output()
        {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            Ok(output) => {
                return BubblewrapSupport {
                    available: false,
                    detail: format!(
                        "{} --version failed: {}",
                        bwrap_exe.display(),
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                };
            }
            Err(error) => {
                return BubblewrapSupport {
                    available: false,
                    detail: format!("{} --version spawn failed: {error}", bwrap_exe.display()),
                };
            }
        };

        let mut probe_args = vec![
            "--unshare-user".into(),
            "--unshare-net".into(),
            "--new-session".into(),
            "--clearenv".into(),
        ];
        if let Err(error) = crate::linux::bwrap::push_minimal_system_root(&mut probe_args) {
            return BubblewrapSupport {
                available: false,
                detail: format!("{version}; minimal root probe setup failed: {error}"),
            };
        }
        probe_args.push("/bin/true".into());
        match Command::new(bwrap_exe)
            .args(&probe_args)
            .env_clear()
            .envs(crate::linux::env::WrapperEnv::minimal().into_pairs())
            .output()
        {
            Ok(output) if output.status.success() => BubblewrapSupport {
                available: true,
                detail: format!("{version}; user namespace probe passed"),
            },
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let failure = USER_NAMESPACE_FAILURES
                    .iter()
                    .find(|failure| stderr.contains(**failure));
                BubblewrapSupport {
                    available: false,
                    detail: match failure {
                        Some(failure) => {
                            format!("{version}; user namespace probe failed: {failure}")
                        }
                        None => format!("{version}; probe failed: {}", stderr.trim()),
                    },
                }
            }
            Err(error) => BubblewrapSupport {
                available: false,
                detail: format!("{version}; probe spawn failed: {error}"),
            },
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seccomp_requires_real_status_field_not_file_existence() {
        // 伪造的 /proc/self/status：文件存在但缺少 `Seccomp:` 字段 → 不可用。
        let dir = tempfile::tempdir().expect("tempdir");
        let without_field = dir.path().join("status_without_seccomp");
        std::fs::write(&without_field, "Name:\tqaqh\nState:\tR (running)\n").expect("write");
        assert!(without_field.is_file());
        assert!(!seccomp_supported_at(&without_field));

        let with_field = dir.path().join("status_with_seccomp");
        std::fs::write(
            &with_field,
            "Name:\tqaqh\nSeccomp:\t0\nSeccomp_filters:\t1\n",
        )
        .expect("write");
        assert!(seccomp_supported_at(&with_field));

        let malformed = dir.path().join("status_malformed");
        std::fs::write(&malformed, "Seccomp:\tnot-a-number\n").expect("write");
        assert!(!seccomp_supported_at(&malformed));

        let missing = dir.path().join("does-not-exist");
        assert!(!seccomp_supported_at(&missing));
    }

    #[test]
    fn seccomp_status_parser_accepts_only_real_seccomp_modes() {
        assert_eq!(seccomp_mode_from_status("Seccomp:\t0\n"), Some(0));
        assert_eq!(seccomp_mode_from_status("Seccomp:\t2\n"), Some(2));
        assert_eq!(seccomp_mode_from_status("Name:\tqaqh\n"), None);
        assert_eq!(seccomp_mode_from_status("Seccomp:\n"), None);
        assert_eq!(seccomp_mode_from_status("Seccomp:\t9\n"), None);
        assert_eq!(seccomp_mode_from_status("Seccomp_filters:\t1\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_detect_seccomp_agrees_with_real_status_field() {
        let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
        assert_eq!(
            SandboxCapabilities::detect().seccomp,
            seccomp_mode_from_status(&status).is_some()
        );
    }
}
