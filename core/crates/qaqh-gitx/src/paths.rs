
use std::path::PathBuf;

pub const SLUG_MAX_LEN: usize = 40;

const WINDOWS_RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[must_use]
pub fn slugify_branch(branch: &str) -> String {
    let mut slug = String::with_capacity(branch.len());
    let mut last_dash = false;
    for ch in branch.chars() {
        let mapped = if ch == '/' || ch == '\\' || ch.is_whitespace() {
            Some('-')
        } else if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            Some(ch)
        } else {

            Some('-')
        };
        let mapped = mapped.unwrap_or('-');
        if mapped == '-' && last_dash {
            continue;
        }
        last_dash = mapped == '-';
        slug.push(mapped);
    }
    let trimmed = slug.trim_matches(['-', '.', ' ']);
    let mut slug = trimmed.chars().take(SLUG_MAX_LEN).collect::<String>();

    let trimmed_again = slug.trim_matches(['-', '.', ' ']);
    slug = trimmed_again.to_string();

    let stem = slug.split('.').next().unwrap_or(slug.as_str());
    if WINDOWS_RESERVED.contains(&stem.to_lowercase().as_str()) {
        slug = format!("wt-{slug}");
    }
    if slug.is_empty() {
        slug = "worktree".to_string();
    }
    slug
}

#[must_use]
pub fn new_collision_suffix() -> String {
    uuid::Uuid::now_v7()
        .simple()
        .to_string()
        .chars()
        .take(4)
        .collect()
}

#[must_use]
pub fn worktree_base_dir(source_root: &std::path::Path) -> PathBuf {
    source_root.join(".qaqh").join("worktree")
}

pub const WORKTREE_IGNORE_ENTRY: &str = "worktree/";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn slug_folds_separators_and_whitespace() {
        assert_eq!(slugify_branch("feature/auth-v2"), "feature-auth-v2");
        assert_eq!(slugify_branch("feature/long name here"), "feature-long-name-here");
        assert_eq!(slugify_branch("back\\slash"), "back-slash");
    }

    #[test]
    fn slug_keeps_non_ascii_letters() {
        assert_eq!(slugify_branch("修复/登录"), "修复-登录");
    }

    #[test]
    fn slug_handles_windows_reserved_and_edges() {
        assert_eq!(slugify_branch("con"), "wt-con");
        assert_eq!(slugify_branch("aux.txt"), "wt-aux.txt");

        assert_eq!(slugify_branch("trailing."), "trailing");
        assert_eq!(slugify_branch("...---..."), "worktree");
        assert_eq!(slugify_branch(""), "worktree");
    }

    #[test]
    fn slug_truncates_on_char_boundary() {
        let long = "长".repeat(SLUG_MAX_LEN + 10);
        let slug = slugify_branch(&long);
        assert_eq!(slug.chars().count(), SLUG_MAX_LEN);
    }

    #[test]
    fn collision_suffix_is_four_hex_chars() {
        let suffix = new_collision_suffix();
        assert_eq!(suffix.chars().count(), 4);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn base_dir_is_inside_qaqh() {
        let base = worktree_base_dir(std::path::Path::new("D:/proj"));
        assert!(base.ends_with(".qaqh/worktree") || base.ends_with(".qaqh\\worktree"));
    }
}
