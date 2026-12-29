//! 短命 Git 凭据助手子命令：`qaqh git-credential get`。
//! 仅响应 `protocol=https` 且 `host` 大小写不敏感精确匹配已支持宿主（当前为 `github.com`）；
//! 其余情况零输出退出，交由 `GIT_TERMINAL_PROMPT=0` fail-closed 拒绝。

use std::io::{self, Read as _};
use std::sync::Arc;

use qaqh_github::auth::{FileCredentialStore, OAuthAppConfig};
use qaqh_github::{GitHubClient, GitHubClientConfig};

fn parse_credential_input(raw: &str) -> (Option<String>, Option<String>) {
    let mut protocol = None;
    let mut host = None;
    for line in raw.lines() {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "protocol" => protocol = Some(v.trim().to_ascii_lowercase()),
                "host" => host = Some(v.trim().to_ascii_lowercase()),
                _ => {}
            }
        }
    }
    (protocol, host)
}

fn host_is_exact_github(protocol: Option<&str>, host: Option<&str>) -> bool {
    protocol == Some("https") && host == Some("github.com")
}

pub(super) fn git_credential_cli(args: &[String]) -> i32 {
    if args.first().map(String::as_str) != Some("get") {
        // Git 也会在成功/失败后回调 `store` / `erase`；本助手不接管持久化写入。
        return 0;
    }
    let mut input = String::new();
    if io::stdin().take(16 * 1024).read_to_string(&mut input).is_err() {
        return 0;
    }
    let (protocol, host) = parse_credential_input(&input);
    if !host_is_exact_github(protocol.as_deref(), host.as_deref()) {
        return 0;
    }

    let store = Arc::new(FileCredentialStore::default_location());
    let client = GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    );
    let token = match client.oauth_token() {
        Ok(t) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if t.is_expired_at(now, 60) {
                let Ok(rt) = super::build_cli_runtime() else {
                    return 0;
                };
                match rt.block_on(client.oauth_token_refreshed()) {
                    Ok(fresh) => fresh,
                    Err(_) => return 0,
                }
            } else {
                t
            }
        }
        Err(_) => return 0,
    };
    println!("username=x-access-token");
    println!("password={}", token.access_token());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictly_matches_https_exact_github_host_only() {
        let (p, h) = parse_credential_input("protocol=https\nhost=GitHub.com\npath=a/b.git\n\n");
        assert!(host_is_exact_github(p.as_deref(), h.as_deref()));

        for bad in [
            "protocol=http\nhost=github.com\n",
            "protocol=ssh\nhost=github.com\n",
            "protocol=https\nhost=evil.github.com\n",
            "protocol=https\nhost=github.com.evil.com\n",
            "protocol=https\nhost=gitee.com\n",
            "host=github.com\n",
            "protocol=https\n",
        ] {
            let (p, h) = parse_credential_input(bad);
            assert!(!host_is_exact_github(p.as_deref(), h.as_deref()), "accepted: {bad:?}");
        }
    }
}
