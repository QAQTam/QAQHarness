
use std::io;
use std::path::Path;

use crate::win::acl;
use crate::win::policy::{AceMode, AceOp, AceTarget, Precreate, SbxPolicy};
use crate::win::projfs;

#[derive(Debug, Clone)]
pub struct ViewOp {
    pub op: AceOp,
    pub rel: String,
}

#[derive(Debug, Clone, Default)]
pub struct SplitPlan {
    pub view: Vec<ViewOp>,
    pub inplace: Vec<AceOp>,
}

pub fn workspace_rel(workspace: &Path, p: &Path) -> Option<String> {
    let ws = crate::win::nt::normalize(workspace.to_string_lossy().as_ref()).ok()?;
    let np = crate::win::nt::normalize(p.to_string_lossy().as_ref()).ok()?;
    let rel = if np == ws {
        String::new()
    } else {
        let prefix = format!("{ws}\\");
        np.strip_prefix(&prefix)?.to_string()
    };
    Some(rel)
}

pub fn split_plan(
    policy: &SbxPolicy,
    sid: &[u8],
    workspace: &Path,
    view_root: &Path,
) -> io::Result<SplitPlan> {
    let mut out = SplitPlan::default();
    for mut op in crate::win::policy::build_ace_plan(policy, sid) {
        if op.kind != AceTarget::File {
            out.inplace.push(op);
            continue;
        }
        match workspace_rel(workspace, &op.path) {
            Some(rel) => {
                let mut view_path = view_root.to_path_buf();
                if !rel.is_empty() {
                    view_path.push(rel.replace('/', "\\"));
                }
                op.path = view_path;

                if op.mode == AceMode::Allow {
                    op.full_mask = true;
                }
                out.view.push(ViewOp { op, rel });
            }
            None => out.inplace.push(op),
        }
    }
    Ok(out)
}

pub struct Turn {
    view: projfs::View,
}

impl Turn {
    pub fn view(&self) -> &projfs::View {
        &self.view
    }

    pub fn root(&self) -> &Path {
        self.view.root()
    }

    pub fn diff(&self) -> io::Result<Vec<projfs::Change>> {
        self.view.diff()
    }

    pub fn merge(&self) -> io::Result<projfs::Report> {
        self.view.merge_with(projfs::MergePolicy::ConfirmDeletions)
    }

    pub fn merge_with(&self, policy: projfs::MergePolicy) -> io::Result<projfs::Report> {
        self.view.merge_with(policy)
    }

    pub fn discard(&self) -> io::Result<projfs::Report> {
        self.view.discard()
    }

    pub fn take_notifications(&self) -> Vec<projfs::Notification> {
        self.view.take_notifications()
    }

    pub fn debug_apply_view_op(&self, v: &ViewOp) -> io::Result<()> {
        apply_view_op(&self.view, v)
    }
}

pub fn prepare_turn(store: &Path, view_root: &Path, view_ops: &[ViewOp]) -> io::Result<Turn> {
    let view = projfs::View::start(store, view_root)
        .map_err(|e| io::Error::other(format!("view start: {e}")))?;

    view.materialize_tree()?;

    let user_sid = crate::win::token::process_user_sid().map_err(io::Error::other)?;
    acl::add_ace_protected(
        view_root,
        &user_sid,
        crate::win::policy::AceMode::Allow,
        true,
        acl::FULL_MASK,
    )
    .map_err(|e| io::Error::other(format!("view root protected dacl: {e}")))?;
    for v in view_ops {
        apply_view_op(&view, v)
            .map_err(|e| io::Error::other(format!("view op {}: {e}", v.op.path.display())))?;
    }
    Ok(Turn { view })
}

fn ensure_view_dir_chain(view: &projfs::View, rel_dir: &str) -> io::Result<()> {
    let mut acc = String::new();
    for comp in rel_dir.split('\\').filter(|s| !s.is_empty()) {
        acc = if acc.is_empty() {
            comp.to_string()
        } else {
            format!("{acc}\\{comp}")
        };
        let p = view.root().join(&acc);
        if p.exists() {
            let _ = std::fs::read_dir(&p)?;
        } else {
            std::fs::create_dir(&p)?;
        }
    }
    Ok(())
}

fn apply_view_op(view: &projfs::View, v: &ViewOp) -> io::Result<()> {
    let op = &v.op;
    let target = view.root().join(&v.rel);
    match op.precreate {
        Precreate::Dir if !target.exists() => ensure_view_dir_chain(view, &v.rel)?,
        Precreate::File => {
            if view.store().join(&v.rel).is_file() {

                let _ = std::fs::read(&target)?;
            } else if !target.exists() {

                if let Some(parent) = v.rel.rsplit_once('\\').map(|(p, _)| p) {
                    ensure_view_dir_chain(view, parent)?;
                }
                std::fs::File::create(&target)?;
            }
        }
        _ => {}
    }
    if !target.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("view ace target missing: {}", op.path.display()),
        ));
    }
    let mask = if op.full_mask {
        acl::FULL_MASK
    } else {
        op.mode.required_mask()
    };
    acl::add_ace_with_mask(&op.path, &op.sid, op.mode, op.inherit_tree, mask)
        .map(|_| ())
        .map_err(|e| io::Error::other(format!("view add_ace {}: {e}", op.path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SbxPolicy {
        serde_json::from_str(
            r#"{
                "writable_roots": ["C:\\ws\\target", "C:\\out"],
                "writable_files": ["C:\\ws\\a.txt"],
                "deny_write_paths": ["C:\\ws\\.git"],
                "writable_registry_keys": ["HKCU\\Software\\sbx"]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn split_maps_workspace_paths_into_view() {
        let p = policy();
        let split = split_plan(&p, &[1, 2], Path::new("C:\\ws"), Path::new("C:\\view")).unwrap();
        let rels: Vec<&str> = split.view.iter().map(|v| v.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![".git", "target", "a.txt"],
            "工作区内 → 视图(按策略序)"
        );

        assert_eq!(
            split.view[0].op.path,
            std::path::PathBuf::from("C:\\view\\.git")
        );
        assert_eq!(
            split.view[1].op.path,
            std::path::PathBuf::from("C:\\view\\target")
        );
        assert_eq!(
            split.view[2].op.path,
            std::path::PathBuf::from("C:\\view\\a.txt")
        );

        for v in &split.view {
            if v.op.mode == AceMode::Allow {
                assert!(v.op.full_mask);
            }
        }

        let inplace_paths: Vec<String> = split
            .inplace
            .iter()
            .map(|o| o.path.display().to_string())
            .collect();
        assert_eq!(inplace_paths, vec!["C:\\out", "HKCU\\Software\\sbx"]);
    }

    #[test]
    fn split_is_case_insensitive_and_normalizes_separators() {
        let p = policy();
        let split = split_plan(&p, &[1, 2], Path::new("c:/WS"), Path::new("C:\\view")).unwrap();
        let rels: Vec<&str> = split.view.iter().map(|v| v.rel.as_str()).collect();
        assert_eq!(rels, vec![".git", "target", "a.txt"], "大小写/正斜杠归一");
    }

    #[test]
    fn workspace_rel_shapes() {
        assert_eq!(
            workspace_rel(Path::new("C:\\ws"), Path::new("C:\\ws\\sub\\f.txt")).as_deref(),
            Some("sub\\f.txt")
        );
        assert_eq!(
            workspace_rel(Path::new("C:\\ws"), Path::new("C:\\ws")).as_deref(),
            Some("")
        );
        assert_eq!(
            workspace_rel(Path::new("C:\\ws"), Path::new("C:\\ws2\\f")),
            None
        );
        assert_eq!(
            workspace_rel(Path::new("C:\\ws"), Path::new("C:\\other\\f")),
            None
        );
        assert_eq!(
            workspace_rel(Path::new("C:\\ws\\"), Path::new("c:/ws/x")).as_deref(),
            Some("x")
        );
    }
}
