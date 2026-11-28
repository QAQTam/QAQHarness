//! `GitSnapshot` 读模型构造（ADR-0041 决策 7 的 wire 面）。
//!
//! 类型取自 `qaqh-core-vocab`（v4.10 P5-1 依赖清零后的最小消费面词表）；
//! 本模块只负责把 git CLI 的结果翻译成读模型形状。

use std::path::Path;

use qaqh_core_vocab::GitSnapshot;

use crate::error::Result;
use crate::git;

/// 采集 source_root 的 git 快照（branch/head/dirty）。
pub fn build(source_root: &Path) -> Result<GitSnapshot> {
    git::verify_repository(source_root)?;
    let head_sha = git::rev_parse_commit(source_root, "HEAD").ok();
    let branch = git::current_branch(source_root);
    // 有提交但无分支名 = detached HEAD。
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
