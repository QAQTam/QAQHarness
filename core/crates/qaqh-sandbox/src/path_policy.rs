//! B5 strict path normalization and containment (fail-closed, reject never fold).
//!
//! This is the single entry point for every policy path on every platform:
//! sandbox writable/read-only/denied lists, protected-path projection and cwd
//! validation all consume [`VerifiedAbsPath`]. The type has a private field and
//! can only be produced by the parsers below; raw strings never enter policy
//! lists directly.
//!
//! Windows rules (rejected, never "fixed up"):
//! - empty input, relative paths, root-relative (`\foo`), drive-relative (`C:foo`)
//! - `.` / `..` components, empty components (doubled separators)
//! - any `:` outside the drive prefix (ADS, drive-relative)
//! - device namespace forms: `\\.\`, `\\?\`, `\??\` (including `\\?\GLOBALROOT`,
//!   `\\?\UNC\...`)
//! - 8.3 short-name components (`NAME~1`, `NAME~12`)
//! - trailing dot/space components, reserved DOS device names (`CON`, `NUL`,
//!   `COM1`, `LPT1`, ... with or without an extension)
//! - characters illegal in Windows path components (`< > " | ? *`, control chars)
//!
//! Containment is component-wise on a domain-separated canonical key; string
//! prefix matching is never used. An empty ancestor set contains nothing by
//! construction (callers iterate real verified paths only).

use std::fmt;
use std::path::{Path, PathBuf};

/// Why an input path was rejected. The raw input is intentionally not echoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPolicyError {
    Empty,
    NotUnicode,
    NotAbsolute,
    RootRelative,
    DriveRelative,
    ParentOrCurrentComponent,
    EmptyComponent,
    DeviceNamespace,
    AdsOrColon,
    InvalidCharacter,
    ShortName,
    TrailingDotOrSpace,
    ReservedDeviceName,
    ComponentTooLong,
}

impl fmt::Display for PathPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "path is empty",
            Self::NotUnicode => "path is not valid Unicode",
            Self::NotAbsolute => "path is not absolute",
            Self::RootRelative => "root-relative path without a drive is not accepted",
            Self::DriveRelative => "drive-relative path is not accepted",
            Self::ParentOrCurrentComponent => "`.` and `..` components are rejected",
            Self::EmptyComponent => "empty path component (doubled or trailing separator)",
            Self::DeviceNamespace => "device namespace path is rejected",
            Self::AdsOrColon => "`:` alternative data stream / colon component is rejected",
            Self::InvalidCharacter => "path contains an illegal or control character",
            Self::ShortName => "8.3 short-name component is rejected",
            Self::TrailingDotOrSpace => "component with a trailing dot or space is rejected",
            Self::ReservedDeviceName => "reserved DOS device name is rejected",
            Self::ComponentTooLong => "path component exceeds 255 code units",
        })
    }
}

impl std::error::Error for PathPolicyError {}

const MAX_COMPONENT_CHARS: usize = 255;

/// A lexically normalized, strictly validated absolute path usable as a policy
/// input. Equality and containment follow Windows case-insensitivity for
/// Windows-syntax paths and byte-exact case sensitivity for Unix paths.
#[derive(Debug, Clone)]
pub struct VerifiedAbsPath {
    normalized: String,
    root_key: String,
    components: Vec<String>,
    windows: bool,
}

impl fmt::Display for VerifiedAbsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.normalized)
    }
}

impl PartialEq for VerifiedAbsPath {
    fn eq(&self, other: &Self) -> bool {
        self.windows == other.windows
            && self.root_key == other.root_key
            && self.components == other.components
    }
}

impl Eq for VerifiedAbsPath {}

impl std::hash::Hash for VerifiedAbsPath {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.windows.hash(state);
        self.root_key.hash(state);
        self.components.hash(state);
    }
}

impl VerifiedAbsPath {
    /// Parse with the syntax of the current host platform.
    pub fn parse_native(input: &str) -> Result<Self, PathPolicyError> {
        #[cfg(windows)]
        {
            Self::parse_windows(input)
        }
        #[cfg(not(windows))]
        {
            Self::parse_unix(input)
        }
    }

    /// Parse from a host `Path`; non-Unicode paths are rejected (fail-closed).
    pub fn from_path_native(path: &Path) -> Result<Self, PathPolicyError> {
        let text = path.to_str().ok_or(PathPolicyError::NotUnicode)?;
        Self::parse_native(text)
    }

    /// Strict Windows parser. Available on every platform so policy-shape tests
    /// run identically in CI; only Windows paths touch the filesystem.
    pub fn parse_windows(input: &str) -> Result<Self, PathPolicyError> {
        if input.is_empty() {
            return Err(PathPolicyError::Empty);
        }
        if input.chars().any(|c| c == '\0' || (c as u32) < 0x20 || c == '\u{7f}') {
            return Err(PathPolicyError::InvalidCharacter);
        }
        // Normalize only the separator spelling; never resolve dots or aliases.
        let replaced: String = input
            .chars()
            .map(|c| if c == '/' { '\\' } else { c })
            .collect();
        let lower_prefix = replaced.to_ascii_lowercase();
        if lower_prefix.starts_with("\\\\?\\")
            || lower_prefix.starts_with("\\??\\")
            || lower_prefix.starts_with("\\\\.\\")
        {
            return Err(PathPolicyError::DeviceNamespace);
        }

        if let Some(rest) = replaced.strip_prefix("\\\\") {
            if rest.starts_with('\\') {
                return Err(PathPolicyError::EmptyComponent);
            }
            let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
            if trimmed.ends_with('\\') {
                return Err(PathPolicyError::EmptyComponent);
            }
            let parts: Vec<&str> = trimmed.split('\\').collect();
            if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
                return Err(PathPolicyError::EmptyComponent);
            }
            for part in &parts {
                validate_windows_component(part)?;
            }
            let server = parts[0];
            let share = parts[1];
            let root_key = format!("\\\\{}\\{}", fold(server), fold(share));
            let mut normalized = format!("\\\\{server}\\{share}");
            let mut components = Vec::with_capacity(parts.len().saturating_sub(2));
            for part in &parts[2..] {
                components.push(fold(part));
                normalized.push('\\');
                normalized.push_str(part);
            }
            return Ok(Self {
                normalized,
                root_key,
                components,
                windows: true,
            });
        }

        let bytes = replaced.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            if bytes.len() == 2 || bytes[2] != b'\\' {
                return Err(PathPolicyError::DriveRelative);
            }
            let drive_letter = &replaced[..1];
            let root_key = format!("{}:", fold(drive_letter));
            let rest = &replaced[3..];
            if rest.is_empty() {
                return Ok(Self {
                    normalized: format!("{drive_letter}:\\"),
                    root_key,
                    components: Vec::new(),
                    windows: true,
                });
            }
            let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
            if trimmed.is_empty() || trimmed.ends_with('\\') {
                return Err(PathPolicyError::EmptyComponent);
            }
            let mut components = Vec::new();
            let mut normalized = format!("{drive_letter}:\\");
            for (index, part) in trimmed.split('\\').enumerate() {
                if part.is_empty() {
                    return Err(PathPolicyError::EmptyComponent);
                }
                validate_windows_component(part)?;
                if index > 0 {
                    normalized.push('\\');
                }
                normalized.push_str(part);
                components.push(fold(part));
            }
            return Ok(Self {
                normalized,
                root_key,
                components,
                windows: true,
            });
        }

        if replaced.starts_with('\\') {
            return Err(PathPolicyError::RootRelative);
        }
        if replaced.contains(':') {
            return Err(PathPolicyError::AdsOrColon);
        }
        Err(PathPolicyError::NotAbsolute)
    }

    /// Strict Unix parser: absolute, no `.`/`..`, no empty components, no NUL.
    pub fn parse_unix(input: &str) -> Result<Self, PathPolicyError> {
        if input.is_empty() {
            return Err(PathPolicyError::Empty);
        }
        if input.contains('\0') {
            return Err(PathPolicyError::InvalidCharacter);
        }
        if !input.starts_with('/') {
            return Err(PathPolicyError::NotAbsolute);
        }
        let rest = input.strip_prefix('/').unwrap_or("");
        if rest.is_empty() {
            return Ok(Self {
                normalized: "/".to_owned(),
                root_key: "/".to_owned(),
                components: Vec::new(),
                windows: false,
            });
        }
        let trimmed = rest.strip_suffix('/').unwrap_or(rest);
        if trimmed.is_empty() || trimmed.ends_with('/') {
            return Err(PathPolicyError::EmptyComponent);
        }
        let mut components = Vec::new();
        let mut normalized = String::from("/");
        for (index, part) in trimmed.split('/').enumerate() {
            if part.is_empty() {
                return Err(PathPolicyError::EmptyComponent);
            }
            if part == "." || part == ".." {
                return Err(PathPolicyError::ParentOrCurrentComponent);
            }
            if part.chars().count() > MAX_COMPONENT_CHARS {
                return Err(PathPolicyError::ComponentTooLong);
            }
            if index > 0 {
                normalized.push('/');
            }
            normalized.push_str(part);
            components.push(part.to_owned());
        }
        Ok(Self {
            normalized,
            root_key: "/".to_owned(),
            components,
            windows: false,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    pub fn as_path(&self) -> &Path {
        Path::new(&self.normalized)
    }

    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(&self.normalized)
    }

    pub fn is_windows_syntax(&self) -> bool {
        self.windows
    }

    /// Drive/UNC/Unix mount root (no components below it).
    pub fn is_root(&self) -> bool {
        self.components.is_empty()
    }

    pub fn component_count(&self) -> usize {
        self.components.len()
    }

    /// Native-join a single plain component (e.g. a manifest entry such as
    /// `.git`). The component is validated with the same rules as parsed
    /// components, so separators, ADS, short names and reserved names cannot be
    /// smuggled through.
    pub fn join_component(&self, component: &str) -> Result<Self, PathPolicyError> {
        if self.windows {
            validate_windows_component(component)?;
            let mut components = self.components.clone();
            components.push(fold(component));
            let mut normalized = self.normalized.clone();
            if !normalized.ends_with('\\') {
                normalized.push('\\');
            }
            normalized.push_str(component);
            Ok(Self {
                normalized,
                root_key: self.root_key.clone(),
                components,
                windows: true,
            })
        } else {
            if component.is_empty()
                || component == "."
                || component == ".."
                || component.contains('/')
                || component.contains('\0')
            {
                return Err(PathPolicyError::InvalidCharacter);
            }
            if component.chars().count() > MAX_COMPONENT_CHARS {
                return Err(PathPolicyError::ComponentTooLong);
            }
            let mut components = self.components.clone();
            components.push(component.to_owned());
            let mut normalized = self.normalized.clone();
            if !normalized.ends_with('/') {
                normalized.push('/');
            }
            normalized.push_str(component);
            Ok(Self {
                normalized,
                root_key: self.root_key.clone(),
                components,
                windows: false,
            })
        }
    }

    /// Component-wise containment: `self` is `ancestor` or a descendant of it.
    pub fn is_within(&self, ancestor: &VerifiedAbsPath) -> bool {
        if self.windows != ancestor.windows || self.root_key != ancestor.root_key {
            return false;
        }
        if ancestor.components.len() > self.components.len() {
            return false;
        }
        self.components[..ancestor.components.len()] == ancestor.components[..]
    }

    /// `self` is a strict ancestor of `other` (never true for equal paths).
    pub fn is_strict_ancestor_of(&self, other: &VerifiedAbsPath) -> bool {
        self != other && other.is_within(self)
    }

    /// Direct child check (exactly one component below `parent`).
    pub fn is_direct_child_of(&self, parent: &VerifiedAbsPath) -> bool {
        self.windows == parent.windows
            && self.root_key == parent.root_key
            && self.components.len() == parent.components.len() + 1
            && self.components[..parent.components.len()] == parent.components[..]
    }

}

fn fold(value: &str) -> String {
    value.to_lowercase()
}

fn validate_windows_component(part: &str) -> Result<(), PathPolicyError> {
    if part.is_empty() {
        return Err(PathPolicyError::EmptyComponent);
    }
    if part == "." || part == ".." {
        return Err(PathPolicyError::ParentOrCurrentComponent);
    }
    if part.chars().count() > MAX_COMPONENT_CHARS {
        return Err(PathPolicyError::ComponentTooLong);
    }
    if part.contains('\\') || part.contains('/') {
        return Err(PathPolicyError::InvalidCharacter);
    }
    if part.contains(':') {
        return Err(PathPolicyError::AdsOrColon);
    }
    if part
        .chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*') || c == '\0' || (c as u32) < 0x20)
    {
        return Err(PathPolicyError::InvalidCharacter);
    }
    if part.ends_with('.') || part.ends_with(' ') {
        return Err(PathPolicyError::TrailingDotOrSpace);
    }
    if is_eight_dot_three(part) {
        return Err(PathPolicyError::ShortName);
    }
    if is_reserved_device_name(part) {
        return Err(PathPolicyError::ReservedDeviceName);
    }
    Ok(())
}

fn is_eight_dot_three(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part);
    let Some((prefix, digits)) = stem.rsplit_once('~') else {
        return false;
    };
    !prefix.is_empty()
        && (1..=9).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_reserved_device_name(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = base.strip_prefix(prefix)
            && rest.len() == 1
            && matches!(rest.as_bytes()[0], b'1'..=b'9')
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
