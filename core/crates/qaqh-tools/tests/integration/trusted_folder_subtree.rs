
use qaqh_tools::workspace::permission::{PermissionDecision, ToolCategory, needs_permission};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let unique = format!(
        "qaqh-trust-subtree-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before Unix epoch")
            .as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn decision_for(path: &Path, trusted: &[PathBuf]) -> PermissionDecision {
    let json_path = path.to_str().unwrap_or_else(|| {
        panic!(
            "test target path must be valid UTF-8 (tool args arrive as JSON strings): {}",
            path.display()
        )
    });
    decision_for_json_path(json_path, trusted)
}

fn decision_for_json_path(json_path: &str, trusted: &[PathBuf]) -> PermissionDecision {
    let workspace = std::env::temp_dir().join("qaqh-trust-subtree-workspace");
    needs_permission(
        qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
        "write",
        &serde_json::json!({ "path": json_path }),
        &workspace,
        &trusted.iter().cloned().collect::<HashSet<_>>(),
        ToolCategory::Write,
    )
}

fn assert_auto_approved(decision: PermissionDecision, what: &str) {
    assert!(
        matches!(decision, PermissionDecision::AutoApprove),
        "{what} must be auto-approved under a trusted ancestor, got {decision:?}"
    );
}

fn assert_asks_user(decision: PermissionDecision, what: &str) {
    assert!(
        matches!(decision, PermissionDecision::AskUser { .. }),
        "{what} must still ask the user, got {decision:?}"
    );
}

#[test]
fn trusted_folder_covers_newly_created_subdirectory() {
    let root = temp_dir("new-subdir");
    let shared = root.join("shared");
    std::fs::create_dir_all(&shared).expect("create trusted folder");
    let target = shared.join("sub").join("new.rs");

    assert_auto_approved(
        decision_for(&target, std::slice::from_ref(&shared)),
        "write to a missing child directory of the trusted folder",
    );
}

#[test]
fn trusted_folder_covers_deep_descendants_and_itself() {
    let root = temp_dir("descendants");
    let shared = root.join("shared");
    std::fs::create_dir_all(shared.join("a").join("b")).expect("create nested tree");

    for target in [
        shared.clone(),
        shared.join("direct.txt"),
        shared.join("a").join("b").join("deep.txt"),
    ] {
        assert_auto_approved(
            decision_for(&target, std::slice::from_ref(&shared)),
            &format!("path under trusted folder: {}", target.display()),
        );
    }
}

#[cfg(windows)]
#[test]
fn trusted_folder_comparison_is_case_insensitive() {
    let root = temp_dir("case");
    let shared = root.join("shared");
    std::fs::create_dir_all(shared.join("sub")).expect("create nested tree");

    let lowercase_trust = PathBuf::from(shared.to_string_lossy().to_lowercase());
    for target in [
        PathBuf::from(shared.to_string_lossy().to_uppercase())
            .join("sub")
            .join("new.rs"),
        shared.join("SUB").join("New.RS"),
    ] {
        assert_auto_approved(
            decision_for(&target, std::slice::from_ref(&lowercase_trust)),
            &format!("case variant under trusted folder: {}", target.display()),
        );
    }
}

#[test]
fn sibling_directory_with_same_prefix_is_not_trusted() {
    let root = temp_dir("sibling");
    let shared = root.join("shared");
    let sibling = root.join("shared-other");
    std::fs::create_dir_all(&shared).expect("create trusted folder");
    std::fs::create_dir_all(&sibling).expect("create sibling folder");

    assert_asks_user(
        decision_for(&sibling.join("new.rs"), &[shared]),
        "write into a sibling directory sharing a name prefix",
    );
}

#[test]
fn parent_traversal_out_of_trusted_folder_still_asks() {
    let root = temp_dir("traversal");
    let shared = root.join("shared");
    std::fs::create_dir_all(&shared).expect("create trusted folder");

    let escaped = shared.join("..").join("outside.rs");
    assert_asks_user(
        decision_for(&escaped, &[shared]),
        "write escaping the trusted folder via '..'",
    );
}

#[test]
fn untrusted_folder_still_asks() {
    let root = temp_dir("untrusted");
    let shared = root.join("shared");
    std::fs::create_dir_all(shared.join("sub")).expect("create nested tree");

    assert_asks_user(
        decision_for(&shared.join("sub").join("new.rs"), &[]),
        "write outside the workspace without any trust record",
    );
}

#[cfg(not(windows))]
#[test]
fn case_sensitive_sibling_directory_is_not_trusted() {
    let root = temp_dir("case-sensitive-sibling");
    let upper = root.join("Shared");
    let lower = root.join("shared");
    std::fs::create_dir_all(&upper).expect("create Shared");
    std::fs::create_dir_all(&lower).expect("create shared");

    let upper_canon = std::fs::canonicalize(&upper).expect("canonicalize Shared");
    let lower_canon = std::fs::canonicalize(&lower).expect("canonicalize shared");
    assert_ne!(
        upper_canon, lower_canon,
        "precondition: Shared/ and shared/ must be distinct directories on this filesystem"
    );

    assert_auto_approved(
        decision_for(&upper.join("new.rs"), std::slice::from_ref(&upper)),
        "write to the trusted folder itself",
    );

    assert_asks_user(
        decision_for(&lower.join("new.rs"), std::slice::from_ref(&upper)),
        "write into the case-variant sibling directory (different directory)",
    );
    assert_asks_user(
        decision_for(
            &lower.join("sub").join("new.rs"),
            std::slice::from_ref(&upper),
        ),
        "write into a newly created child of the case-variant sibling directory",
    );

    assert_asks_user(
        decision_for(&upper.join("new.rs"), std::slice::from_ref(&lower)),
        "reverse direction: write into the case-variant sibling directory",
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_sibling_directory_is_not_trusted() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let root = temp_dir("non-utf8-sibling");
    let trusted = root.join(OsString::from_vec(b"sh\xFFared".to_vec()));
    std::fs::create_dir_all(&trusted).expect("create non-UTF-8 trusted folder");

    let collision = root.join("sh\u{FFFD}ared");
    std::fs::create_dir_all(&collision).expect("create lossy-collision folder");

    assert_asks_user(
        decision_for_json_path(
            &collision.join("inner.rs").to_string_lossy(),
            std::slice::from_ref(&trusted),
        ),
        "a different directory that lossy-converts to the same string \
         must not be auto-approved",
    );

    assert_asks_user(
        decision_for_json_path(
            &collision.join("inner.rs").to_string_lossy(),
            std::slice::from_ref(&trusted),
        ),
        "a UTF-8 call path never byte-matches a non-UTF-8 trusted folder",
    );
}

#[test]
fn empty_or_separator_only_trusted_dir_is_not_trusted() {
    let root = temp_dir("empty-trusted");
    let target = root.join("shared").join("new.rs");

    for bogus in [PathBuf::from(""), PathBuf::from("/"), PathBuf::from("\\")] {
        assert_asks_user(
            decision_for(&target, std::slice::from_ref(&bogus)),
            &format!(
                "write with a fail-open trust entry {:?} must still ask",
                bogus
            ),
        );
    }
}

#[test]
fn trailing_separator_in_trusted_dir_is_equivalent() {
    let root = temp_dir("trailing-sep");
    let shared = root.join("shared");
    std::fs::create_dir_all(&shared).expect("create trusted folder");

    let with_sep = PathBuf::from(format!(
        "{}{}",
        shared.to_string_lossy(),
        std::path::MAIN_SEPARATOR
    ));
    assert_auto_approved(
        decision_for(&shared.join("new.rs"), &[with_sep]),
        "write under a trusted folder recorded with a trailing separator",
    );
}

#[test]
fn one_untrusted_path_in_batch_blocks_auto_approval() {
    let root = temp_dir("multi-path");
    let shared = root.join("shared");
    let other = root.join("other");
    std::fs::create_dir_all(&shared).expect("create trusted folder");
    std::fs::create_dir_all(&other).expect("create untrusted folder");

    let workspace = std::env::temp_dir().join("qaqh-trust-subtree-workspace");
    let trusted: HashSet<PathBuf> = [shared.clone()].into_iter().collect();
    let args = serde_json::json!({
        "paths": [
            shared.join("ok.rs").to_string_lossy(),
            other.join("evil.rs").to_string_lossy(),
        ]
    });

    let decision = needs_permission(
        qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
        "write",
        &args,
        &workspace,
        &trusted,
        ToolCategory::Write,
    );
    assert_asks_user(
        decision,
        "a batch mixing a trusted path with an untrusted one",
    );
}
