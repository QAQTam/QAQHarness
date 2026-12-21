
use crate::marketplace::manifest::{MarketplaceManifest, load_manifest, validate_name};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default, rename = "marketplace")]
    pub marketplaces: Vec<RegisteredMarketplace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredMarketplace {
    pub name: String,

    #[serde(default)]
    pub url: String,

    #[serde(default)]
    pub local: String,
}

pub fn registry_path(home: &Path) -> PathBuf {
    home.join(".qaqh/marketplaces/registry.toml")
}

pub fn cache_root(home: &Path) -> PathBuf {
    home.join(".qaqh/marketplaces/cache")
}

pub fn market_cache_path(home: &Path, name: &str) -> PathBuf {
    cache_root(home).join(name)
}

pub fn load(home: &Path) -> Result<Registry, String> {
    let path = registry_path(home);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Registry::default());
        }
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    toml::from_str(&text).map_err(|error| format!("parse {}: {error}", path.display()))
}

pub fn save(home: &Path, registry: &Registry) -> Result<(), String> {
    let path = registry_path(home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let text =
        toml::to_string_pretty(registry).map_err(|error| format!("serialize registry: {error}"))?;
    std::fs::write(&path, text).map_err(|error| format!("write {}: {error}", path.display()))
}

/// C-05（v27.0.1）：`git clone <url>` 的 `url` 来自 RPC / 模型；`-` 开头的 token
/// 会被 git 当作选项（`--upload-pack=<cmd>` → 宿主 RCE）。scheme 仅允许
/// http(s)（本地 marketplace 走 `local` 参数分支，不走 clone）。
fn validate_remote_url(url: &str) -> Result<(), String> {
    if url.starts_with('-') {
        return Err("marketplace url 不能以 '-' 开头（git 选项注入）".to_string());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("marketplace url 不能包含空白或控制字符".to_string());
    }
    let lower = url.to_ascii_lowercase();
    let http = lower.starts_with("http://") && lower.len() > "http://".len();
    let https = lower.starts_with("https://") && lower.len() > "https://".len();
    if !http && !https {
        return Err("marketplace url 仅支持 http(s)（本地路径请用 local 参数）".to_string());
    }
    Ok(())
}

pub fn add(
    home: &Path,
    name: &str,
    url: &str,
    local: &str,
) -> Result<RegisteredMarketplace, String> {
    validate_name(name, "marketplace name")?;
    if url.is_empty() == local.is_empty() {
        return Err("marketplace add: 需要 url 或 local 二选一".to_string());
    }
    let mut registry = load(home)?;
    if registry.marketplaces.iter().any(|m| m.name == name) {
        return Err(format!("marketplace {name:?} 已注册（先 remove 再 add）"));
    }
    let entry = RegisteredMarketplace {
        name: name.to_string(),
        url: url.to_string(),
        local: local.to_string(),
    };
    if url.is_empty() {
        let root = Path::new(&entry.local);
        if !root.is_dir() {
            return Err(format!("local marketplace root 不存在: {}", root.display()));
        }
        load_manifest(root)?;
    } else {
        validate_remote_url(url)?;
        let dest = market_cache_path(home, name);
        if dest.exists() {
            return Err(format!(
                "缓存目录已存在（先 remove 或手删）: {}",
                dest.display()
            ));
        }
        // C-05（v27.0.1）：`protocol.file.allow=never` 关闭 file 协议与本地路径
        // clone，`core.symlinks=false` 阻断符号链接投毒，`--` 终结选项解析。
        git(&[
            "-c",
            "protocol.file.allow=never",
            "-c",
            "core.symlinks=false",
            "clone",
            "--depth",
            "1",
            "--",
            url,
            &dest.as_os_str().to_string_lossy(),
        ])?;
        if let Err(error) = load_manifest(&dest) {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(format!("clone 成功但清单不可读，已回滚缓存: {error}"));
        }
    }
    registry.marketplaces.push(entry.clone());
    save(home, &registry)?;
    Ok(entry)
}

pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    let mut registry = load(home)?;
    let before = registry.marketplaces.len();
    registry.marketplaces.retain(|m| m.name != name);
    if registry.marketplaces.len() == before {
        return Err(format!("marketplace {name:?} 未注册"));
    }
    save(home, &registry)?;
    let dest = market_cache_path(home, name);
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|error| format!("remove {}: {error}", dest.display()))?;
    }
    Ok(())
}

pub fn update(home: &Path, name: &str) -> Result<(), String> {
    let registry = load(home)?;
    let entry = registry
        .marketplaces
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| format!("marketplace {name:?} 未注册"))?;
    if !entry.local.is_empty() {
        return Ok(());
    }
    let cache = market_cache_path(home, name);
    git(&[
        "-C",
        &cache.as_os_str().to_string_lossy(),
        "pull",
        "--ff-only",
    ])?;
    load_manifest(&cache)?;
    Ok(())
}

pub fn resolve_root(home: &Path, name: &str) -> Result<PathBuf, String> {
    let registry = load(home)?;
    let entry = registry
        .marketplaces
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| format!("marketplace {name:?} 未注册（先 add）"))?;
    if entry.local.is_empty() {
        Ok(market_cache_path(home, name))
    } else {
        Ok(PathBuf::from(&entry.local))
    }
}

fn git(args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .output()
        .map_err(|error| format!("运行 git 失败（PATH 里没有 git？）: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn list_with_manifests(
    home: &Path,
) -> Vec<(RegisteredMarketplace, Result<MarketplaceManifest, String>)> {
    let Ok(registry) = load(home) else {
        return Vec::new();
    };
    registry
        .marketplaces
        .iter()
        .map(|entry| {
            let root = if entry.local.is_empty() {
                market_cache_path(home, &entry.name)
            } else {
                PathBuf::from(&entry.local)
            };
            (entry.clone(), load_manifest(&root))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_market(root: &Path, name: &str, plugin: &str) {
        let dir = root.join(".agents/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("marketplace.json"),
            format!(
                r#"{{ "name": "{name}", "plugins": [ {{ "name": "{plugin}", "source": "./plugins/{plugin}" }} ] }}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn remote_url_validation_blocks_option_injection_and_non_http_schemes() {
        // C-05（v27.0.1）：`git clone <url>` 的 url 可控；`-` 开头会被 git 当作
        // 选项（如 `--upload-pack=<cmd>` → 宿主 RCE），scheme 仅 http(s) 白名单。
        for url in [
            "--upload-pack=calc",
            "--depth=1",
            "file:///C:/Windows/Temp/x",
            "ssh://git@github.com/a/b",
            "git@github.com:a/b.git",
            "",
        ] {
            assert!(
                validate_remote_url(url).is_err(),
                "url {url:?} must be rejected"
            );
        }
        for url in ["https://github.com/a/b", "http://127.0.0.1:8080/m.git"] {
            assert!(
                validate_remote_url(url).is_ok(),
                "url {url:?} must be accepted"
            );
        }
    }

    #[test]
    fn add_rejects_malicious_remote_url_without_invoking_git() {
        let home = tempfile::tempdir().unwrap();
        let error = add(home.path(), "evil", "--upload-pack=calc", "").unwrap_err();
        assert!(
            error.contains("marketplace url"),
            "expected url validation error, got: {error}"
        );
        assert!(load(home.path()).unwrap().marketplaces.is_empty());
    }

    #[test]
    fn add_local_roundtrip_and_remove() {
        let home = tempfile::tempdir().unwrap();
        let market = tempfile::tempdir().unwrap();
        write_market(market.path(), "my-plugins", "commit-helper");

        let entry = add(
            home.path(),
            "my-plugins",
            "",
            market.path().to_string_lossy().as_ref(),
        )
        .unwrap();
        assert_eq!(entry.name, "my-plugins");

        let registry = load(home.path()).unwrap();
        assert_eq!(registry.marketplaces.len(), 1);

        let root = resolve_root(home.path(), "my-plugins").unwrap();
        let manifest = load_manifest(&root).unwrap();
        assert_eq!(manifest.plugins[0].name, "commit-helper");

        remove(home.path(), "my-plugins").unwrap();
        assert!(load(home.path()).unwrap().marketplaces.is_empty());
    }

    #[test]
    fn add_requires_exactly_one_of_url_local() {
        let home = tempfile::tempdir().unwrap();
        assert!(add(home.path(), "m", "", "").is_err());
        assert!(add(home.path(), "m", "https://x", "D:/y").is_err());
    }

    #[test]
    fn add_rejects_market_without_manifest() {
        let home = tempfile::tempdir().unwrap();
        let market = tempfile::tempdir().unwrap();
        assert!(
            add(
                home.path(),
                "m",
                "",
                market.path().to_string_lossy().as_ref()
            )
            .is_err()
        );
    }
}
