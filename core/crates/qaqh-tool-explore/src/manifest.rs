use std::path::Path;

use super::lang::truncate_chars;

const MAX_MANIFEST_ITEMS: usize = 12;
const MAX_LINE_CHARS: usize = 96;

pub(crate) fn summarize_structured(rel_path: &str, content: &str) -> Option<Vec<String>> {
    let file_name = Path::new(rel_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let lower = file_name.to_ascii_lowercase();

    match lower.as_str() {
        "cargo.toml" => Some(summarize_cargo_toml(content)),
        "package.json" => Some(summarize_package_json(content)),
        "cmakelists.txt" => Some(summarize_cmake(content)),
        "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts" => {
            Some(summarize_gradle(content))
        }
        _ if lower.ends_with(".md") => Some(summarize_markdown(content)),
        _ if lower.ends_with(".json") => Some(summarize_json_keys(content)),
        _ => None,
    }
}

pub(crate) fn sanitize_line(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    const BLOCKED: [&str; 9] = [
        "[system",
        "[health",
        "[inst",
        "[prompt",
        "```",
        "<!--",
        "<system>",
        "<|im_start|>",
        "<|im_end|>",
    ];
    if BLOCKED.iter().any(|prefix| lower.starts_with(prefix)) {
        return String::new();
    }
    truncate_chars(trimmed, MAX_LINE_CHARS)
}

fn summarize_cargo_toml(content: &str) -> Vec<String> {
    let mut section = "";
    let mut in_members_array = false;
    let mut out = Vec::new();
    let mut deps = Vec::new();
    let mut members = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(sec) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim();
            in_members_array = false;
            continue;
        }
        match section {
            "package" => {
                if let Some(rest) = trimmed.strip_prefix("name")
                    && let Some((_, val)) = rest.split_once('=')
                {
                    let name = val.trim().trim_matches('"');
                    if !name.is_empty() {
                        out.push(format!("pkg: {}", sanitize_line(name)));
                    }
                }
            }
            "workspace" => {
                if let Some(rest) = trimmed.strip_prefix("members")
                    && let Some((_, rhs)) = rest.split_once('=')
                {
                    let rhs = rhs.trim();
                    if let Some(after_open) = rhs.strip_prefix('[') {
                        in_members_array = true;
                        collect_quoted_items(after_open, &mut members);
                        if after_open.contains(']') {
                            in_members_array = false;
                        }
                    }
                } else if in_members_array {
                    collect_quoted_items(trimmed, &mut members);
                    if trimmed.contains(']') {
                        in_members_array = false;
                    }
                }
            }
            "dependencies" | "workspace.dependencies" => {
                if let Some((key, _)) = trimmed.split_once('=') {
                    let key = key.trim();
                    if !key.is_empty() {
                        deps.push(key.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    if !members.is_empty() {
        out.push(format!(
            "members ({}): {}",
            members.len(),
            compact_list(&members, MAX_MANIFEST_ITEMS)
        ));
    }
    if !deps.is_empty() {
        out.push(format!(
            "deps ({}): {}",
            deps.len(),
            compact_list(&deps, MAX_MANIFEST_ITEMS)
        ));
    }
    out
}

fn summarize_package_json(content: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(name) = obj.get("name").and_then(|v| v.as_str()) {
        out.push(format!("pkg: {}", sanitize_line(name)));
    }
    for key in ["dependencies", "devDependencies"] {
        if let Some(deps) = obj.get(key).and_then(|v| v.as_object())
            && !deps.is_empty()
        {
            let names: Vec<String> = deps.keys().cloned().collect();
            out.push(format!(
                "{key} ({}): {}",
                names.len(),
                compact_list(&names, MAX_MANIFEST_ITEMS)
            ));
        }
    }
    if let Some(scripts) = obj.get("scripts").and_then(|v| v.as_object())
        && !scripts.is_empty()
    {
        let names: Vec<String> = scripts.keys().cloned().collect();
        out.push(format!(
            "scripts: {}",
            compact_list(&names, MAX_MANIFEST_ITEMS)
        ));
    }
    out
}

fn summarize_cmake(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if (lower.starts_with("project(")
            || lower.starts_with("add_executable(")
            || lower.starts_with("add_library(")
            || lower.starts_with("add_subdirectory("))
            && out.len() < MAX_MANIFEST_ITEMS
        {
            let clean = sanitize_line(trimmed);
            if !clean.is_empty() {
                out.push(clean);
            }
        }
    }
    out
}

fn summarize_gradle(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with("include(")
            || trimmed.starts_with("namespace")
            || trimmed.starts_with("applicationId")
            || trimmed.starts_with("id("))
            && out.len() < MAX_MANIFEST_ITEMS
        {
            let clean = sanitize_line(trimmed);
            if !clean.is_empty() {
                out.push(clean);
            }
        }
    }
    out
}

fn summarize_markdown(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if (trimmed.starts_with("# ") || trimmed.starts_with("## "))
            && out.len() < MAX_MANIFEST_ITEMS
        {
            let clean = sanitize_line(trimmed);
            if !clean.is_empty() {
                out.push(clean);
            }
        }
    }
    out
}

fn summarize_json_keys(content: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    if obj.is_empty() {
        return Vec::new();
    }
    let keys: Vec<String> = obj.keys().map(|k| sanitize_line(k)).collect();
    vec![format!(
        "keys ({}): {}",
        keys.len(),
        compact_list(&keys, MAX_MANIFEST_ITEMS)
    )]
}

fn collect_quoted_items(line: &str, out: &mut Vec<String>) {
    let mut rest = line.split('#').next().unwrap_or(line);
    while let Some(first) = rest.find('"') {
        let after = match rest.get(first + 1..) {
            Some(s) => s,
            None => break,
        };
        let Some(end) = after.find('"') else {
            break;
        };
        let item = after.get(..end).unwrap_or_default().trim();
        if !item.is_empty() {
            out.push(sanitize_line(item));
        }
        rest = after.get(end + 1..).unwrap_or_default();
    }
}

fn compact_list(items: &[String], max: usize) -> String {
    let shown: Vec<&str> = items.iter().take(max).map(String::as_str).collect();
    if items.len() > max {
        format!("{} (+{})", shown.join(", "), items.len() - max)
    } else {
        shown.join(", ")
    }
}
