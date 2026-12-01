
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

pub const MARKETPLACE_MANIFEST_RELATIVE_PATH: &str = ".agents/plugins/marketplace.json";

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
#[serde(tag = "source", rename_all = "lowercase")]
pub enum SourceObject {

    Url {
        url: String,
        #[serde(default)]
        path: String,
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
            PluginSource::Object(_) => None,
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
    let path = market_root.join(MARKETPLACE_MANIFEST_RELATIVE_PATH);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    parse_manifest(&text)
}

fn validate(manifest: &MarketplaceManifest) -> Result<(), String> {
    validate_name(&manifest.name, "marketplace name")?;
    if manifest.plugins.is_empty() {
        return Err(format!("marketplace {:?} lists no plugins", manifest.name));
    }
    for plugin in &manifest.plugins {
        validate_name(&plugin.name, "plugin name")?;
        if let PluginSource::Path(relative) = &plugin.source {
            validate_market_relative_path(relative)?;
        }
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
    fn rejects_out_of_intersection_source_tags() {

        for tag in ["github", "git", "git-subdir", "local"] {
            let text = format!(
                r#"{{ "name": "m", "plugins": [ {{ "name": "p", "source": {{ "source": "{tag}", "url": "https://x" }} }} ] }}"#
            );
            assert!(
                parse_manifest(&text).is_err(),
                "tag {tag:?} must be rejected"
            );
        }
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
