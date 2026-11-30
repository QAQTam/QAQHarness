
use qaqh_config::policy::{NetworkPolicy, SandboxBackend, SandboxSpec};
use crate::win::policy::{IsolationKind, NetworkPolicy as SbxNetworkPolicy, SbxPolicy};

pub fn redirect_promoted() -> bool {
    !matches!(
        std::env::var("QAQH_SBX_REDIRECT").as_deref(),
        Ok("0") | Ok("false")
    )
}

pub fn map_policy(spec: &SandboxSpec) -> SbxPolicy {
    let resolved_redirect = matches!(
        resolve_windows_backend(spec),
        Ok(Some(SandboxBackend::WindowsRedirect))
    ) || spec.redirect;
    let mut deny_write_paths = spec.deny_write_paths.clone();
    if let Some(ws) = &spec.workspace_root {
        for protected in [
            ws.join(".git").join("hooks"),
            ws.join(".qaqh").join("skills"),
        ] {
            if protected.exists() && !deny_write_paths.contains(&protected) {
                deny_write_paths.push(protected);
            }
        }
    }
    SbxPolicy {
        writable_roots: spec.writable_roots.clone(),
        writable_files: spec.writable_files.clone(),
        deny_write_paths,
        network: match spec.network {
            NetworkPolicy::Deny => SbxNetworkPolicy::Deny,
            NetworkPolicy::Allow => SbxNetworkPolicy::Allow,
        },
        isolation: IsolationKind::Token,
        readable_roots: Vec::new(),
        capabilities: Vec::new(),
        writable_registry_keys: Vec::new(),
        redirect: resolved_redirect,
    }
}

pub fn resolve_windows_backend(spec: &SandboxSpec) -> Result<Option<SandboxBackend>, String> {
    if !spec.enabled {
        return Ok(None);
    }
    match spec.backend {
        SandboxBackend::WindowsToken => Ok(Some(SandboxBackend::WindowsToken)),
        SandboxBackend::Auto => {
            if redirect_promoted()
                && let Some(ws) = &spec.workspace_root
                && ws.is_dir()
                && crate::win::projfs::available()
            {
                return Ok(Some(SandboxBackend::WindowsRedirect));
            }
            Ok(Some(SandboxBackend::WindowsToken))
        }
        SandboxBackend::WindowsRedirect => {
            let Some(ws) = &spec.workspace_root else {
                return Err(
                    "WindowsRedirect requires workspace_root (redirect store = workspace root)"
                        .into(),
                );
            };
            if !ws.is_dir() {
                return Err(format!(
                    "WindowsRedirect workspace_root does not exist: {}",
                    ws.display()
                ));
            }
            if !crate::win::projfs::available() {
                return Err("WindowsRedirect requires ProjFS. Enable once (admin): \
                     DISM /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart"
                    .into());
            }
            Ok(Some(SandboxBackend::WindowsRedirect))
        }
        _ => Ok(None),
    }
}

pub fn policy_json_for_exec(spec: &SandboxSpec) -> Option<String> {
    let policy = map_policy(spec);
    serde_json::to_string(&policy)
        .map_err(|error| {
            log::error!(target: "qaqh_sandbox", "serialize sbx policy: {error}");
            error
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn workspace_write_maps_roots_and_defaults() {
        let spec = SandboxSpec::workspace_write(PathBuf::from("E:/ws"));
        let policy = map_policy(&spec);
        assert_eq!(policy.writable_roots, vec![PathBuf::from("E:/ws")]);
        assert_eq!(policy.isolation, IsolationKind::Token);
        assert!(!policy.redirect);
        assert!(policy.capabilities.is_empty());
    }

    #[test]
    fn explicit_windows_backends_map_fields() {
        let mut spec = SandboxSpec::workspace_write(PathBuf::from("E:/ws"));
        spec.backend = SandboxBackend::WindowsRedirect;
        spec.redirect = true;
        spec.writable_files = vec![PathBuf::from("E:/ws/config.toml")];
        spec.deny_write_paths = vec![PathBuf::from("E:/ws/.git")];
        let policy = map_policy(&spec);
        assert!(policy.redirect);
        assert_eq!(policy.writable_files, spec.writable_files);
        assert_eq!(policy.deny_write_paths, spec.deny_write_paths);
    }

    #[test]
    fn redirect_without_workspace_fails_closed() {
        let mut spec = SandboxSpec::workspace_write(PathBuf::from("E:/ws"));
        spec.workspace_root = None;
        spec.backend = SandboxBackend::WindowsRedirect;
        assert!(resolve_windows_backend(&spec).is_err());
        spec.backend = SandboxBackend::WindowsToken;
        assert!(resolve_windows_backend(&spec).is_ok());
        spec.backend = SandboxBackend::Auto;
        assert_eq!(
            resolve_windows_backend(&spec).expect("auto falls back to WindowsToken"),
            Some(SandboxBackend::WindowsToken)
        );
    }

    #[test]
    fn auto_promotes_to_redirect_when_projfs_available() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let spec = SandboxSpec::workspace_write(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let resolved = resolve_windows_backend(&spec).expect("promotion must not fail closed");
        if crate::win::projfs::available() {
            assert_eq!(resolved, Some(SandboxBackend::WindowsRedirect));
        } else {
            assert_eq!(resolved, Some(SandboxBackend::WindowsToken));
        }
    }

    #[test]
    fn auto_promotion_can_be_opted_out() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());

        unsafe { std::env::set_var("QAQH_SBX_REDIRECT", "0") };
        let spec = SandboxSpec::workspace_write(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        assert_eq!(
            resolve_windows_backend(&spec).expect("auto"),
            Some(SandboxBackend::WindowsToken)
        );

        unsafe { std::env::remove_var("QAQH_SBX_REDIRECT") };
    }
}
