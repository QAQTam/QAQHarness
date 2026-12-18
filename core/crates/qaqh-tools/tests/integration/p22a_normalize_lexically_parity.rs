
use std::path::{Component, Path, PathBuf};

use qaqh_tools::permission::normalize_lexically;

fn old_normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
        }
    }
    normalized
}

#[test]
fn absolute_paths_are_byte_identical_to_retired_impl() {
    let corpus = [
        "/",
        "/a",
        "/a/b/c",
        "/a/./b",
        "/a/./b/../c",
        "/a/b/../c",
        "/a/b/../../c",
        "/a/../../b",
        "/..",
        "/../..",
        "//a/b",
        "/a/b/",
        "/a//..//b/./",
        "/tmp/qaqh/../etc/passwd",
    ];
    for raw in corpus {
        let path = Path::new(raw);
        assert_eq!(
            normalize_lexically(path),
            old_normalize_lexically(path),
            "input: {raw}"
        );

        let out = normalize_lexically(path);
        assert!(out.is_absolute(), "absolute input must stay absolute: {raw}");
        assert!(!out.to_string_lossy().contains("/./"), "no `.` residue: {raw}");
    }
}

#[test]
fn over_deep_dotdot_clamps_at_filesystem_root() {

    assert_eq!(normalize_lexically(Path::new("/a/../../b")), Path::new("/b"));
    assert_eq!(normalize_lexically(Path::new("/..")), Path::new("/"));
}

#[test]
fn empty_input_contract_is_preserved() {

    assert!(normalize_lexically(Path::new("")).as_os_str().is_empty());
}

#[test]
fn relative_over_escape_keeps_leading_dotdot() {

    assert_eq!(normalize_lexically(Path::new("a/../../x")), Path::new("../x"));
    assert_ne!(
        normalize_lexically(Path::new("a/../../x")),
        old_normalize_lexically(Path::new("a/../../x")),
    );
}

#[test]
fn ordinary_relative_paths_still_clean() {
    assert_eq!(normalize_lexically(Path::new("a/./b")), Path::new("a/b"));
    assert_eq!(normalize_lexically(Path::new("a/b/../c")), Path::new("a/c"));
}
