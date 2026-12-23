use super::*;

#[test]
fn top_level_manifest_is_complete_and_single_component() {
    let names: Vec<&str> = TOP_LEVEL_PROTECTED.iter().map(|entry| entry.name).collect();
    for required in [
        ".git",
        ".qaqh",
        "qaqh.db",
        "qaqh.db-wal",
        "qaqh.db-shm",
        "trusted_folders.json",
        "workspace-hook-trust-v1.json",
        "sessions",
    ] {
        assert!(names.contains(&required), "manifest missing {required}");
    }
    for entry in TOP_LEVEL_PROTECTED {
        assert!(!entry.name.contains('\\') && !entry.name.contains('/'));
        assert!(!entry.name.contains(':'));
        assert_ne!(entry.name, ".");
        assert_ne!(entry.name, "..");
    }
    let git = TOP_LEVEL_PROTECTED
        .iter()
        .find(|entry| entry.name == ".git")
        .expect(".git");
    assert_eq!(git.kind, ProtectedKind::ReadOnlyDir);
    let qaqh = TOP_LEVEL_PROTECTED
        .iter()
        .find(|entry| entry.name == ".qaqh")
        .expect(".qaqh");
    assert_eq!(qaqh.kind, ProtectedKind::ReadOnlyDir);
    let db = TOP_LEVEL_PROTECTED
        .iter()
        .find(|entry| entry.name == "qaqh.db")
        .expect("qaqh.db");
    assert_eq!(db.kind, ProtectedKind::DenyFile);
    let sessions = TOP_LEVEL_PROTECTED
        .iter()
        .find(|entry| entry.name == "sessions")
        .expect("sessions");
    assert_eq!(sessions.kind, ProtectedKind::DenyDir);
}

#[test]
fn credential_manifest_never_grants_and_covers_secret_dirs() {
    assert!(
        CREDENTIAL_PROTECTED
            .iter()
            .any(|entry| entry.relative == [".ssh"])
    );
    assert!(
        CREDENTIAL_PROTECTED
            .iter()
            .any(|entry| entry.relative.last() == Some(&"Credentials"))
    );
    for entry in CREDENTIAL_PROTECTED {
        assert!(!entry.relative.is_empty());
        for component in entry.relative {
            assert!(!component.contains('\\') && !component.contains('/'));
            assert!(*component != "." && *component != "..");
        }
    }
}

#[test]
fn credential_bases_expand_to_verified_absolute_paths() {
    let bases = CredentialBases {
        user_profile: Some(
            VerifiedAbsPath::parse_windows("C:\\Users\\tester").expect("profile path"),
        ),
        app_data: Some(
            VerifiedAbsPath::parse_windows("C:\\Users\\tester\\AppData\\Roaming")
                .expect("appdata path"),
        ),
        local_app_data: Some(
            VerifiedAbsPath::parse_windows("C:\\Users\\tester\\AppData\\Local")
                .expect("localappdata path"),
        ),
        home: None,
        xdg_config: None,
    };
    let expected_win = CREDENTIAL_PROTECTED
        .iter()
        .filter(|e| {
            matches!(
                e.base,
                CredentialBase::UserProfile
                    | CredentialBase::AppData
                    | CredentialBase::LocalAppData
            )
        })
        .count();
    let paths = bases.credential_paths().expect("expanded");
    assert_eq!(paths.len(), expected_win);
    let ssh = VerifiedAbsPath::parse_windows("C:\\Users\\tester\\.ssh").expect("ssh path");
    assert!(paths.contains(&ssh));
    let chrome = VerifiedAbsPath::parse_windows(
        "C:\\Users\\tester\\AppData\\Local\\Google\\Chrome\\User Data",
    )
    .expect("chrome path");
    assert!(paths.contains(&chrome));

    let unix_bases = CredentialBases {
        home: Some(VerifiedAbsPath::parse_unix("/home/tester").expect("home path")),
        xdg_config: Some(VerifiedAbsPath::parse_unix("/home/tester/.config").expect("xdg path")),
        ..CredentialBases::default()
    };
    let expected_unix = CREDENTIAL_PROTECTED
        .iter()
        .filter(|e| matches!(e.base, CredentialBase::Home | CredentialBase::XdgConfig))
        .count();
    let unix_paths = unix_bases.credential_paths().expect("expanded unix");
    assert_eq!(unix_paths.len(), expected_unix);
    assert!(unix_paths.contains(&VerifiedAbsPath::parse_unix("/home/tester/.ssh").expect("ssh")));
    assert!(
        unix_paths.contains(&VerifiedAbsPath::parse_unix("/home/tester/.config/qaqh").expect("qaqh"))
    );
    // Every candidate is directly below one of the bases, never a grant.
    for path in paths.iter().chain(unix_paths.iter()) {
        assert!(!path.is_root());
    }
}

#[test]
fn missing_bases_expand_to_nothing_not_to_a_wildcard() {
    let bases = CredentialBases::default();
    assert!(bases.credential_paths().expect("empty bases").is_empty());
}
