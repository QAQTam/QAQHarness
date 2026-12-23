pub(crate) mod bwrap;
pub(crate) mod env;
pub(crate) mod payload;
pub(crate) mod preflight;

use std::collections::BTreeMap;
use std::ffi::CString;
use std::io::Read;
use std::os::fd::AsRawFd;

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus,
};
use seccompiler::{
    SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
    TargetArch,
};

use crate::protected_paths::TOP_LEVEL_PROTECTED;
use crate::{NetworkPolicy, SandboxBackend, protocol::SandboxRequest};

#[derive(Debug)]
pub enum SandboxError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Unsupported(String),
    Landlock(String),
    Seccomp(String),
    Exec(String),
}

impl std::fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "sandbox io error: {error}"),
            Self::Json(error) => write!(formatter, "sandbox request decode failed: {error}"),
            Self::Unsupported(message) => write!(formatter, "sandbox unsupported: {message}"),
            Self::Landlock(message) => write!(formatter, "landlock setup failed: {message}"),
            Self::Seccomp(message) => write!(formatter, "seccomp setup failed: {message}"),
            Self::Exec(message) => write!(formatter, "sandbox exec failed: {message}"),
        }
    }
}

impl std::error::Error for SandboxError {}

impl From<std::io::Error> for SandboxError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for SandboxError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// Query the running kernel's Landlock ABI version (0 if unavailable).
pub(crate) fn detected_landlock_abi() -> i32 {
    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
    let ret = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if ret >= 1 {
        ret.min(i32::MAX as libc::c_long) as i32
    } else {
        0
    }
}

fn select_landlock_abi(kernel_abi: i32) -> Option<ABI> {
    match kernel_abi {
        i32::MIN..=3 => None,
        4 => Some(ABI::V4),
        5 => Some(ABI::V5),
        6 => Some(ABI::V6),
        7 => Some(ABI::V7),
        8 => Some(ABI::V8),
        _ => Some(ABI::V9),
    }
}

pub(crate) fn run_helper() -> Result<(), SandboxError> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    let request: SandboxRequest = serde_json::from_slice(&input)?;
    validate_request(&request)?;
    apply_request(&request)?;
    redirect_stdin_to_dev_null()?;
    apply_child_env(&request.env)?;
    exec_target(&request.argv)
}

pub(crate) fn run_helper_pty(payload_path: &str) -> Result<(), SandboxError> {
    let input = payload::read_and_unlink_pty_payload(payload_path)?;
    let request: SandboxRequest = serde_json::from_slice(&input)?;
    validate_request(&request)?;
    apply_request(&request)?;
    apply_child_env(&request.env)?;
    exec_target(&request.argv)
}

fn validate_request(request: &SandboxRequest) -> Result<(), SandboxError> {
    if request.argv.is_empty() {
        return Err(SandboxError::Unsupported("empty target argv".into()));
    }
    if !request.spec.enabled {
        return Err(SandboxError::Unsupported(
            "helper invoked with disabled sandbox spec".into(),
        ));
    }
    Ok(())
}

fn apply_request(request: &SandboxRequest) -> Result<(), SandboxError> {
    set_resource_limits(request)?;
    apply_landlock(request)?;
    apply_seccomp(request)
}

fn set_resource_limits(request: &SandboxRequest) -> Result<(), SandboxError> {
    let core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &core) } != 0 {
        return Err(SandboxError::Io(std::io::Error::last_os_error()));
    }
    if let Some(max_open_files) = request.spec.max_open_files {
        let nofile = libc::rlimit {
            rlim_cur: max_open_files,
            rlim_max: max_open_files,
        };
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &nofile) } != 0 {
            return Err(SandboxError::Io(std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

fn ensure_landlock_only_safe(request: &SandboxRequest) -> Result<(), SandboxError> {
    if request.spec.backend != SandboxBackend::LinuxLandlockSeccomp {
        return Ok(());
    }
    if !request.spec.deny_write_paths.is_empty() {
        return Err(SandboxError::Unsupported(
            "Landlock-only backend cannot enforce deny_write_paths; bubblewrap is required".into(),
        ));
    }
    for root in &request.spec.writable_roots {
        for entry in TOP_LEVEL_PROTECTED {
            let candidate = root.join(entry.name);
            if std::fs::symlink_metadata(&candidate).is_ok() {
                return Err(SandboxError::Unsupported(format!(
                    "Landlock-only backend cannot protect existing {} inside writable root; bubblewrap is required",
                    candidate.display()
                )));
            }
        }
    }
    Ok(())
}

fn apply_landlock(request: &SandboxRequest) -> Result<(), SandboxError> {
    ensure_landlock_only_safe(request)?;

    let kernel_abi = detected_landlock_abi();
    let Some(abi) = select_landlock_abi(kernel_abi) else {
        if request.spec.backend == SandboxBackend::LinuxBubblewrap {
            // Under bwrap, namespaces + read-only mounts + seccomp remain enforced
            // on kernels without Landlock ABI >= 4.
            return Ok(());
        }
        return Err(SandboxError::Landlock(format!(
            "Landlock ABI >= 4 is required (detected ABI {kernel_abi})"
        )));
    };

    let fs_access = AccessFs::from_write(abi);
    let net_access = AccessNet::from_all(abi);

    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(fs_access)
        .map_err(|error| SandboxError::Landlock(error.to_string()))?;
    if request.spec.network == NetworkPolicy::Deny {
        ruleset = ruleset
            .handle_access(net_access)
            .map_err(|error| SandboxError::Landlock(error.to_string()))?;
    }
    let mut created = ruleset
        .create()
        .map_err(|error| SandboxError::Landlock(error.to_string()))?;

    for root in &request.spec.writable_roots {
        let path = PathFd::new(root)
            .map_err(|error| SandboxError::Landlock(format!("{}: {error}", root.display())))?;
        created = created
            .add_rule(PathBeneath::new(path, fs_access))
            .map_err(|error| SandboxError::Landlock(error.to_string()))?;
    }
    for file in &request.spec.writable_files {
        let path = PathFd::new(file)
            .map_err(|error| SandboxError::Landlock(format!("{}: {error}", file.display())))?;
        let file_write = fs_access & AccessFs::from_file(abi);
        created = created
            .add_rule(PathBeneath::new(path, file_write))
            .map_err(|error| SandboxError::Landlock(error.to_string()))?;
    }
    // Under bwrap, shells/tools routinely open `/dev/null` for redirection.
    if request.spec.backend == SandboxBackend::LinuxBubblewrap {
        if let Ok(dev_null) = PathFd::new("/dev/null") {
            let file_write = fs_access & AccessFs::from_file(abi);
            created = created
                .add_rule(PathBeneath::new(dev_null, file_write))
                .map_err(|error| SandboxError::Landlock(error.to_string()))?;
        }
    }

    let status = created
        .restrict_self()
        .map_err(|error| SandboxError::Landlock(error.to_string()))?;
    if status.ruleset != RulesetStatus::FullyEnforced {
        return Err(SandboxError::Landlock(format!(
            "requested policy was not fully enforced: {:?}",
            status.ruleset
        )));
    }
    Ok(())
}

fn apply_seccomp(request: &SandboxRequest) -> Result<(), SandboxError> {
    let mut rules = BTreeMap::new();

    for syscall in dangerous_syscalls() {
        rules.insert(syscall, Vec::new());
    }

    // Block legacy TIOCSTI terminal injection ioctl unconditionally.
    rules.insert(
        libc::SYS_ioctl,
        vec![
            SeccompRule::new(vec![
                SeccompCondition::new(
                    1,
                    SeccompCmpArgLen::Dword,
                    SeccompCmpOp::Eq,
                    libc::TIOCSTI as u64,
                )
                .map_err(|error| SandboxError::Seccomp(error.to_string()))?,
            ])
            .map_err(|error| SandboxError::Seccomp(error.to_string()))?,
        ],
    );

    if request.spec.network == NetworkPolicy::Deny {
        // Decision 3 (Option A): default-deny network families including AF_UNIX,
        // AF_NETLINK, AF_VSOCK, AF_ALG, AF_INET, AF_INET6, and AF_PACKET.
        let denied_domains = [
            libc::AF_UNIX,
            libc::AF_INET,
            libc::AF_INET6,
            libc::AF_NETLINK,
            libc::AF_PACKET,
            libc::AF_VSOCK,
            libc::AF_ALG,
        ];
        let socket_rules = denied_domains
            .into_iter()
            .map(|domain| {
                SeccompRule::new(vec![
                    SeccompCondition::new(
                        0,
                        SeccompCmpArgLen::Dword,
                        SeccompCmpOp::Eq,
                        domain as u64,
                    )
                    .map_err(|error| SandboxError::Seccomp(error.to_string()))?,
                ])
                .map_err(|error| SandboxError::Seccomp(error.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        rules.insert(libc::SYS_socket, socket_rules.clone());
        rules.insert(libc::SYS_socketpair, socket_rules);
    }

    let arch = TargetArch::try_from(std::env::consts::ARCH)
        .map_err(|error| SandboxError::Seccomp(error.to_string()))?;
    let filter: seccompiler::BpfProgram = SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        arch,
    )
    .map_err(|error| SandboxError::Seccomp(error.to_string()))?
    .try_into()
    .map_err(|error: seccompiler::BackendError| SandboxError::Seccomp(error.to_string()))?;

    seccompiler::apply_filter(&filter).map_err(|error| SandboxError::Seccomp(error.to_string()))
}

fn dangerous_syscalls() -> Vec<i64> {
    vec![
        libc::SYS_bpf,
        libc::SYS_fsmount,
        libc::SYS_fsopen,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_io_uring_setup,
        libc::SYS_kexec_load,
        libc::SYS_keyctl,
        libc::SYS_mount,
        libc::SYS_move_mount,
        libc::SYS_open_by_handle_at,
        libc::SYS_open_tree,
        libc::SYS_perf_event_open,
        libc::SYS_pivot_root,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_ptrace,
        libc::SYS_reboot,
        libc::SYS_setns,
        libc::SYS_umount2,
        libc::SYS_unshare,
        libc::SYS_userfaultfd,
    ]
}

fn redirect_stdin_to_dev_null() -> Result<(), SandboxError> {
    let null = std::fs::OpenOptions::new().read(true).open("/dev/null")?;
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(SandboxError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

fn apply_child_env(raw_env: &[(String, String)]) -> Result<(), SandboxError> {
    let child_env = env::ChildEnv::from_pairs(raw_env).map_err(SandboxError::Unsupported)?;
    let existing_keys: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .collect();
    for key in existing_keys {
        unsafe {
            std::env::remove_var(&key);
        }
    }
    for (key, value) in child_env.into_pairs() {
        unsafe {
            std::env::set_var(&key, &value);
        }
    }
    Ok(())
}

fn exec_target(argv: &[String]) -> Result<(), SandboxError> {
    let program =
        CString::new(argv[0].as_bytes()).map_err(|error| SandboxError::Exec(error.to_string()))?;
    let args = argv
        .iter()
        .map(|arg| {
            CString::new(arg.as_bytes()).map_err(|error| SandboxError::Exec(error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut raw_args: Vec<*const libc::c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
    raw_args.push(std::ptr::null());

    unsafe {
        libc::execvp(program.as_ptr(), raw_args.as_ptr());
    }
    Err(SandboxError::Exec(
        std::io::Error::last_os_error().to_string(),
    ))
}
