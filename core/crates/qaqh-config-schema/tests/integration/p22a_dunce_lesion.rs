
use std::path::Path;

use qaqh_config_schema::platform::{strip_verbatim, unc_to_legacy};

#[test]
fn unc_verbatim_keeps_server_share_root() {
    let raw = Path::new(r"\\?\UNC\server\share\dir\file.rs");
    let out = unc_to_legacy(&strip_verbatim(raw));
    assert_eq!(out, Path::new(r"\\server\share\dir\file.rs"));
}

#[test]
fn drive_verbatim_or_passthrough_is_not_corrupted() {
    let raw = Path::new(r"\\?\C:\Users\dev\proj\a.rs");
    let out = unc_to_legacy(&strip_verbatim(raw));
    let s = out.to_string_lossy();

    assert!(
        s == r"C:\Users\dev\proj\a.rs" || s == r"\\?\C:\Users\dev\proj\a.rs",
        "unexpected: {s}"
    );
}

#[test]
fn old_naive_strip_prefix_would_break_unc() {

    let old_strip = |s: &str| -> String {
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(s);
        stripped.to_string()
    };
    let broken = old_strip(r"\\?\UNC\server\share\dir\file.rs");

    assert_eq!(broken, r"UNC\server\share\dir\file.rs");

    let fixed = unc_to_legacy(&strip_verbatim(Path::new(
        r"\\?\UNC\server\share\dir\file.rs",
    )));
    assert_ne!(
        fixed.to_string_lossy().as_ref(),
        broken.as_str(),
        "新单源不得与退役前的坏输出相同"
    );
}
