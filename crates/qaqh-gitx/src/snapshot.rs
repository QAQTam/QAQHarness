
use std::path::Path;

use qaqh_core_vocab::GitSnapshot;

use crate::error::Result;
use crate::git;

pub fn build(source_root: &Path) -> Result<GitSnapshot> {
    git::verify_repository(source_root)?;
    let head_sha = git::rev_parse_commit(source_root, "HEAD").ok();
    let branch = git::current_branch(source_root);

    let detached = branch.is_none() && head_sha.is_some();
    let dirty = git::is_dirty(source_root)?;
    Ok(GitSnapshot {
        source_root: source_root.to_string_lossy().into_owned(),
        branch,
        head_sha,
        detached,
        dirty,
    })
}
