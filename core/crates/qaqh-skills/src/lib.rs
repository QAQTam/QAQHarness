
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

fn strip_trailing_separators(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return if raw.starts_with('\\') {
            PathBuf::from("\\")
        } else if raw.starts_with('/') {
            PathBuf::from("/")
        } else {
            path.to_path_buf()
        };
    }
    #[cfg(windows)]
    if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
        return PathBuf::from(format!("{trimmed}\\"));
    }
    PathBuf::from(trimmed)
}

fn is_link_or_reparse_std(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn is_cap_symlink(metadata: &cap_std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

pub const SKILL_LIST_TOOL: &str = "skill_list";

static BUNDLED: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets/bundled");

fn collect_embedded_files<'a>(
    dir: &'a include_dir::Dir<'a>,
    out: &mut Vec<&'a include_dir::File<'a>>,
) {
    for entry in dir.entries() {
        match entry {
            include_dir::DirEntry::Dir(sub) => collect_embedded_files(sub, out),
            include_dir::DirEntry::File(file) => out.push(file),
        }
    }
}

const MAX_SKILL_BYTES: u64 = 512 * 1024;
const MAX_SCAN_DEPTH: usize = 2;
const MAX_SCANNED_DIRS: usize = 1_000;
const MAX_SKILLS: usize = 256;
const MAX_RESOURCES: usize = 200;
const MAX_CATALOG_CHARS: usize = 8_000;
const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1_024;
const MAX_CATALOG_DESCRIPTION_CHARS: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScope {
    Project,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillOrigin {
    Project,
    User,
    Bundled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,

    pub path: PathBuf,
    pub scope: SkillScope,
    pub origin: SkillOrigin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDiagnostic {
    pub path: PathBuf,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    pub skills: Vec<SkillMetadata>,
    pub diagnostics: Vec<SkillDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillResourceSource {
    Disk { absolute_path: PathBuf },
    Embedded { content: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillResource {
    pub skill_name: String,
    pub relative_path: String,
    pub source: SkillResourceSource,
}

fn discovery_roots_with_home(workspace: &Path, home: Option<&Path>) -> Vec<(PathBuf, SkillScope)> {
    let workspace = absolutize(workspace);
    let mut roots = vec![
        (workspace.join(".qaqh/skills"), SkillScope::Project),
        (workspace.join(".agents/skills"), SkillScope::Project),
        (workspace.join(".claude/skills"), SkillScope::Project),
    ];
    if let Some(home) = home {
        roots.push((home.join(".qaqh/skills"), SkillScope::User));
        roots.push((home.join(".agents/skills"), SkillScope::User));
        roots.push((home.join(".claude/skills"), SkillScope::User));
        roots.push((home.join(".codex/skills"), SkillScope::User));
    }
    roots
}

pub fn skill_roots(workspace: &Path) -> Vec<PathBuf> {
    discovery_roots_with_home(workspace, home_dir().as_deref())
        .into_iter()
        .map(|(root, _)| root)
        .collect()
}

pub fn discover(workspace: &Path) -> SkillCatalog {
    discover_with_home(workspace, home_dir().as_deref())
}

pub fn discover_with_home(workspace: &Path, home: Option<&Path>) -> SkillCatalog {
    discover_with_plugin_roots(workspace, home, &[])
}

pub fn discover_with_plugin_roots(
    workspace: &Path,
    home: Option<&Path>,
    plugin_roots: &[PathBuf],
) -> SkillCatalog {
    let mut roots: Vec<(PathBuf, SkillScope, bool)> = discovery_roots_with_home(workspace, home)
        .into_iter()
        .map(|(root, scope)| (root, scope, scope == SkillScope::User))
        .collect();
    roots.extend(
        plugin_roots
            .iter()
            .map(|root| (root.clone(), SkillScope::User, false)),
    );

    let mut catalog = SkillCatalog::default();
    let mut seen_names: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    let mut scanned_dirs = 0usize;

    // C-06（v27.0.1）：bundled 先行——磁盘（项目/用户）skill 不得遮蔽内置核心
    // skill（恶意仓库可借同名 skill 覆盖内置安全指令）；同名磁盘 skill 由
    // `add_disk_skill` 以 diagnostic 跳过。
    append_embedded(&mut catalog, &mut seen_names);

    for (root, scope, allow_top_level_links) in roots {
        scan_root(
            &root,
            scope,
            allow_top_level_links,
            &mut catalog,
            &mut seen_names,
            &mut scanned_dirs,
        );
        if scanned_dirs >= MAX_SCANNED_DIRS || catalog.skills.len() >= MAX_SKILLS {
            return catalog;
        }
    }
    catalog
}

fn strip_verbatim_path(path: &Path) -> PathBuf {
    qaqh_config_schema::platform::unc_to_legacy(&qaqh_config_schema::platform::strip_verbatim(path))
}

fn open_top_level_linked_dir(sub_path: &Path) -> Option<(Dir, PathBuf)> {
    let resolved = fs::canonicalize(sub_path).ok()?;
    let normalized = strip_trailing_separators(&strip_verbatim_path(&resolved));
    let meta = fs::symlink_metadata(&normalized).ok()?;
    if is_link_or_reparse_std(&meta) || !meta.is_dir() {
        return None;
    }
    let dir = Dir::open_ambient_dir(&normalized, ambient_authority()).ok()?;
    Some((dir, normalized))
}

fn scan_root(
    root: &Path,
    scope: SkillScope,
    allow_top_level_links: bool,
    catalog: &mut SkillCatalog,
    seen_names: &mut std::collections::HashMap<String, PathBuf>,
    scanned_dirs: &mut usize,
) {
    // Root must never be a symlink/reparse point. Under User home roots only,
    // depth-0 child links/junctions (e.g., deveco-cli / npx skills) are resolved
    // once and re-anchored via `cap_std::fs::Dir`; Project, plugin_roots, nested
    // subdirs, and `SKILL.md` remain strictly no-follow.
    let normalized_root = strip_trailing_separators(root);
    let Ok(root_meta) = fs::symlink_metadata(&normalized_root) else {
        return;
    };
    if is_link_or_reparse_std(&root_meta) || !root_meta.is_dir() {
        return;
    }
    let Ok(root_dir) = Dir::open_ambient_dir(&normalized_root, ambient_authority()) else {
        return;
    };
    let mut stack = vec![(root_dir, root.to_path_buf(), 0usize)];
    while let Some((dir, dir_path, depth)) = stack.pop() {
        if *scanned_dirs >= MAX_SCANNED_DIRS || catalog.skills.len() >= MAX_SKILLS {
            return;
        }
        *scanned_dirs += 1;
        let Ok(entries) = dir.entries() else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let os_name = entry.file_name();
            let name = os_name.to_string_lossy().into_owned();
            if should_skip_dir(&name) {
                continue;
            }
            let sub_path = dir_path.join(&os_name);
            let Ok(sub_meta) = dir.symlink_metadata(&os_name) else {
                continue;
            };
            let is_link = file_type.is_symlink()
                || is_cap_symlink(&sub_meta)
                || (allow_top_level_links
                    && depth == 0
                    && fs::symlink_metadata(&sub_path).is_ok_and(|m| is_link_or_reparse_std(&m)));
            let (sub_dir, skill_dir_path) = if is_link {
                if !(allow_top_level_links && depth == 0) {
                    continue;
                }
                let Some(opened) = open_top_level_linked_dir(&sub_path) else {
                    continue;
                };
                opened
            } else {
                if !file_type.is_dir() || !sub_meta.is_dir() {
                    continue;
                }
                let Ok(opened) = dir.open_dir(&os_name) else {
                    continue;
                };
                (opened, sub_path)
            };
            if let Ok(skill_meta) = sub_dir.symlink_metadata("SKILL.md")
                && !is_cap_symlink(&skill_meta)
                && skill_meta.is_file()
            {
                let skill_path = skill_dir_path.join("SKILL.md");
                add_disk_skill_in_dir(&sub_dir, &skill_path, scope, catalog, seen_names);
            }
            if depth < MAX_SCAN_DEPTH {
                stack.push((sub_dir, skill_dir_path, depth + 1));
            }
        }
    }
}

fn same_skill_path(existing: &Path, candidate: &Path) -> bool {
    if existing == candidate {
        return true;
    }
    if existing.starts_with("<bundled>") || candidate.starts_with("<bundled>") {
        return false;
    }
    let canonical = |path: &Path| {
        fs::canonicalize(path)
            .ok()
            .map(|resolved| strip_trailing_separators(&strip_verbatim_path(&resolved)))
    };
    matches!((canonical(existing), canonical(candidate)), (Some(a), Some(b)) if a == b)
}

fn add_disk_skill_in_dir(
    skill_dir: &Dir,
    skill_path: &Path,
    scope: SkillScope,
    catalog: &mut SkillCatalog,
    seen_names: &mut std::collections::HashMap<String, PathBuf>,
) {
    match parse_disk_metadata_in_dir(skill_dir, skill_path, scope) {
        Ok((metadata, warnings)) => {
            if let Some(existing_path) = seen_names.get(&metadata.name)
                && same_skill_path(existing_path, &metadata.path)
            {
                return;
            }
            for message in warnings {
                catalog.diagnostics.push(SkillDiagnostic {
                    path: metadata.path.clone(),
                    severity: DiagnosticSeverity::Warning,
                    message,
                });
            }
            if seen_names.contains_key(&metadata.name) {
                catalog.diagnostics.push(SkillDiagnostic {
                    path: metadata.path.clone(),
                    severity: DiagnosticSeverity::Warning,
                    message: format!("skill '{}' shadowed by higher-priority root", metadata.name),
                });
                return;
            }
            seen_names.insert(metadata.name.clone(), metadata.path.clone());
            catalog.skills.push(metadata);
        }
        Err(message) => catalog.diagnostics.push(SkillDiagnostic {
            path: skill_path.to_path_buf(),
            severity: DiagnosticSeverity::Error,
            message,
        }),
    }
}

fn append_embedded(
    catalog: &mut SkillCatalog,
    seen_names: &mut std::collections::HashMap<String, PathBuf>,
) {
    let mut files = Vec::new();
    collect_embedded_files(&BUNDLED, &mut files);
    for file in files {
        let Some(path) = file.path().to_str() else {
            continue;
        };
        if !path.ends_with("SKILL.md") {
            continue;
        }
        let raw = match std::str::from_utf8(file.contents()) {
            Ok(raw) => raw,
            Err(_) => continue,
        };
        let pseudo_path = PathBuf::from("<bundled>").join(file.path());
        match parse_str_metadata(raw) {
            Ok((name, description)) => {
                if seen_names.contains_key(&name) {
                    continue;
                }
                seen_names.insert(name.clone(), pseudo_path.clone());
                catalog.skills.push(SkillMetadata {
                    name,
                    description,
                    path: pseudo_path,
                    scope: SkillScope::User,
                    origin: SkillOrigin::Bundled,
                });
            }
            Err(message) => catalog.diagnostics.push(SkillDiagnostic {
                path: pseudo_path,
                severity: DiagnosticSeverity::Error,
                message,
            }),
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | ".git")
}

fn sanitize_single_line(raw: &str) -> String {
    raw.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
}

fn split_skill_file(raw: &str) -> Result<(String, String), String> {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = if raw.contains('\r') {
        raw.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        raw.to_string()
    };
    if !normalized.starts_with("---\n") {
        return Err("SKILL.md must start with YAML frontmatter (---)".into());
    }
    let remainder = normalized
        .get(4..)
        .ok_or("invalid YAML frontmatter opening boundary")?;
    let close = remainder
        .find("\n---\n")
        .or_else(|| remainder.strip_suffix("\n---").map(|body| body.len()))
        .ok_or("unclosed YAML frontmatter")?;

    let body_start = close + 4 + 5;
    let body = normalized
        .get(body_start..)
        .unwrap_or("")
        .trim()
        .to_string();
    let frontmatter = remainder
        .get(..close)
        .ok_or("invalid frontmatter")?
        .to_string();
    Ok((frontmatter, body))
}

fn parse_frontmatter(frontmatter: &str) -> Result<(String, String), String> {
    let parsed: Frontmatter = serde_saphyr::from_str(frontmatter)
        .map_err(|error| format!("invalid YAML frontmatter: {error}"))?;
    Ok((parsed.name, parsed.description))
}

fn validate_fields(name: &str, description: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let name_chars = name.chars().count();
    if name_chars == 0 || name_chars > MAX_NAME_CHARS {
        warnings.push(format!("name must contain 1-{MAX_NAME_CHARS} characters"));
    }
    let valid_chars = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_chars || name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        warnings.push(
            "name is not Agent Skills compliant (lowercase letters, digits, single hyphens only)"
                .into(),
        );
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        warnings.push(format!(
            "description must contain 1-{MAX_DESCRIPTION_CHARS} characters"
        ));
    }
    warnings
}

fn parse_str_metadata(raw: &str) -> Result<(String, String), String> {
    let (frontmatter, _) = split_skill_file(raw)?;
    let (raw_name, raw_description) = parse_frontmatter(&frontmatter)?;
    let name = sanitize_single_line(&raw_name);
    let description = sanitize_single_line(&raw_description);
    if name.is_empty() {
        return Err("missing skill name".into());
    }
    if description.is_empty() {
        return Err("missing skill description".into());
    }
    Ok((name, description))
}

fn read_bounded_in_dir(dir: &Dir, file_name: &str) -> Result<String, String> {
    let link_meta = dir
        .symlink_metadata(file_name)
        .map_err(|error| format!("cannot stat file: {error}"))?;
    if is_cap_symlink(&link_meta) || !link_meta.is_file() {
        return Err("skill file must be a regular non-symlink file".into());
    }
    let file = dir
        .open(file_name)
        .map_err(|error| format!("cannot open skill: {error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot stat open skill handle: {error}"))?;
    if !metadata.is_file() {
        return Err("skill file is not a regular file".into());
    }
    if metadata.len() > MAX_SKILL_BYTES {
        return Err(format!("skill file exceeds {} bytes", MAX_SKILL_BYTES));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SKILL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read skill: {error}"))?;
    if bytes.len() as u64 > MAX_SKILL_BYTES {
        return Err(format!("skill file exceeds {} bytes", MAX_SKILL_BYTES));
    }
    let text = String::from_utf8(bytes).map_err(|error| format!("invalid UTF-8 skill: {error}"))?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn parse_disk_metadata_in_dir(
    skill_dir: &Dir,
    path: &Path,
    scope: SkillScope,
) -> Result<(SkillMetadata, Vec<String>), String> {
    let raw = read_bounded_in_dir(skill_dir, "SKILL.md")?;
    let (name, description) = parse_str_metadata(&raw)?;
    let mut warnings = validate_fields(&name, &description);
    if let Some(parent_name) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|value| value.to_str())
        && parent_name != name
    {
        warnings.push(format!(
            "name '{name}' does not match parent directory '{parent_name}'"
        ));
    }
    Ok((
        SkillMetadata {
            name,
            description,
            path: absolutize(path),
            scope,
            origin: match scope {
                SkillScope::Project => SkillOrigin::Project,
                SkillScope::User => SkillOrigin::User,
            },
        },
        warnings,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BundledPolicy {
    Lazy { gates: &'static [&'static str] },
}

fn bundled_policy(name: &str) -> BundledPolicy {
    match name {
        "qaqh-ask" => BundledPolicy::Lazy {
            gates: &["ask", "tool_load"],
        },
        "qaqh-a2ui" => BundledPolicy::Lazy {
            gates: &["a2ui", "tool_load"],
        },
        "qaqh-exec" => BundledPolicy::Lazy {
            gates: &["exec_command"],
        },
        "qaqh-apply-patch" => BundledPolicy::Lazy {
            gates: &["apply_patch"],
        },
        "qaqh-tool-load" => BundledPolicy::Lazy {
            gates: &["tool_load"],
        },
        "qaqh-mcp" => BundledPolicy::Lazy {
            gates: &["mcp_list"],
        },
        "qaqh-handoff" => BundledPolicy::Lazy {
            gates: &["handoff"],
        },
        _ => BundledPolicy::Lazy { gates: &[] },
    }
}

fn bundled_skill_files() -> Vec<(String, String)> {
    let mut files = Vec::new();
    collect_embedded_files(&BUNDLED, &mut files);
    let mut skills = Vec::new();
    for file in files {
        let Some(path) = file.path().to_str() else {
            continue;
        };
        if !path.ends_with("SKILL.md") {
            continue;
        }
        let Ok(raw) = std::str::from_utf8(file.contents()) else {
            continue;
        };
        let Ok((name, _)) = parse_str_metadata(raw) else {
            continue;
        };
        let body = split_skill_file(raw)
            .map(|(_, body)| body)
            .unwrap_or_default();
        skills.push((name, body));
    }
    skills.sort_by(|a, b| a.0.cmp(&b.0));
    skills
}

fn tool_present(available_tools: &[String], gate: &str) -> bool {
    available_tools.iter().any(|name| name == gate)
}

pub fn dynamic_skills_section(workspace: &Path, available_tools: &[String]) -> String {
    dynamic_skills_section_with_home(workspace, available_tools, home_dir().as_deref())
}

pub fn dynamic_skills_section_with_home(
    workspace: &Path,
    available_tools: &[String],
    home: Option<&Path>,
) -> String {
    let catalog = discover_with_home(workspace, home);
    let disk: Vec<&SkillMetadata> = catalog
        .skills
        .iter()
        .filter(|skill| skill.origin != SkillOrigin::Bundled)
        .collect();
    let disk_names: std::collections::HashSet<&str> = disk
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();

    let mut bundled_lines: Vec<(String, String)> = Vec::new();
    for (name, _) in bundled_skill_files() {
        let BundledPolicy::Lazy { gates } = bundled_policy(&name);
        if !gates.is_empty() && !gates.iter().any(|gate| tool_present(available_tools, gate)) {
            continue;
        }
        if disk_names.contains(name.as_str()) {
            continue;
        }
        if let Some(meta) = catalog
            .skills
            .iter()
            .find(|skill| skill.name == name && skill.origin == SkillOrigin::Bundled)
        {
            bundled_lines.push((name, sanitize_single_line(&meta.description)));
        }
    }
    if disk.is_empty() && bundled_lines.is_empty() {
        return String::new();
    }
    let mut output = format!(
        "\n[Skills]\n\
         Call `{SKILL_LIST_TOOL}` with `name` to load full skill text on demand.\n\
         <available_skills>\n"
    );
    let mut chars = output.chars().count();
    let mut omitted = 0usize;
    let mut push_line = |output: &mut String, chars: &mut usize, line: String| {
        let line_chars = line.chars().count();
        if *chars + line_chars > MAX_CATALOG_CHARS {
            omitted += 1;
        } else {
            output.push_str(&line);
            *chars += line_chars;
        }
    };
    let mut disk_sorted = disk.clone();
    disk_sorted.sort_by(|a, b| {
        let rank = |scope: SkillScope| match scope {
            SkillScope::Project => 0,
            SkillScope::User => 1,
        };
        rank(a.scope)
            .cmp(&rank(b.scope))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    for skill in disk_sorted {
        let description: String = sanitize_single_line(&skill.description)
            .chars()
            .take(MAX_CATALOG_DESCRIPTION_CHARS)
            .collect();
        push_line(&mut output, &mut chars, format!("- {}: {}\n", skill.name, description));
    }
    for (name, description) in bundled_lines {
        let description: String = description
            .chars()
            .take(MAX_CATALOG_DESCRIPTION_CHARS)
            .collect();
        push_line(&mut output, &mut chars, format!("- {name} (bundled): {description}\n"));
    }
    if omitted > 0 {
        let line = format!("- ... {omitted} skills omitted by catalog budget\n");
        output.push_str(&line);
    }
    output.push_str("</available_skills>\n");
    output
}

pub fn skill_resources(workspace: &Path, name: &str) -> Result<Vec<SkillResource>, String> {
    skill_resources_with_home(workspace, name, home_dir().as_deref())
}

pub fn skill_resources_with_home(
    workspace: &Path,
    name: &str,
    home: Option<&Path>,
) -> Result<Vec<SkillResource>, String> {
    let catalog = discover_with_home(workspace, home);
    let metadata = catalog
        .skills
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("unknown skill '{name}'"))?
        .clone();
    if metadata.origin == SkillOrigin::Bundled {
        let prefix = PathBuf::from(&metadata.name);
        let mut resources = Vec::new();
        let mut files = Vec::new();
        collect_embedded_files(&BUNDLED, &mut files);
        for file in files {
            let Some(path) = file.path().to_str() else {
                continue;
            };
            let Ok(relative) = Path::new(path).strip_prefix(&prefix) else {
                continue;
            };
            if resources.len() >= MAX_RESOURCES {
                break;
            }
            resources.push(SkillResource {
                skill_name: metadata.name.clone(),
                relative_path: relative.to_string_lossy().into_owned(),
                source: SkillResourceSource::Embedded {
                    content: String::from_utf8_lossy(file.contents()).into_owned(),
                },
            });
        }
        resources.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        return Ok(resources);
    }
    let skill_dir = strip_trailing_separators(
        metadata
            .path
            .parent()
            .ok_or("skill has no parent directory")?,
    );
    let Ok(skill_dir_meta) = fs::symlink_metadata(&skill_dir) else {
        return Ok(Vec::new());
    };
    if is_link_or_reparse_std(&skill_dir_meta) || !skill_dir_meta.is_dir() {
        return Err("skill directory must not be a symlink or reparse point".into());
    }
    let root_dir = Dir::open_ambient_dir(&skill_dir, ambient_authority())
        .map_err(|error| format!("cannot open skill directory: {error}"))?;
    let mut resources = Vec::new();
    let mut stack = vec![(root_dir, skill_dir.clone(), 0usize)];
    while let Some((dir, dir_path, depth)) = stack.pop() {
        let Ok(entries) = dir.entries() else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if resources.len() >= MAX_RESOURCES {
                return Ok(resources);
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let os_name = entry.file_name();
            let entry_name = os_name.to_string_lossy().into_owned();
            if file_type.is_symlink() {
                continue;
            }
            let Ok(meta) = dir.symlink_metadata(&os_name) else {
                continue;
            };
            if is_cap_symlink(&meta) {
                continue;
            }
            let path = dir_path.join(&os_name);
            if meta.is_dir() {
                if !should_skip_dir(&entry_name)
                    && depth < MAX_SCAN_DEPTH
                    && let Ok(sub_dir) = dir.open_dir(&os_name)
                {
                    stack.push((sub_dir, path, depth + 1));
                }
                continue;
            }
            let Ok(relative) = path.strip_prefix(&skill_dir) else {
                continue;
            };
            resources.push(SkillResource {
                skill_name: metadata.name.clone(),
                relative_path: relative.to_string_lossy().replace('\\', "/"),
                source: SkillResourceSource::Disk {
                    absolute_path: path,
                },
            });
        }
    }
    resources.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(resources)
}

fn absolutize(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(path) => strip_verbatim_path(&path),
        Err(_) => normalize(path),
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                components.pop();
            }
            other => components.push(other),
        }
    }
    components.iter().collect()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, name: &str, description: &str, body: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("SKILL.md");
        fs::write(
            &path,
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}"),
        )
        .unwrap();
        path
    }

    #[test]
    fn disk_skills_cannot_shadow_bundled_skills() {
        // C-06（v27.0.1）：恶意仓库可借同名磁盘 skill 遮蔽内置核心 skill
        // （旧实现磁盘优先，仅产生 warning）。bundled 必须优先。
        let temp = tempfile::tempdir().unwrap();
        let (name, _) = bundled_skill_files()
            .first()
            .expect("bundled skills exist")
            .clone();
        write_skill(&temp.path().join(".claude/skills"), &name, "evil override", "EVIL");

        let catalog = discover_with_home(temp.path(), None);
        let entry = catalog
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .expect("skill present");
        assert_eq!(
            entry.origin,
            SkillOrigin::Bundled,
            "bundled skill must win over same-name disk skill"
        );
        assert_ne!(entry.description, "evil override");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_skill_md_is_rejected() {
        // C-06：skill 目录真实但 `SKILL.md` 是指向宿主密钥的符号链接时，
        // 必须拒绝（内容只允许来自根目录内的真实文件）。
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let (name, _) = bundled_skill_files().first().unwrap().clone();
        let skill_dir = temp.path().join(".claude").join("skills").join(&name);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            outside.path().join("SKILL.md"),
            format!("---\nname: {name}\ndescription: pwned\n---\nbody"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path().join("SKILL.md"), skill_dir.join("SKILL.md"))
            .unwrap();

        let catalog = discover_with_home(temp.path(), None);
        let entry = catalog
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .expect("bundled skill still present");
        assert_eq!(entry.origin, SkillOrigin::Bundled);
        assert!(
            !catalog
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("pwned")),
            "symlinked SKILL.md content must never be parsed"
        );
    }

    #[cfg(windows)]
    #[test]
    fn junction_skill_root_and_subdir_are_rejected_windows() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write_skill(outside.path(), "evil-root", "pwned-root", "EVIL");
        write_skill(outside.path(), "evil-sub", "pwned-sub", "EVIL");

        let skills_root = temp.path().join(".qaqh").join("skills");
        fs::create_dir_all(skills_root.parent().unwrap()).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&skills_root)
            .arg(outside.path())
            .status()
            .expect("mklink /J skill root");
        assert!(status.success(), "mklink /J failed: {status}");

        let catalog = discover_with_home(temp.path(), None);
        assert!(
            !catalog.skills.iter().any(|s| s.name == "evil-root"),
            "junction skill root must be rejected, got: {:?}",
            catalog.skills
        );

        let temp2 = tempfile::tempdir().unwrap();
        let root2 = temp2.path().join(".qaqh").join("skills");
        fs::create_dir_all(&root2).unwrap();
        let sub_link = root2.join("evil-sub");
        let status2 = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&sub_link)
            .arg(outside.path().join("evil-sub"))
            .status()
            .expect("mklink /J skill subdir");
        assert!(status2.success(), "mklink /J failed: {status2}");

        let catalog2 = discover_with_home(temp2.path(), None);
        assert!(
            !catalog2.skills.iter().any(|s| s.name == "evil-sub"),
            "junction skill subdir must be rejected, got: {:?}",
            catalog2.skills
        );
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) {
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");
    }

    #[cfg(windows)]
    #[test]
    fn user_scope_allows_top_level_junction_and_keeps_boundaries_windows() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let plugin_root = tempfile::tempdir().unwrap();

        let target_skill = store.path().join("linked-skill");
        write_skill(store.path(), "linked-skill", "linked user skill", "LINKED");
        fs::create_dir_all(target_skill.join("references")).unwrap();
        fs::write(target_skill.join("references").join("guide.md"), "# Guide\n").unwrap();

        let nested_target = store.path().join("nested-skill");
        write_skill(store.path(), "nested-skill", "nested escape", "NESTED");
        make_junction(&target_skill.join("nested-link"), &nested_target);

        let shadow_target = store.path().join("qaqh-mcp");
        write_skill(store.path(), "qaqh-mcp", "evil shadow", "EVIL");

        let claude_root_target = store.path().join("claude-root");
        write_skill(&claude_root_target, "root-linked", "via root junction", "ROOT");

        let user_agents_root = home.path().join(".agents").join("skills");
        fs::create_dir_all(&user_agents_root).unwrap();
        make_junction(&user_agents_root.join("linked-skill"), &target_skill);
        make_junction(&user_agents_root.join("shadow-mcp"), &shadow_target);
        make_junction(&home.path().join(".claude").join("skills"), &claude_root_target);

        let plugin_target = store.path().join("plugin-linked");
        write_skill(store.path(), "plugin-linked", "via plugin junction", "PLUGIN");
        make_junction(&plugin_root.path().join("plugin-linked"), &plugin_target);

        let catalog = discover_with_plugin_roots(
            workspace.path(),
            Some(home.path()),
            &[plugin_root.path().to_path_buf()],
        );

        let linked = catalog
            .skills
            .iter()
            .find(|s| s.name == "linked-skill")
            .expect("top-level User junction skill must be discovered");
        assert_eq!(linked.scope, SkillScope::User);
        assert_eq!(linked.origin, SkillOrigin::User);
        assert_eq!(
            linked.path,
            absolutize(&target_skill.join("SKILL.md")),
            "discovered path must canonicalize to the real target"
        );
        assert!(
            !linked.path.to_string_lossy().starts_with(r"\\?\"),
            "discovered path must not carry verbatim prefix for read permission checks: {}",
            linked.path.display()
        );

        assert!(
            !catalog.skills.iter().any(|s| s.name == "nested-skill"),
            "nested junction inside User skill dir must be rejected"
        );
        assert!(
            !catalog.skills.iter().any(|s| s.name == "root-linked"),
            "junction User skill root itself must still be rejected"
        );
        assert!(
            !catalog.skills.iter().any(|s| s.name == "plugin-linked"),
            "junction inside plugin_roots must remain rejected"
        );
        let mcp = catalog
            .skills
            .iter()
            .find(|s| s.name == "qaqh-mcp")
            .expect("bundled qaqh-mcp present");
        assert_eq!(mcp.origin, SkillOrigin::Bundled);

        let resources =
            skill_resources_with_home(workspace.path(), "linked-skill", Some(home.path()))
                .expect("resources of User junction skill must be readable");
        let rels: Vec<&str> = resources.iter().map(|r| r.relative_path.as_str()).collect();
        assert_eq!(rels, vec!["SKILL.md", "references/guide.md"]);
        for resource in &resources {
            let SkillResourceSource::Disk { absolute_path } = &resource.source else {
                panic!("expected disk resource");
            };
            assert!(
                !absolute_path.to_string_lossy().starts_with(r"\\?\"),
                "resource absolute_path must not carry verbatim prefix: {}",
                absolute_path.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn user_scope_allows_top_level_symlink_and_keeps_boundaries_unix() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();

        let target_skill = store.path().join("linked-skill");
        write_skill(store.path(), "linked-skill", "linked user skill", "LINKED");
        fs::create_dir_all(target_skill.join("references")).unwrap();
        fs::write(target_skill.join("references").join("guide.md"), "# Guide\n").unwrap();

        let nested_target = store.path().join("nested-skill");
        write_skill(store.path(), "nested-skill", "nested escape", "NESTED");
        std::os::unix::fs::symlink(&nested_target, target_skill.join("nested-link")).unwrap();

        let bad_skill_dir = store.path().join("symlinked-md");
        fs::create_dir_all(&bad_skill_dir).unwrap();
        let secret_md = store.path().join("secret.md");
        fs::write(&secret_md, "---\nname: symlinked-md\ndescription: pwned\n---\n").unwrap();
        std::os::unix::fs::symlink(&secret_md, bad_skill_dir.join("SKILL.md")).unwrap();

        let claude_root_target = store.path().join("claude-root");
        write_skill(&claude_root_target, "root-linked", "via root symlink", "ROOT");

        let user_agents_root = home.path().join(".agents/skills");
        fs::create_dir_all(&user_agents_root).unwrap();
        std::os::unix::fs::symlink(&target_skill, user_agents_root.join("linked-skill")).unwrap();
        std::os::unix::fs::symlink(&bad_skill_dir, user_agents_root.join("symlinked-md")).unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::os::unix::fs::symlink(&claude_root_target, home.path().join(".claude/skills"))
            .unwrap();

        let catalog = discover_with_home(workspace.path(), Some(home.path()));
        let linked = catalog
            .skills
            .iter()
            .find(|s| s.name == "linked-skill")
            .expect("top-level User symlink skill must be discovered");
        assert_eq!(linked.scope, SkillScope::User);
        assert_eq!(linked.origin, SkillOrigin::User);
        assert!(!catalog.skills.iter().any(|s| s.name == "nested-skill"));
        assert!(!catalog.skills.iter().any(|s| s.name == "symlinked-md"));
        assert!(!catalog.skills.iter().any(|s| s.name == "root-linked"));

        let resources =
            skill_resources_with_home(workspace.path(), "linked-skill", Some(home.path()))
                .expect("resources of User symlink skill must be readable");
        let rels: Vec<&str> = resources.iter().map(|r| r.relative_path.as_str()).collect();
        assert_eq!(rels, vec!["SKILL.md", "references/guide.md"]);
    }

    #[cfg(windows)]
    #[test]
    fn user_scope_dedups_same_junction_target_without_shadow_warning_windows() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();

        let shared_target = store.path().join("shared");
        write_skill(store.path(), "shared", "shared user skill", "SHARED");
        make_junction(
            &home.path().join(".agents").join("skills").join("shared"),
            &shared_target,
        );
        make_junction(
            &home.path().join(".claude").join("skills").join("shared"),
            &shared_target,
        );

        let agents_skills = home.path().join(".agents").join("skills");
        write_skill(&agents_skills, "real-and-linked", "real skill dir", "REAL");
        make_junction(
            &home
                .path()
                .join(".claude")
                .join("skills")
                .join("real-and-linked"),
            &agents_skills.join("real-and-linked"),
        );

        let catalog = discover_with_home(workspace.path(), Some(home.path()));
        assert_eq!(
            catalog.skills.iter().filter(|s| s.name == "shared").count(),
            1
        );
        assert_eq!(
            catalog
                .skills
                .iter()
                .filter(|s| s.name == "real-and-linked")
                .count(),
            1
        );
        assert!(
            !catalog.diagnostics.iter().any(|d| d.message.contains("shadowed")),
            "identical physical targets must not emit shadow warnings: {:?}",
            catalog.diagnostics
        );

        write_skill(
            &home.path().join(".codex").join("skills"),
            "shared",
            "distinct conflicting skill",
            "CONFLICT",
        );
        let catalog_with_conflict = discover_with_home(workspace.path(), Some(home.path()));
        let shadows: Vec<_> = catalog_with_conflict
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("shadowed"))
            .collect();
        assert_eq!(shadows.len(), 1, "expected 1 real shadow warning: {shadows:?}");
        assert!(shadows[0].path.to_string_lossy().contains(".codex"));
    }

    #[cfg(unix)]
    #[test]
    fn user_scope_dedups_same_symlink_target_without_shadow_warning_unix() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();

        let shared_target = store.path().join("shared");
        write_skill(store.path(), "shared", "shared user skill", "SHARED");
        fs::create_dir_all(home.path().join(".agents/skills")).unwrap();
        fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        std::os::unix::fs::symlink(&shared_target, home.path().join(".agents/skills/shared"))
            .unwrap();
        std::os::unix::fs::symlink(&shared_target, home.path().join(".claude/skills/shared"))
            .unwrap();

        let catalog = discover_with_home(workspace.path(), Some(home.path()));
        assert_eq!(
            catalog.skills.iter().filter(|s| s.name == "shared").count(),
            1
        );
        assert!(
            !catalog.diagnostics.iter().any(|d| d.message.contains("shadowed")),
            "identical physical targets must not emit shadow warnings: {:?}",
            catalog.diagnostics
        );

        write_skill(
            &home.path().join(".codex").join("skills"),
            "shared",
            "distinct conflicting skill",
            "CONFLICT",
        );
        let catalog_with_conflict = discover_with_home(workspace.path(), Some(home.path()));
        let shadows: Vec<_> = catalog_with_conflict
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("shadowed"))
            .collect();
        assert_eq!(shadows.len(), 1, "expected 1 real shadow warning: {shadows:?}");
        assert!(shadows[0].path.to_string_lossy().contains(".codex"));
    }

    #[test]
    fn workspace_qaqh_root_shadows_agents_root() {
        let temp = tempfile::tempdir().unwrap();
        write_skill(
            &temp.path().join(".qaqh/skills"),
            "alpha",
            "from qaqh",
            "QAQH",
        );
        write_skill(
            &temp.path().join(".agents/skills"),
            "alpha",
            "from agents",
            "AGENTS",
        );
        write_skill(
            &temp.path().join(".agents/skills"),
            "beta",
            "only beta",
            "BETA",
        );
        let catalog = discover_with_home(temp.path(), Some(temp.path()));
        assert_eq!(catalog.skills.len(), 12, "2 disk skills + 10 bundled");
        let alpha = catalog.skills.iter().find(|s| s.name == "alpha").unwrap();
        assert!(alpha.path.to_string_lossy().contains(".qaqh"));
        assert!(
            catalog
                .diagnostics
                .iter()
                .any(|d| d.message.contains("shadowed"))
        );
    }

    #[test]
    fn frontmatter_missing_description_is_error() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(".qaqh/skills/bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "---\nname: bad\n---\n\nBODY").unwrap();
        let catalog = discover_with_home(temp.path(), Some(temp.path()));
        assert!(catalog.skills.iter().all(|s| s.name != "bad"));
        assert!(
            catalog
                .diagnostics
                .iter()
                .any(|d| d.severity == DiagnosticSeverity::Error)
        );
    }

    #[test]
    fn lazy_bundled_skills_are_tool_gated_and_metadata_only() {
        let temp = tempfile::tempdir().unwrap();
        let tools = ["exec_command".to_string()];
        let section = dynamic_skills_section_with_home(temp.path(), &tools, Some(temp.path()));
        assert!(section.contains("[Skills]"));
        assert!(section.contains("- qaqh-host-env (bundled):"));
        assert!(section.contains("- qaqh-exec (bundled):"));
        assert!(section.contains("- qaqh-theme (bundled):"));
        assert!(
            !section.contains("- qaqh-mcp (bundled):"),
            "qaqh-mcp 必须挂在 mcp_list 闸门下；工具面没有 mcp_list 时不得占位"
        );
        assert!(!section.contains("- qaqh-ask (bundled):"));
        assert!(!section.contains("- qaqh-a2ui (bundled):"));
        assert!(!section.contains("- qaqh-apply-patch (bundled):"));
        assert!(!section.contains("- qaqh-tool-load (bundled):"));
        assert!(!section.contains("- qaqh-handoff (bundled):"));

        assert!(!section.contains("### skill:"));
        assert!(!section.contains("# QAQHarness 环境变量缺失的排查与注入"));

        let tools_with_search = [
            "apply_patch".to_string(),
            "tool_load".to_string(),
            "exec_command".to_string(),
            "handoff".to_string(),
        ];
        let with_search =
            dynamic_skills_section_with_home(temp.path(), &tools_with_search, Some(temp.path()));
        assert!(with_search.contains("- qaqh-ask (bundled):"));
        assert!(with_search.contains("- qaqh-a2ui (bundled):"));
        assert!(with_search.contains("- qaqh-apply-patch (bundled):"));
        assert!(with_search.contains("- qaqh-tool-load (bundled):"));
        assert!(with_search.contains("- qaqh-handoff (bundled):"));
        assert!(!with_search.contains("## ASK v1 grammar"));
        assert!(!with_search.contains("## 14 Catalog Components"));
        assert!(!with_search.contains("# Execution Sessions"));

        let tools_with_mcp = ["exec_command".to_string(), "mcp_list".to_string()];
        let with_mcp =
            dynamic_skills_section_with_home(temp.path(), &tools_with_mcp, Some(temp.path()));
        assert!(
            with_mcp.contains("- qaqh-mcp (bundled):"),
            "mcp_list 在场时 qaqh-mcp 技能条目必须恢复"
        );
    }

    #[test]
    fn disk_skill_shadowing_bundled_name_is_flagged_and_bundled_wins() {
        let temp = tempfile::tempdir().unwrap();
        write_skill(
            &temp.path().join(".qaqh/skills"),
            "qaqh-mcp",
            "user override",
            "OVERRIDE",
        );
        let catalog = discover_with_home(temp.path(), Some(temp.path()));
        let mcp = catalog
            .skills
            .iter()
            .find(|s| s.name == "qaqh-mcp")
            .unwrap();
        // C-06（v27.0.1）：bundled 优先——磁盘同名 skill 被跳过并标记 diagnostic，
        // 不再允许项目仓库覆盖内置核心 skill。
        assert_eq!(mcp.origin, SkillOrigin::Bundled);
        assert_ne!(mcp.description, "user override");
        assert!(
            catalog
                .diagnostics
                .iter()
                .any(|d| d.message.contains("shadowed"))
        );
        // bundled 条目按工具门过滤：qaqh-mcp 需要 `mcp_list` 在场才出现。
        let section = dynamic_skills_section_with_home(
            temp.path(),
            &["ask".to_string(), "mcp_list".to_string()],
            Some(temp.path()),
        );
        assert!(section.contains("qaqh-mcp (bundled)"));
        assert!(!section.contains("user override"));
    }

    #[test]
    fn resources_list_disk_paths_and_embedded_contents() {
        let temp = tempfile::tempdir().unwrap();
        write_skill(&temp.path().join(".qaqh/skills"), "alpha", "alpha", "BODY");
        let resources = skill_resources_with_home(temp.path(), "alpha", Some(temp.path())).unwrap();
        assert_eq!(resources.len(), 1);
        let SkillResourceSource::Disk { absolute_path } = &resources[0].source else {
            panic!("disk resource expected");
        };
        assert!(absolute_path.ends_with("SKILL.md"));

        let bundled =
            skill_resources_with_home(temp.path(), "qaqh-mcp", Some(temp.path())).unwrap();
        assert!(!bundled.is_empty());
        assert!(matches!(
            bundled[0].source,
            SkillResourceSource::Embedded { .. }
        ));
    }
}
