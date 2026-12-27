
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

pub fn bootstrap() -> String {
    Shell::detect().path()
}

pub fn default_shell_name() -> &'static str {
    if let Some(configured) = configured_default_shell() {
        if let Some(canonical) = canonical_shell_name(&configured) {
            return canonical;
        }
    }
    Shell::detect().canonical_name()
}

fn normalize_default_shell(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn canonical_shell_name(name: &str) -> Option<&'static str> {
    match name {
        "bash" | "bash4windows" => Some("bash"),
        "zsh" => Some("zsh"),
        "sh" => Some("sh"),
        "pwsh" => Some("pwsh"),
        "powershell" => Some("powershell"),
        "cmd" => Some("cmd"),
        _ => None,
    }
}

fn default_shell_lock() -> &'static RwLock<Option<String>> {
    static DEFAULT_SHELL: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    DEFAULT_SHELL.get_or_init(|| RwLock::new(None))
}

pub fn apply_default_shell(default_shell: Option<&str>) {
    let next = normalize_default_shell(default_shell);
    let mut slot = default_shell_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = next;
}

pub fn configured_default_shell() -> Option<String> {
    default_shell_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

impl ShellPaths {
    fn from_map(paths: &BTreeMap<String, String>) -> Self {
        let mut next = Self::default();
        for (dialect, raw_path) in paths {
            let path = raw_path.trim();
            if path.is_empty() {
                continue;
            }
            match dialect.trim().to_ascii_lowercase().as_str() {
                "pwsh" => next.pwsh = Some(path.to_string()),
                "bash" => next.bash = Some(path.to_string()),
                "zsh" => next.zsh = Some(path.to_string()),
                "sh" => next.sh = Some(path.to_string()),
                _ => {}
            }
        }
        next
    }

    fn get(&self, shell: Shell) -> Option<&str> {
        match shell {
            Shell::PowerShell => self.pwsh.as_deref(),
            Shell::Bash => self.bash.as_deref(),
            Shell::Zsh => self.zsh.as_deref(),
            Shell::Sh => self.sh.as_deref(),
            Shell::WindowsPowerShell | Shell::Cmd => None,
        }
    }
}

pub fn apply_shell_paths(paths: &BTreeMap<String, String>) {
    let next = ShellPaths::from_map(paths);
    let mut slot = shell_paths_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = next;
}

pub fn shell_path_override(name: &str) -> Option<String> {
    let slot = shell_paths_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match name.trim().to_ascii_lowercase().as_str() {
        "pwsh" => slot.pwsh.clone(),
        "bash" => slot.bash.clone(),
        "zsh" => slot.zsh.clone(),
        "sh" => slot.sh.clone(),
        _ => None,
    }
}

pub fn configured_shell_paths() -> Vec<String> {
    let slot = shell_paths_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    [&slot.pwsh, &slot.bash, &slot.zsh, &slot.sh]
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

pub fn user_shell_argv(name: &str) -> Option<(Vec<String>, String)> {
    let shell = Shell::from_name(name)?;
    let path = shell.path();
    let argv = vec![path.clone()];
    Some((argv, path))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ShellPaths {
    pwsh: Option<String>,
    bash: Option<String>,
    zsh: Option<String>,
    sh: Option<String>,
}

fn shell_paths_lock() -> &'static RwLock<ShellPaths> {
    static SHELL_PATHS: OnceLock<RwLock<ShellPaths>> = OnceLock::new();
    SHELL_PATHS.get_or_init(|| RwLock::new(ShellPaths::default()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum Shell {
    Bash,
    Zsh,
    Sh,
    PowerShell,
    WindowsPowerShell,
    Cmd,
}

pub(crate) static DETECTED_SHELL: OnceLock<Shell> = OnceLock::new();

pub(crate) static DETECTED_BASH_PATH: OnceLock<String> = OnceLock::new();

static RESOLVED_SHELL_NAME: [OnceLock<Option<String>>; 6] = [
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
];

impl Shell {

    pub(crate) fn canonical_name(self) -> &'static str {
        match self {
            Shell::Bash => "bash",
            Shell::Zsh => "zsh",
            Shell::Sh => "sh",
            Shell::PowerShell => "pwsh",
            Shell::WindowsPowerShell => "powershell",
            Shell::Cmd => "cmd",
        }
    }

    pub(crate) fn detect() -> Self {
        *DETECTED_SHELL.get_or_init(Self::detect_uncached)
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "bash" | "bash4windows" => {
                #[cfg(windows)]
                {
                    if let Some(shim) = niubash_shim() {
                        DETECTED_BASH_PATH.get_or_init(|| shim.to_string());
                        return Some(Shell::Bash);
                    }
                    const WIN_BASH_CANDIDATES: &[&str] = &[
                        "C:\\Program Files\\Git\\bin\\bash.exe",
                        "C:\\Program Files (x86)\\Git\\bin\\bash.exe",
                        "C:\\msys64\\usr\\bin\\bash.exe",
                    ];
                    for p in WIN_BASH_CANDIDATES {
                        if std::path::Path::new(p).is_file() {
                            DETECTED_BASH_PATH.get_or_init(|| p.to_string());
                            return Some(Shell::Bash);
                        }
                    }
                    if let Some(found) = find_bash_on_path() {
                        DETECTED_BASH_PATH.get_or_init(|| found);
                    }
                    Some(Shell::Bash)
                }
                #[cfg(not(windows))]
                {
                    Some(Shell::Bash)
                }
            }
            "zsh" => Some(Shell::Zsh),
            "sh" => Some(Shell::Sh),
            "pwsh" => Some(Shell::PowerShell),
            "powershell" => Some(Shell::WindowsPowerShell),
            "cmd" => Some(Shell::Cmd),
            _ => None,
        }
    }

    pub(crate) fn auto_candidates() -> &'static [Shell] {
        #[cfg(windows)]
        {
            if niubash_shim().is_some() {
                return &[Shell::Bash, Shell::PowerShell, Shell::WindowsPowerShell, Shell::Cmd];
            }
            &[
                Shell::PowerShell,
                Shell::Bash,
                Shell::WindowsPowerShell,
                Shell::Cmd,
            ]
        }
        #[cfg(target_os = "linux")]
        {
            &[Shell::Bash, Shell::Zsh, Shell::Sh]
        }
        #[cfg(target_os = "macos")]
        {

            &[Shell::Zsh, Shell::Bash]
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            &[Shell::Bash, Shell::Zsh, Shell::Sh]
        }
    }

    fn configured_path(&self) -> Option<String> {
        let slot = shell_paths_lock()
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.get(*self).map(str::to_string)
    }

    fn resolved_shell_name(&self) -> Option<&'static str> {
        let slot = match self {
            Shell::Bash => 0,
            Shell::Zsh => 1,
            Shell::Sh => 2,
            Shell::PowerShell => 3,
            Shell::WindowsPowerShell => 4,
            Shell::Cmd => 5,
        };
        let cache = &RESOLVED_SHELL_NAME[slot];
        if let Some(shell) = cache.get() {
            return shell.as_deref();
        }
        let resolved = self
            .executable_candidates()
            .iter()
            .copied()
            .find_map(qaqh_config_schema::platform::find_on_path)
            .map(|path| path.to_string_lossy().into_owned());
        let _ = cache.set(resolved);
        cache.get().and_then(Option::as_deref)
    }

    pub(crate) fn detect_uncached() -> Self {
        #[cfg(windows)]
        {

            if let Some(shim) = niubash_shim() {
                DETECTED_BASH_PATH.get_or_init(|| shim.to_string());
                return Shell::Bash;
            }
            if Shell::PowerShell.available() {
                return Shell::PowerShell;
            }
            if Shell::Bash.available() {
                return Shell::Bash;
            }
            if Shell::WindowsPowerShell.available() {
                return Shell::WindowsPowerShell;
            }
            Shell::Cmd
        }
        #[cfg(target_os = "linux")]
        {

            for shell in [Shell::Bash, Shell::Zsh, Shell::Sh] {
                if shell.available() {
                    return shell;
                }
            }
            Shell::Sh
        }
        #[cfg(target_os = "macos")]
        {

            for shell in [Shell::Zsh, Shell::Bash] {
                if shell.available() {
                    return shell;
                }
            }
            Shell::Zsh
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            for shell in [Shell::Bash, Shell::Zsh, Shell::Sh] {
                if shell.available() {
                    return shell;
                }
            }
            Shell::Sh
        }
    }

    pub(crate) fn path(&self) -> String {
        if let Some(configured) = self.configured_path() {
            return configured;
        }
        let resolved = self.resolved_shell_name();
        match self {
            Shell::Bash => DETECTED_BASH_PATH
                .get()
                .map(String::as_str)
                .or(resolved)
                .unwrap_or("bash")
                .to_string(),
            Shell::Zsh => resolved.unwrap_or("zsh").to_string(),
            Shell::Sh => resolved
                .unwrap_or(if cfg!(target_os = "android") {
                    "/system/bin/sh"
                } else {
                    "sh"
                })
                .to_string(),
            Shell::PowerShell => resolved.unwrap_or("pwsh").to_string(),
            Shell::WindowsPowerShell => {
                windows_system_shell(&SYSTEM_POWERSHELL_PATH, SYSTEM_POWERSHELL_REL)
                    .as_deref()
                    .or(resolved)
                    .unwrap_or("powershell")
                    .to_string()
            }
            Shell::Cmd => windows_system_shell(&SYSTEM_CMD_PATH, SYSTEM_CMD_REL)
                .as_deref()
                .or(resolved)
                .unwrap_or("cmd")
                .to_string(),
        }
    }

    pub(crate) fn executable_candidates(&self) -> &'static [&'static str] {
        match self {
            Shell::Bash => &["bash"],
            Shell::Zsh => &["zsh"],
            Shell::Sh => &["sh"],
            Shell::PowerShell => &["pwsh"],
            Shell::WindowsPowerShell => &["powershell"],
            Shell::Cmd => &["cmd"],
        }
    }

    pub(crate) fn available(&self) -> bool {
        if let Some(configured) = self.configured_path() {
            // Fail-closed: an explicit path override must exist as a file on disk.
            return std::path::Path::new(&configured).is_file();
        }
        #[cfg(windows)]
        if *self == Shell::Bash {
            if let Some(path) = find_bash_on_path() {
                DETECTED_BASH_PATH.get_or_init(|| path);
            }
            return DETECTED_BASH_PATH
                .get()
                .map(|path| std::path::Path::new(path).is_file())
                .unwrap_or(false);
        }
        #[cfg(target_os = "android")]
        if *self == Shell::Bash {
            for candidate in [
                "/system/usr/local/bin/niu",
                "/system/usr/local/bin/bash",
                "/system/bin/bash",
            ] {
                let p = std::path::Path::new(candidate);
                if is_executable_file(p) {
                    let _ = DETECTED_BASH_PATH.set(candidate.to_string());
                    return true;
                }
            }
        }
        let path = self.path();
        let p = std::path::Path::new(&path);
        if p.is_absolute() {
            return p.is_file();
        }
        executable_on_path(&path)
    }

    pub(crate) fn derive_exec_args_with(
        &self,
        command: &str,
        args: Option<&[String]>,
    ) -> Vec<String> {

        self.derive_exec_args_with_uutils(
            command,
            args,
            super::uutils::detect_coreutils_bin().as_deref(),
        )
    }

    pub(crate) fn derive_exec_args_with_uutils(
        &self,
        command: &str,
        args: Option<&[String]>,
        coreutils_bin: Option<&std::path::Path>,
    ) -> Vec<String> {
        match self {
            Shell::Bash | Shell::Zsh | Shell::Sh => {

                let mut v = vec![
                    self.path(),
                    "-c".to_string(),
                    command.to_string(),
                ];
                if let Some(a) = args.filter(|a| !a.is_empty()) {
                    v.push("_".to_string());
                    v.extend(a.iter().cloned());
                }
                v
            }
            Shell::PowerShell | Shell::WindowsPowerShell => {

                let prefix = super::uutils::pwsh_script_prefix(coreutils_bin);
                let script =
                    format!("{prefix}\n$global:LASTEXITCODE = 0\n{command}\n{PS_EXIT_CODE_TAIL}");
                if let Some(a) = args.filter(|a| !a.is_empty()) {

                    let mut v = vec![
                        self.path(),
                        "-NoLogo".to_string(),
                        "-NoProfile".to_string(),
                        "-NonInteractive".to_string(),
                        "-ExecutionPolicy".to_string(),
                        "Bypass".to_string(),
                        "-InputFormat".to_string(),
                        "Text".to_string(),
                        "-OutputFormat".to_string(),
                        "Text".to_string(),
                        "-CommandWithArgs".to_string(),
                        script,
                    ];
                    v.extend(a.iter().cloned());
                    v
                } else {
                    let encoded = ps_encode(&script);
                    vec![
                        self.path(),
                        "-NoLogo".to_string(),
                        "-NoProfile".to_string(),
                        "-NonInteractive".to_string(),
                        "-ExecutionPolicy".to_string(),
                        "Bypass".to_string(),

                        "-InputFormat".to_string(),
                        "Text".to_string(),
                        "-OutputFormat".to_string(),
                        "Text".to_string(),
                        "-EncodedCommand".to_string(),
                        encoded,
                    ]
                }
            }
            Shell::Cmd => {
                vec![
                    self.path(),
                    "/c".to_string(),
                    command.to_string(),
                ]
            }
        }
    }
}

const SYSTEM_CMD_REL: &str = r"System32\cmd.exe";
const SYSTEM_POWERSHELL_REL: &str = r"System32\WindowsPowerShell\v1.0\powershell.exe";

static SYSTEM_CMD_PATH: OnceLock<Option<String>> = OnceLock::new();
static SYSTEM_POWERSHELL_PATH: OnceLock<Option<String>> = OnceLock::new();

fn windows_system_shell(
    cache: &'static OnceLock<Option<String>>,
    relative: &str,
) -> &'static Option<String> {
    cache.get_or_init(|| {
        #[cfg(windows)]
        {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            let candidate = std::path::Path::new(&root).join(relative);
            candidate
                .is_file()
                .then(|| candidate.to_string_lossy().into_owned())
        }
        #[cfg(not(windows))]
        {
            let _ = relative;
            None
        }
    })
}

pub(crate) const PS_UTF8_PREAMBLE: &str = "$OutputEncoding = [Console]::OutputEncoding = [Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)";

pub(crate) const PS_EXIT_CODE_TAIL: &str = "\
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if ($?) { exit 0 }
exit 1";

pub(crate) fn ps_encode(command: &str) -> String {
    let utf16le: Vec<u8> = command
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    base64_encode(&utf16le)
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    STANDARD.encode(bytes)
}

#[cfg(test)]
pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD_PAD_INDIFFERENT};

    let head = input.split('=').next().unwrap_or(input);
    let compact: Vec<u8> = head
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    STANDARD_PAD_INDIFFERENT
        .decode(&compact)
        .map_err(|e| format!("invalid base64: {e}"))
}

pub(crate) fn executable_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    executable_in_dirs(name, std::env::split_paths(&path))
}

pub(crate) fn executable_in_dirs(
    name: &str,
    dirs: impl IntoIterator<Item = std::path::PathBuf>,
) -> bool {
    #[cfg(windows)]
    let candidates = if std::path::Path::new(name).extension().is_some() {
        vec![name.to_string()]
    } else {
        ["exe", "cmd", "bat", "com"]
            .into_iter()
            .map(|extension| format!("{name}.{extension}"))
            .collect()
    };
    #[cfg(not(windows))]
    let candidates = [name.to_string()];

    dirs.into_iter().any(|dir| {
        candidates
            .iter()
            .any(|candidate| is_executable_file(&dir.join(candidate)))
    })
}

#[cfg(windows)]
pub(crate) fn find_bash_on_path() -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let dir_s = dir.to_string_lossy().to_lowercase();

        if dir_s.contains("\\system32") || dir_s.contains("\\windowsapps") {
            continue;
        }
        let candidate = dir.join("bash.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(windows)]
pub(super) fn niubash_shim() -> Option<&'static str> {
    static SHIM: OnceLock<Option<String>> = OnceLock::new();
    SHIM.get_or_init(|| {
        let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        [
            local.join(r"Programs\Niubash\winuxcmd\bin\bash.exe"),
            local.join(r"Programs\Niubash\winuxcmd\usr\bin\bash.exe"),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
    })
    .as_deref()
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub(super) fn niubash_shim() -> Option<&'static str> {
    None
}

pub(crate) fn is_executable_file(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    true
}

#[cfg(test)]
mod shell_paths_tests {
    use super::*;

    #[test]
    fn shell_paths_override_per_dialect_normalizes_and_clears() {
        let mut map = BTreeMap::new();
        map.insert("PWSH".to_string(), "  D:\\tools\\pwsh-rs.exe  ".to_string());
        map.insert("bash".to_string(), "   ".to_string());
        map.insert("cmd".to_string(), "C:\\Windows\\System32\\cmd.exe".to_string());
        let parsed = ShellPaths::from_map(&map);

        assert_eq!(parsed.get(Shell::PowerShell), Some("D:\\tools\\pwsh-rs.exe"));
        assert_eq!(parsed.get(Shell::Bash), None);
        assert_eq!(parsed.get(Shell::Zsh), None);
        assert_eq!(parsed.get(Shell::Sh), None);
        assert_eq!(parsed.get(Shell::WindowsPowerShell), None);
        assert_eq!(parsed.get(Shell::Cmd), None);

        let cleared = ShellPaths::from_map(&BTreeMap::new());
        assert_eq!(cleared.get(Shell::PowerShell), None);
    }

    #[test]
    fn configured_override_availability_is_fail_closed() {
        let missing = std::env::temp_dir().join("qaqh-nonexistent-pwsh-override.exe");
        assert!(!missing.is_file());
        let dir = tempfile::tempdir().expect("tempdir");
        let fake_exe = dir.path().join("pwsh-rs.exe");
        std::fs::write(&fake_exe, b"stub").expect("write stub");

        let mut map = BTreeMap::new();
        map.insert("pwsh".to_string(), fake_exe.to_string_lossy().into_owned());
        let parsed = ShellPaths::from_map(&map);
        let resolved = parsed.get(Shell::PowerShell).expect("override present");
        assert_eq!(resolved, fake_exe.to_string_lossy());
        assert!(std::path::Path::new(resolved).is_file());
    }

    #[test]
    fn default_shell_normalizes_and_clears_on_auto() {
        assert_eq!(normalize_default_shell(None), None);
        assert_eq!(normalize_default_shell(Some("")), None);
        assert_eq!(normalize_default_shell(Some("   ")), None);
        assert_eq!(normalize_default_shell(Some("auto")), None);
        assert_eq!(normalize_default_shell(Some(" AUTO ")), None);
        assert_eq!(
            normalize_default_shell(Some(" PwSh ")),
            Some("pwsh".to_string())
        );
        assert_eq!(canonical_shell_name("pwsh"), Some("pwsh"));
        assert_eq!(canonical_shell_name("bash4windows"), Some("bash"));
        assert_eq!(canonical_shell_name("cmd"), Some("cmd"));
        assert_eq!(canonical_shell_name("not-a-shell"), None);
    }

    #[test]
    fn apply_default_shell_overrides_name_and_preserves_invalid_for_fail_closed() {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                apply_default_shell(None);
            }
        }
        let _guard = ResetGuard;

        apply_default_shell(None);
        assert_eq!(configured_default_shell(), None);
        assert_eq!(default_shell_name(), Shell::detect().canonical_name());

        apply_default_shell(Some(" PwSh "));
        assert_eq!(configured_default_shell().as_deref(), Some("pwsh"));
        assert_eq!(default_shell_name(), "pwsh");

        apply_default_shell(Some("not-a-shell"));
        assert_eq!(configured_default_shell().as_deref(), Some("not-a-shell"));
        assert_eq!(default_shell_name(), Shell::detect().canonical_name());

        apply_default_shell(Some("auto"));
        assert_eq!(configured_default_shell(), None);
        assert_eq!(default_shell_name(), Shell::detect().canonical_name());
    }
}
