use super::*;

fn w(input: &str) -> VerifiedAbsPath {
    VerifiedAbsPath::parse_windows(input).expect("valid windows path")
}

#[test]
fn windows_accepts_plain_absolute_paths_and_normalizes_separators() {
    assert_eq!(w("C:\\a\\b").as_str(), "C:\\a\\b");
    assert_eq!(w("c:/a/b/").as_str(), "c:\\a\\b");
    assert_eq!(VerifiedAbsPath::parse_windows("C:\\a\\\\b"), Err(PathPolicyError::EmptyComponent));
    assert_eq!(w("C:\\"), w("c:\\"));
    assert_eq!(w("C:\\").as_str(), "C:\\");
    assert_eq!(w("C:/").as_str(), "C:\\");
    assert_eq!(w("\\\\SERVER\\Share\\X").as_str(), "\\\\SERVER\\Share\\X");
    assert_eq!(w("\\\\server\\share"), w("\\\\SERVER\\Share\\"));
    assert!(w("C:\\").is_root());
    assert!(!w("C:\\a").is_root());
    assert!(w("C:\\Users\\名字\\工作区").as_str().contains("工作区"));
}

#[test]
fn windows_rejects_b5_ambiguous_forms() {
    for (input, expected) in [
        ("", PathPolicyError::Empty),
        ("relative\\path", PathPolicyError::NotAbsolute),
        ("\\root-relative", PathPolicyError::RootRelative),
        ("C:drive-relative", PathPolicyError::DriveRelative),
        ("C:", PathPolicyError::DriveRelative),
        ("C:\\a\\..\\b", PathPolicyError::ParentOrCurrentComponent),
        ("C:\\a\\.\\b", PathPolicyError::ParentOrCurrentComponent),
        ("C:\\a\\\\b", PathPolicyError::EmptyComponent),
        ("C:\\a\\\\", PathPolicyError::EmptyComponent),
        ("C:\\a\\b\\\\", PathPolicyError::EmptyComponent),
        ("C:\\file.txt:ads", PathPolicyError::AdsOrColon),
        ("C:\\file::$DATA", PathPolicyError::AdsOrColon),
        ("\\\\?\\C:\\a", PathPolicyError::DeviceNamespace),
        ("\\\\?\\GLOBALROOT\\Device\\x", PathPolicyError::DeviceNamespace),
        ("\\\\.\\PhysicalDrive0", PathPolicyError::DeviceNamespace),
        ("\\??\\C:\\a", PathPolicyError::DeviceNamespace),
        ("\\\\?\\UNC\\server\\share\\x", PathPolicyError::DeviceNamespace),
        ("\\??\\UNC\\server\\share\\x", PathPolicyError::DeviceNamespace),
        ("\\Device\\HarddiskVolume3\\a", PathPolicyError::RootRelative),
        ("C:\\PROGRA~1\\x", PathPolicyError::ShortName),
        ("C:\\DOCUME~12\\x", PathPolicyError::ShortName),
        ("C:\\a.\\b", PathPolicyError::TrailingDotOrSpace),
        ("C:\\a \\b", PathPolicyError::TrailingDotOrSpace),
        ("C:\\CON", PathPolicyError::ReservedDeviceName),
        ("C:\\a\\NUL.txt", PathPolicyError::ReservedDeviceName),
        ("C:\\a\\COM1", PathPolicyError::ReservedDeviceName),
        ("C:\\a\\lpt9.log", PathPolicyError::ReservedDeviceName),
        ("C:\\a*b", PathPolicyError::InvalidCharacter),
        ("C:\\a?b", PathPolicyError::InvalidCharacter),
        ("C:\\a<b", PathPolicyError::InvalidCharacter),
        ("C:\\a\u{0001}b", PathPolicyError::InvalidCharacter),
        (" C:\\a", PathPolicyError::AdsOrColon),
        ("relative\\a:b", PathPolicyError::AdsOrColon),
        ("\\\\server", PathPolicyError::EmptyComponent),
        ("\\\\server\\\\share", PathPolicyError::EmptyComponent),
        ("\\\\\\server\\share", PathPolicyError::EmptyComponent),
        ("//?/C:/a", PathPolicyError::DeviceNamespace),
    ] {
        assert_eq!(
            VerifiedAbsPath::parse_windows(input),
            Err(expected),
            "input {input:?}"
        );
    }
}

#[test]
fn windows_containment_is_component_wise_and_case_insensitive() {
    let root = w("C:\\ws");
    assert!(root.is_within(&root));
    assert!(w("c:\\WS\\a.txt").is_within(&root));
    assert!(!w("C:\\wsx\\f").is_within(&root));
    assert!(!w("C:\\ws2").is_within(&root));
    assert!(!w("D:\\ws\\f").is_within(&root));
    assert!(!w("\\\\server\\share\\ws").is_within(&root));
    assert!(w("C:\\ws\\a\\b").is_within(&root));
    assert!(root.is_strict_ancestor_of(&w("C:\\ws\\a")));
    assert!(!root.is_strict_ancestor_of(&root));
    // Ambiguous dot components are rejected outright rather than normalized.
    assert_eq!(
        VerifiedAbsPath::parse_windows("C:\\ws\\..\\wsx"),
        Err(PathPolicyError::ParentOrCurrentComponent)
    );
    // Component-separator smuggling cannot pass string-prefix containment.
    assert!(!w("C:\\ws..x\\f").is_within(&root));
    assert!(!w("C:\\ws.foo").is_within(&root));
    // Drive root contains every path on that drive only.
    assert!(w("C:\\anything\\deep").is_within(&w("C:\\")));
    assert!(!w("D:\\anything").is_within(&w("C:\\")));
}

#[test]
fn windows_direct_child_and_join_component() {
    let root = w("C:\\ws");
    let git = root.join_component(".git").expect("join .git");
    assert_eq!(git.as_str(), "C:\\ws\\.git");
    assert!(git.is_direct_child_of(&root));
    assert!(!root.join_component("a\\b").is_ok());
    assert!(!root.join_component("..").is_ok());
    assert!(!root.join_component("").is_ok());
    assert!(!root.join_component("x:y").is_ok());
    assert!(!root.join_component("PROGRA~1").is_ok());
    let child = w("C:\\").join_component("ws").expect("root join");
    assert_eq!(child.as_str(), "C:\\ws");
    assert!(child.is_direct_child_of(&w("C:\\")));
    assert!(!w("C:\\ws\\a\\b").is_direct_child_of(&root));
}

#[test]
fn unix_parser_is_strict_and_case_sensitive() {
    assert_eq!(VerifiedAbsPath::parse_unix("/a/b/"), Ok(VerifiedAbsPath::parse_unix("/a/b").expect("valid")));
    assert!(VerifiedAbsPath::parse_unix("/A").expect("valid") != VerifiedAbsPath::parse_unix("/a").expect("valid"));
    assert!(VerifiedAbsPath::parse_unix("/a/b").expect("valid").is_within(&VerifiedAbsPath::parse_unix("/a").expect("valid")));
    assert!(!VerifiedAbsPath::parse_unix("/ab").expect("valid").is_within(&VerifiedAbsPath::parse_unix("/a").expect("valid")));
    for (input, expected) in [
        ("", PathPolicyError::Empty),
        ("relative/path", PathPolicyError::NotAbsolute),
        ("/a/../b", PathPolicyError::ParentOrCurrentComponent),
        ("/a/./b", PathPolicyError::ParentOrCurrentComponent),
        ("/a//b", PathPolicyError::EmptyComponent),
        ("/a//", PathPolicyError::EmptyComponent),
        ("/a\0b", PathPolicyError::InvalidCharacter),
    ] {
        assert_eq!(
            VerifiedAbsPath::parse_unix(input),
            Err(expected),
            "input {input:?}"
        );
    }
    // Windows-style paths never compare equal or contained with Unix ones.
    let win = w("C:\\ws");
    let unix = VerifiedAbsPath::parse_unix("/ws").expect("valid");
    assert!(!unix.is_within(&win));
}

#[test]
fn empty_root_list_contains_nothing() {
    let roots: Vec<VerifiedAbsPath> = Vec::new();
    let candidate = w("C:\\ws\\file.txt");
    assert!(!roots.iter().any(|root| candidate.is_within(root)));
}
