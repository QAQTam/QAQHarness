
#![cfg_attr(not(test), forbid(unsafe_code))]
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizeError {

    Malformed(String),

    Unresolved(String),
}

impl fmt::Display for NormalizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NormalizeError::Malformed(s) => write!(f, "malformed path: {s:?}"),
            NormalizeError::Unresolved(s) => write!(f, "path requires runtime resolution: {s:?}"),
        }
    }
}

impl std::error::Error for NormalizeError {}

pub fn normalize(input: &str) -> Result<String, NormalizeError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(NormalizeError::Malformed(input.to_string()));
    }

    let mut s = strip_prefix_forms(s);

    if s.starts_with("\\Device\\") || s.starts_with("\\DEVICE\\") {
        return Err(NormalizeError::Unresolved(input.to_string()));
    }

    let mut folded = String::with_capacity(s.len());
    let mut body = s.as_str();

    if let Some(rest) = body.strip_prefix("\\\\") {
        folded.push_str("\\\\");
        body = rest;
    }
    let mut prev_sep = body.is_empty();
    for ch in body.chars() {
        if ch == '/' || ch == '\\' {
            if !prev_sep {
                folded.push('\\');
                prev_sep = true;
            }
        } else {
            folded.push(ch);
            prev_sep = false;
        }
    }
    s = folded;

    let mut s = s.to_lowercase();

    while s.len() > 2 && s.ends_with(['\\', '.', ' ']) {
        s.pop();
    }
    if s.ends_with(':') {
        s.push('\\');
    }

    if s.split('\\').any(is_short_name_component) {
        return Err(NormalizeError::Unresolved(input.to_string()));
    }

    if !s.contains(':') && !s.starts_with("\\\\") {
        return Err(NormalizeError::Malformed(input.to_string()));
    }

    Ok(s)
}

pub fn is_within(root: &str, path: &str) -> bool {
    if root == path {
        return true;
    }
    let r = root.trim_end_matches('\\');
    path.strip_prefix(r)
        .is_some_and(|rest| rest.starts_with('\\'))
}

fn strip_prefix_forms(s: &str) -> String {
    for p in ["\\\\?\\UNC\\", "\\??\\UNC\\"] {
        if let Some(rest) = s.strip_prefix(p) {
            return format!("\\\\{rest}");
        }
    }
    for p in ["\\\\?\\", "\\??\\"] {
        if let Some(rest) = s.strip_prefix(p) {
            return rest.to_string();
        }
    }
    s.to_string()
}

fn is_short_name_component(comp: &str) -> bool {
    match comp.rsplit_once('~') {
        Some((stem, digits)) => {
            !stem.is_empty()
                && (1..=2).contains(&digits.len())
                && digits.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> String {
        normalize(s).unwrap()
    }

    #[test]
    fn basic_forms() {
        assert_eq!(n("C:\\a\\b"), "c:\\a\\b");
        assert_eq!(n("c:/a/b/"), "c:\\a\\b");
        assert_eq!(n("\\\\?\\C:\\a\\B"), "c:\\a\\b");
        assert_eq!(n("\\??\\C:\\a"), "c:\\a");
        assert_eq!(n("C:\\a\\\\b\\"), "c:\\a\\b");
        assert_eq!(n("  C:\\A\\b.  "), "c:\\a\\b");
    }

    #[test]
    fn unc_kept() {
        assert_eq!(n("\\\\?\\UNC\\server\\share\\x"), "\\\\server\\share\\x");
        assert_eq!(n("\\\\SERVER\\Share\\X"), "\\\\server\\share\\x");
    }

    #[test]
    fn root_drive() {
        assert_eq!(n("C:\\"), "c:\\");
        assert_eq!(n("C:"), "c:\\");
    }

    #[test]
    fn unresolved_forms() {
        assert!(matches!(
            normalize("C:\\PROGRA~1\\x"),
            Err(NormalizeError::Unresolved(_))
        ));
        assert!(matches!(
            normalize("\\Device\\HarddiskVolume3\\a"),
            Err(NormalizeError::Unresolved(_))
        ));
    }

    #[test]
    fn malformed() {
        assert!(matches!(normalize(""), Err(NormalizeError::Malformed(_))));
        assert!(matches!(
            normalize("relative\\path"),
            Err(NormalizeError::Malformed(_))
        ));
    }

    #[test]
    fn containment() {
        assert!(is_within("c:\\ws", "c:\\ws\\a.txt"));
        assert!(is_within("c:\\ws", "c:\\ws"));
        assert!(is_within("c:\\ws", "c:\\workspace\\f") == false);
        assert!(is_within("c:\\ws", "c:\\wsx\\f") == false);
    }
}
