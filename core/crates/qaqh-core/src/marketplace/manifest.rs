
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

pub const MARKETPLACE_MANIFEST_RELATIVE_PATH: &str = ".agents/plugins/marketplace.json";

pub const MARKETPLACE_MANIFEST_CANDIDATES: [&str; 2] = [
    MARKETPLACE_MANIFEST_RELATIVE_PATH,
    ".claude-plugin/marketplace.json",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceManifest {
    pub name: String,
    #[serde(default)]
    pub owner: Option<MarketplaceOwner>,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceOwner {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginEntry {
    pub name: String,
    pub source: PluginSource,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PluginSource {

    Path(String),
    Object(SourceObject),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum SourceObject {

    Local {
        path: String,
    },
    Url {
        url: String,
        #[serde(default)]
        path: String,
        #[serde(default, rename = "ref")]
        git_ref: String,
    },
    Git {
        url: String,
        #[serde(default)]
        path: String,
        #[serde(default, rename = "ref")]
        git_ref: String,
    },
    Github {
        repo: String,
        #[serde(default)]
        path: String,
        #[serde(default, rename = "ref")]
        git_ref: String,
    },
    GitSubdir {
        url: String,
        #[serde(default)]
        path: String,
        #[serde(default, rename = "ref")]
        git_ref: String,
    },
    Npm {
        package: String,
        #[serde(default)]
        version: String,
    },
}

impl PluginSource {

    pub fn market_relative_path(&self) -> Option<&str> {
        match self {
            PluginSource::Path(path) => Some(path),
            PluginSource::Object(SourceObject::Local { path }) => Some(path),
            PluginSource::Object(_) => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            PluginSource::Path(_) => "path",
            PluginSource::Object(SourceObject::Local { .. }) => "local",
            PluginSource::Object(SourceObject::Url { .. }) => "url",
            PluginSource::Object(SourceObject::Git { .. }) => "git",
            PluginSource::Object(SourceObject::Github { .. }) => "github",
            PluginSource::Object(SourceObject::GitSubdir { .. }) => "git-subdir",
            PluginSource::Object(SourceObject::Npm { .. }) => "npm",
        }
    }
}

pub fn parse_manifest(text: &str) -> Result<MarketplaceManifest, String> {
    let manifest: MarketplaceManifest = serde_json::from_str(text)
        .map_err(|error| format!("marketplace manifest parse failed: {error}"))?;
    validate(&manifest)?;
    Ok(manifest)
}

pub fn load_manifest(market_root: &Path) -> Result<MarketplaceManifest, String> {
    let mut tried = Vec::new();
    for relative in MARKETPLACE_MANIFEST_CANDIDATES {
        let path = market_root.join(relative);
        match std::fs::read_to_string(&path) {
            Ok(text) => return parse_manifest(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tried.push(path.display().to_string());
            }
            Err(error) => {
                return Err(format!("read {}: {error}", path.display()));
            }
        }
    }
    Err(format!(
        "marketplace {:?} 缺少清单（按序探测 {}）",
        market_root.display(),
        tried.join(" -> ")
    ))
}

fn validate(manifest: &MarketplaceManifest) -> Result<(), String> {
    validate_name(&manifest.name, "marketplace name")?;
    if manifest.plugins.is_empty() {
        return Err(format!("marketplace {:?} lists no plugins", manifest.name));
    }
    for plugin in &manifest.plugins {
        validate_name(&plugin.name, "plugin name")?;
        match &plugin.source {
            PluginSource::Path(relative) => validate_market_relative_path(relative)?,
            PluginSource::Object(SourceObject::Local { path }) => {
                validate_market_relative_path(path)?;
            }
            PluginSource::Object(SourceObject::Url { url, path, .. })
            | PluginSource::Object(SourceObject::Git { url, path, .. })
            | PluginSource::Object(SourceObject::GitSubdir { url, path, .. }) => {
                validate_remote_url(url)?;
                if !path.is_empty() {
                    validate_market_relative_path(path)?;
                }
            }
            PluginSource::Object(SourceObject::Github { repo, path, .. }) => {
                validate_github_repo(repo)?;
                if !path.is_empty() {
                    validate_market_relative_path(path)?;
                }
            }
            PluginSource::Object(SourceObject::Npm { package, .. }) => {
                if package.trim().is_empty() {
                    return Err(format!("plugin {:?}: npm package 不得为空", plugin.name));
                }
            }
        }
    }
    Ok(())
}

fn validate_remote_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("remote source url must not be empty".to_string());
    }
    let ok = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("git@");
    if !ok {
        return Err(format!(
            "remote source url {url:?} must start with https:// / http:// / ssh:// / git@"
        ));
    }
    Ok(())
}

fn validate_github_repo(repo: &str) -> Result<(), String> {
    let repo = repo.trim();
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty()
        || name.is_empty()
        || parts.next().is_some()
        || matches!(owner, "." | "..")
        || matches!(name, "." | "..")
        || owner.starts_with('.')
        || name.starts_with('.')
        || !owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "github repo {repo:?} must be `owner/name` (仅 ASCII 字母数字与 `-`/`_`/`.`)"
        ));
    }
    Ok(())
}

pub(crate) fn validate_name(name: &str, what: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("{what} must be 1..=64 chars, got {name:?}"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!("{what} {name:?} must match [a-z0-9_-]+"));
    }
    Ok(())
}

fn validate_market_relative_path(relative: &str) -> Result<(), String> {
    if relative.is_empty() {
        return Err("plugin source path must not be empty".to_string());
    }
    if relative.contains('\\') {
        return Err(format!(
            "plugin source path {relative:?} must use forward slashes"
        ));
    }
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            other => {
                return Err(format!(
                    "plugin source path {relative:?} contains a non-normal component: {other:?}"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_neutral_canonical_manifest() {
        let text = r#"{
            "name": "my-plugins",
            "owner": { "name": "qaq" },
            "plugins": [
                { "name": "commit-helper", "source": "./plugins/commit-helper",
                  "description": "d", "version": "1.0.0", "category": "workflow" },
                { "name": "remote-tool", "source": { "source": "url", "url": "https://example.com/x.git", "path": "pkg" } },
                { "name": "npm-tool", "source": { "source": "npm", "package": "pkg" } }
            ]
        }"#;
        let manifest = parse_manifest(text).unwrap();
        assert_eq!(manifest.name, "my-plugins");
        assert_eq!(manifest.plugins.len(), 3);
        assert_eq!(
            manifest.plugins[0].source.market_relative_path(),
            Some("./plugins/commit-helper")
        );
        assert!(manifest.plugins[1].source.market_relative_path().is_none());
    }

    #[test]
    fn accepts_claude_and_codex_source_union() {
        let text = r#"{
            "name": "union",
            "plugins": [
                { "name": "p1", "source": { "source": "local", "path": "./plugins/p1" } },
                { "name": "p2", "source": { "source": "github", "repo": "owner/repo", "ref": "main", "path": "pkg" } },
                { "name": "p3", "source": { "source": "git-subdir", "url": "https://example.com/x.git", "path": "pkg", "ref": "v1" } },
                { "name": "p4", "source": { "source": "git", "url": "https://example.com/y.git" } },
                { "name": "p5", "source": { "source": "url", "url": "https://example.com/z.git", "path": "pkg" } },
                { "name": "p6", "source": { "source": "npm", "package": "@scope/pkg", "version": "1.2.3" } }
            ]
        }"#;
        let manifest = parse_manifest(text).expect("union manifest must parse");
        assert_eq!(manifest.plugins.len(), 6);
        assert_eq!(manifest.plugins[0].source.market_relative_path(), Some("./plugins/p1"));
        for plugin in &manifest.plugins[1..] {
            assert!(
                plugin.source.market_relative_path().is_none(),
                "remote source {:?} must not resolve inside the marketplace",
                plugin.source.kind()
            );
        }
        assert_eq!(manifest.plugins[0].source.kind(), "local");
        assert_eq!(manifest.plugins[2].source.kind(), "git-subdir");
    }

    #[test]
    fn rejects_unknown_source_tags_and_malformed_remote_fields() {
        for tag in ["svn", "", "Git", "github-app"] {
            let text = format!(
                r#"{{ "name": "m", "plugins": [ {{ "name": "p", "source": {{ "source": "{tag}", "url": "https://x" }} }} ] }}"#
            );
            assert!(parse_manifest(&text).is_err(), "tag {tag:?} must be rejected");
        }

        for body in [
            r#"{ "source": "github", "repo": "owner-only" }"#,
            r#"{ "source": "github", "repo": "a/b/c" }"#,
            r#"{ "source": "github", "repo": "../evil" }"#,
            r#"{ "source": "local", "path": "../escape" }"#,
            r#"{ "source": "local", "path": "/abs" }"#,
            r#"{ "source": "git-subdir", "url": "file:///etc/passwd", "path": "p" }"#,
            r#"{ "source": "git-subdir", "url": "https://x", "path": "../up" }"#,
            r#"{ "source": "npm", "package": "  " }"#,
            r#"{ "source": "url" }"#,
        ] {
            let text = format!(r#"{{ "name": "m", "plugins": [ {{ "name": "p", "source": {body} }} ] }}"#);
            assert!(parse_manifest(&text).is_err(), "body {body} must fail closed");
        }
    }

    #[test]
    fn load_manifest_probes_agents_then_claude_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let claude_dir = dir.path().join(".claude-plugin");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("marketplace.json"),
            r#"{ "name": "m", "plugins": [ { "name": "p", "source": "./plugins/p" } ] }"#,
        )
        .unwrap();
        let manifest = load_manifest(dir.path()).expect("claude-plugin 清单元");
        assert_eq!(manifest.name, "m");

        let agents_dir = dir.path().join(".agents/plugins");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("marketplace.json"),
            r#"{ "name": "agents-wins", "plugins": [ { "name": "p", "source": "./plugins/p" } ] }"#,
        )
        .unwrap();
        let manifest = load_manifest(dir.path()).expect("agents 清单优先");
        assert_eq!(
            manifest.name, "agents-wins",
            "`.agents/plugins` 必须优先于 `.claude-plugin`"
        );
    }

    #[test]
    fn load_manifest_lists_probed_paths_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let error = load_manifest(dir.path()).expect_err("missing manifest must fail");
        assert!(error.contains(".agents/plugins/marketplace.json"), "{error}");
        assert!(error.contains(".claude-plugin/marketplace.json"), "{error}");
    }

    #[test]
    fn rejects_path_escape() {

        for relative in ["../escape", "/abs", "a\\\\b", ""] {
            let text = format!(
                r#"{{ "name": "m", "plugins": [ {{ "name": "p", "source": "{relative}" }} ] }}"#
            );
            assert!(
                parse_manifest(&text).is_err(),
                "path {relative:?} must be rejected"
            );
        }
    }
}
