
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    Deny,
    Allow,
}

impl NetworkPolicy {
    fn deny() -> Self {
        NetworkPolicy::Deny
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum IsolationKind {

    #[serde(rename = "token")]
    #[default]
    Token,

    #[serde(rename = "appcontainer")]
    AppContainer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbxPolicy {
    #[serde(default)]
    pub writable_roots: Vec<PathBuf>,
    #[serde(default)]
    pub writable_files: Vec<PathBuf>,
    #[serde(default)]
    pub deny_write_paths: Vec<PathBuf>,
    #[serde(default = "NetworkPolicy::deny")]
    pub network: NetworkPolicy,
    #[serde(default)]
    pub isolation: IsolationKind,
    #[serde(default)]
    pub readable_roots: Vec<PathBuf>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub writable_registry_keys: Vec<String>,
    #[serde(default)]
    pub redirect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precreate {
    None,
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AceMode {

    Allow,

    Deny,

    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AceTarget {

    File,

    Registry,
}

#[derive(Debug, Clone)]
pub struct AceOp {
    pub path: PathBuf,
    pub mode: AceMode,
    pub sid: Vec<u8>,

    pub inherit_tree: bool,
    pub precreate: Precreate,

    pub full_mask: bool,

    pub kind: AceTarget,
}

pub fn build_ace_plan(policy: &SbxPolicy, sid: &[u8]) -> Vec<AceOp> {
    let mut ops = Vec::new();

    let full_mask = policy.isolation == IsolationKind::AppContainer;
    for p in &policy.deny_write_paths {
        ops.push(AceOp {
            path: p.clone(),
            mode: AceMode::Deny,
            sid: sid.to_vec(),
            inherit_tree: true,
            precreate: Precreate::Dir,
            full_mask: false,
            kind: AceTarget::File,
        });
    }
    for p in &policy.writable_roots {
        ops.push(AceOp {
            path: p.clone(),
            mode: AceMode::Allow,
            sid: sid.to_vec(),
            inherit_tree: true,
            precreate: Precreate::Dir,
            full_mask,
            kind: AceTarget::File,
        });
    }
    for p in &policy.writable_files {
        ops.push(AceOp {
            path: p.clone(),
            mode: AceMode::Allow,
            sid: sid.to_vec(),
            inherit_tree: false,
            precreate: Precreate::File,
            full_mask,
            kind: AceTarget::File,
        });
    }
    for p in &policy.readable_roots {
        ops.push(AceOp {
            path: p.clone(),
            mode: AceMode::Read,
            sid: sid.to_vec(),
            inherit_tree: true,
            precreate: Precreate::None,
            full_mask: false,
            kind: AceTarget::File,
        });
    }
    for p in &policy.writable_registry_keys {
        ops.push(AceOp {
            path: PathBuf::from(p),
            mode: AceMode::Allow,
            sid: sid.to_vec(),

            inherit_tree: true,

            precreate: Precreate::Dir,
            full_mask,
            kind: AceTarget::Registry,
        });
    }
    ops
}

impl AceMode {

    pub fn required_mask(self) -> u32 {
        match self {
            AceMode::Allow | AceMode::Deny => crate::win::acl::WRITE_MASK,
            AceMode::Read => crate::win::acl::READ_MASK,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_shape() {
        let policy = SbxPolicy {
            writable_roots: vec![PathBuf::from("C:\\ws\\target")],
            writable_files: vec![PathBuf::from("C:\\ws\\a.txt")],
            deny_write_paths: vec![PathBuf::from("C:\\ws\\.git")],
            network: NetworkPolicy::Deny,
            isolation: IsolationKind::Token,
            readable_roots: vec![PathBuf::from("C:\\sdk")],
            capabilities: vec![],
            writable_registry_keys: vec!["HKCU\\Software\\sbx".into()],
            redirect: false,
        };
        let ops = build_ace_plan(&policy, &[1, 2]);
        assert_eq!(ops.len(), 5);
        assert_eq!(ops[0].mode, AceMode::Deny);
        assert_eq!(ops[0].inherit_tree, true);
        assert_eq!(ops[0].precreate, Precreate::Dir);
        assert_eq!(ops[1].mode, AceMode::Allow);
        assert_eq!(ops[2].inherit_tree, false);
        assert_eq!(ops[2].precreate, Precreate::File);
        assert_eq!(ops[3].mode, AceMode::Read);
        assert_eq!(ops[3].precreate, Precreate::None);
        assert!(!ops[1].full_mask, "token 后端窄掩码即可");

        assert_eq!(ops[4].kind, AceTarget::Registry);
        assert_eq!(ops[4].mode, AceMode::Allow);
        assert_eq!(ops[4].inherit_tree, true);
        assert_eq!(ops[4].precreate, Precreate::Dir);
        let mut policy_ac = policy.clone();
        policy_ac.isolation = IsolationKind::AppContainer;
        for op in build_ace_plan(&policy_ac, &[1, 2])
            .iter()
            .filter(|o| o.mode == AceMode::Allow)
        {
            assert!(op.full_mask, "appcontainer 后端 Allow 目标必须用 FULL 掩码");
        }
    }

    #[test]
    fn json_contract() {
        let json = r#"{
            "writable_roots": ["C:\\ws\\target"],
            "writable_files": ["C:\\ws\\a.txt"],
            "deny_write_paths": ["C:\\ws\\.git"],
            "network": "deny"
        }"#;
        let p: SbxPolicy = serde_json::from_str(json).unwrap();
        assert_eq!(p.writable_roots.len(), 1);
        assert_eq!(
            p.isolation,
            IsolationKind::Token,
            "缺省隔离 = token(向后兼容)"
        );

        let p2: SbxPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(p2.network, NetworkPolicy::Deny);
        assert!(p2.writable_roots.is_empty());
        assert!(p2.readable_roots.is_empty());
        assert!(p2.capabilities.is_empty());
        assert!(p2.writable_registry_keys.is_empty());
        assert!(!p2.redirect, "缺省关闭重定向(向后兼容)");

        let p3: SbxPolicy = serde_json::from_str(
            r#"{"isolation":"appcontainer","readable_roots":["C:\\sdk"],"network":"deny","capabilities":["internetClient","S-1-15-3-2"]}"#,
        )
        .unwrap();
        assert_eq!(p3.isolation, IsolationKind::AppContainer);
        assert_eq!(p3.readable_roots.len(), 1);
        assert_eq!(p3.capabilities, vec!["internetClient", "S-1-15-3-2"]);

        let p4: SbxPolicy = serde_json::from_str(
            r#"{"writable_registry_keys":["HKCU\\Software\\sbx","HKEY_CURRENT_USER\\Software\\x"]}"#,
        )
        .unwrap();
        assert_eq!(p4.writable_registry_keys.len(), 2);
    }
}
