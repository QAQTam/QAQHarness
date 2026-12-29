//! Canonical single-source preview extraction for tool call `description` and `target_summary`.

const DESCRIPTION_MAX_CHARS: usize = 80;
const TARGET_MAX_CHARS: usize = 120;

const PATH_KEYS: &[&str] = &[
    "file_path",
    "path",
    "target_file",
    "file",
    "target_path",
    "source_path",
];

pub fn extract_description_from_args_json(args_json: Option<&str>) -> Option<String> {
    let raw = args_json?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let description = parsed.get("description")?.as_str()?;
    clean_capped(description, DESCRIPTION_MAX_CHARS)
}

pub fn extract_target_summary_from_args_json(
    tool_name: &str,
    args_json: Option<&str>,
) -> Option<String> {
    let raw = args_json?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = parsed.as_object()?;
    extract_target_summary_from_map(tool_name, |key| {
        obj.get(key).and_then(serde_json::Value::as_str)
    })
}

pub fn extract_target_summary_from_map<'a, F>(
    tool_name: &str,
    get: F,
) -> Option<String>
where
    F: Fn(&str) -> Option<&'a str>,
{
    match tool_name {
        "grep" | "glob" | "search" => {
            if let Some(pattern) = get("pattern").or_else(|| get("query")) {
                return format_search_target(pattern, get("path"), get("glob"));
            }
        }
        "exec_command" => {
            if let Some(cmd) = get("cmd").or_else(|| get("command")) {
                return first_line_capped(cmd, TARGET_MAX_CHARS);
            }
        }
        "web_fetch" => {
            if let Some(url) = get("url") {
                return clean_capped(url, TARGET_MAX_CHARS);
            }
        }
        "skill" | "load_skill" => {
            if let Some(skill) = get("skill").or_else(|| get("name")) {
                return clean_capped(skill, TARGET_MAX_CHARS);
            }
        }
        "apply_patch" => {
            if let Some(patch) = get("input").or_else(|| get("patch"))
                && let Some(summary) = patch_target_summary(patch)
            {
                return Some(summary);
            }
        }
        _ => {}
    }
    for key in PATH_KEYS {
        if let Some(path) = get(key)
            && let Some(summary) = clean_capped(path, TARGET_MAX_CHARS)
        {
            return Some(summary);
        }
    }
    if let Some(cmd) = get("cmd").or_else(|| get("command")) {
        return first_line_capped(cmd, TARGET_MAX_CHARS);
    }
    if let Some(url) = get("url") {
        return clean_capped(url, TARGET_MAX_CHARS);
    }
    if let Some(pattern) = get("pattern").or_else(|| get("query")) {
        return format_search_target(pattern, get("path"), get("glob"));
    }
    None
}

pub fn format_search_target(
    pattern: &str,
    scope_path: Option<&str>,
    glob: Option<&str>,
) -> Option<String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return None;
    }
    let scope = scope_path.map(str::trim).filter(|s| !s.is_empty());
    let glob = glob.map(str::trim).filter(|s| !s.is_empty());
    let combined = match (scope, glob) {
        (Some(scope), Some(glob)) => format!("{pattern} · {scope} ({glob})"),
        (Some(scope), None) => format!("{pattern} · {scope}"),
        (None, Some(glob)) => format!("{pattern} ({glob})"),
        (None, None) => pattern.to_owned(),
    };
    Some(cap_chars(&combined, TARGET_MAX_CHARS))
}

pub fn format_target_files_summary(target_files: &[String]) -> Option<String> {
    let first = target_files.first()?.trim();
    if first.is_empty() {
        return None;
    }
    let rest = target_files.len().saturating_sub(1);
    let text = if rest > 0 {
        format!("{first} 等 {} 项", target_files.len())
    } else {
        first.to_owned()
    };
    Some(cap_chars(&text, TARGET_MAX_CHARS))
}

pub fn clean_capped(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cap_chars(trimmed, max_chars))
}

pub fn first_line_capped(raw: &str, max_chars: usize) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(cap_chars(line, max_chars))
}

fn cap_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut short: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        short.push('…');
        short
    } else {
        head
    }
}

fn patch_target_summary(input: &str) -> Option<String> {
    let mut paths: Vec<String> = Vec::new();
    for line in input.lines() {
        let path = line
            .strip_prefix("*** Add File: ")
            .or_else(|| line.strip_prefix("*** Update File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "))
            .or_else(|| line.strip_prefix("*** Move to: "))
            .map(str::trim)
            .filter(|path| !path.is_empty());
        if let Some(path) = path
            && !paths.iter().any(|existing| existing == path)
        {
            paths.push(path.to_owned());
        }
    }
    format_target_files_summary(&paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_search_target_with_scope_and_glob() {
        assert_eq!(
            extract_target_summary_from_args_json(
                "grep",
                Some(r#"{"pattern":"ToolCallView","path":"core/","glob":"*.rs"}"#)
            )
            .as_deref(),
            Some("ToolCallView · core/ (*.rs)")
        );
        assert_eq!(
            extract_target_summary_from_args_json(
                "glob",
                Some(r#"{"pattern":"**/*.rs","path":"desktop/"}"#)
            )
            .as_deref(),
            Some("**/*.rs · desktop/")
        );
        assert_eq!(
            extract_target_summary_from_args_json("grep", Some(r#"{"pattern":"needle"}"#))
                .as_deref(),
            Some("needle")
        );
    }

    #[test]
    fn extracts_exec_first_line_and_patch_summary() {
        assert_eq!(
            extract_target_summary_from_args_json(
                "exec_command",
                Some(r#"{"cmd":"\n  cargo test -p qaqh-protocol\necho done"}"#)
            )
            .as_deref(),
            Some("cargo test -p qaqh-protocol")
        );
        assert_eq!(
            extract_target_summary_from_args_json(
                "apply_patch",
                Some(r#"{"input":"*** Begin Patch\n*** Update File: src/a.rs\n*** Add File: src/b.rs\n*** End Patch"}"#)
            )
            .as_deref(),
            Some("src/a.rs 等 2 项")
        );
    }

    #[test]
    fn description_trims_and_caps_at_80_chars() {
        assert_eq!(
            extract_description_from_args_json(Some(r#"{"description":"  "}"#)),
            None
        );
        let long = "x".repeat(95);
        let raw = format!(r#"{{"description":"{long}"}}"#);
        let got = extract_description_from_args_json(Some(&raw)).expect("desc");
        assert_eq!(got.chars().count(), DESCRIPTION_MAX_CHARS);
        assert!(got.ends_with('…'));
    }
}
