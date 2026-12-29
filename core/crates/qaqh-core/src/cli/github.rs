use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use qaqh_config::config::{McpConfig, McpServerConfig, McpServerOrigin, McpTransportKind};
use qaqh_config::secrets::SecretStore;
use qaqh_config_schema::ConfigStore;
use qaqh_github::auth::{
    CdpLoginConfig, FileCredentialStore, OAuthAppConfig, WebSession, default_credentials_path,
};
use qaqh_github::{GitHubClient, GitHubClientConfig};

const MCP_SERVER_NAME: &str = "github";
const MCP_SECRET_NAME: &str = "github_oauth_token";
const DEFAULT_TOOLSETS: &str = "repos,pull_requests,issues,actions";

pub(super) fn github_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("login") => run_login(),
        Some("login-web") => run_login_web(),
        Some("import-web") => run_import_web(args.get(1..).unwrap_or_default()),
        Some("status") => run_status(),
        Some("sync-mcp") => run_sync_mcp(args.get(1..).unwrap_or_default()),
        Some("logout") => run_logout(),
        _ => {
            eprintln!(
                "usage: qaqh github <login|login-web|import-web <storage-state.json>|status|sync-mcp [--toolsets LIST] [--readonly] [--local-bin PATH]|logout>"
            );
            2
        }
    }
}

fn build_client() -> GitHubClient {
    let store = Arc::new(FileCredentialStore::default_location());
    GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    )
}

fn run_login() -> i32 {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("github login: failed to build tokio runtime: {err}");
            return 1;
        }
    };
    let client = build_client();
    rt.block_on(async move {
        let device = match client.start_oauth_device_flow().await {
            Ok(d) => d,
            Err(err) => {
                eprintln!("github login: failed to start device flow: {err}");
                return 1;
            }
        };
        println!("Open: {}", device.verification_uri);
        println!("Code: {}", device.user_code);
        println!("Waiting for authorization ({}s)...", device.expires_in_secs);
        let cancel = AtomicBool::new(false);
        match client.finish_oauth_device_flow(&device, &cancel).await {
            Ok(snap) => {
                println!(
                    "Signed in as {:?} (scopes={:?}, store={})",
                    snap.login,
                    snap.scopes,
                    default_credentials_path().display()
                );
                println!("Run `qaqh github sync-mcp` to wire this OAuth token into GitHub MCP.");
                0
            }
            Err(err) => {
                eprintln!("github login: authorization failed: {err}");
                1
            }
        }
    })
}

fn run_login_web() -> i32 {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("github login-web: failed to build tokio runtime: {err}");
            return 1;
        }
    };
    let client = build_client();
    println!("Launching local Edge/Chrome via CDP for GitHub login...");
    println!("Sign in to GitHub in the popup window; it will close automatically once captured.");
    rt.block_on(async move {
        let cancel = AtomicBool::new(false);
        match client
            .capture_web_session_via_cdp(&CdpLoginConfig::default(), &cancel)
            .await
        {
            Ok(snap) => {
                println!(
                    "Captured GitHub web session (has_oauth={}, has_web_session={}, store={})",
                    snap.capabilities.has_oauth_token,
                    snap.capabilities.has_web_session,
                    default_credentials_path().display()
                );
                0
            }
            Err(err) => {
                eprintln!("github login-web: {err}");
                1
            }
        }
    })
}

fn run_import_web(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("usage: qaqh github import-web <storage-state.json>");
        return 2;
    };
    let raw = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("github import-web: read {path:?} failed: {err}");
            return 1;
        }
    };
    let session = match WebSession::from_playwright_storage_state_json(
        &raw,
        chrono::Utc::now().timestamp(),
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("github import-web: invalid session: {err}");
            return 1;
        }
    };
    let count = session.cookie_names().len();
    if let Err(err) = build_client().save_web_session(session) {
        eprintln!("github import-web: save failed: {err}");
        return 1;
    }
    println!(
        "Imported {count} github.com cookie(s) into {}",
        default_credentials_path().display()
    );
    0
}

fn run_status() -> i32 {
    let client = build_client();
    let snap = match client.auth_snapshot() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("github status: failed to read credential store: {err}");
            return 1;
        }
    };
    let secrets = SecretStore::default_location();
    let has_mcp_secret = secrets.has_mcp(MCP_SECRET_NAME);
    let has_mcp_server = qaqh_config::Config::load()
        .map(|cfg| cfg.mcp.servers.contains_key(MCP_SERVER_NAME))
        .unwrap_or(false);

    println!("store:       {}", default_credentials_path().display());
    println!("oauth:       {} (login={:?}, scopes={:?})", snap.capabilities.has_oauth_token, snap.login, snap.scopes);
    println!("web_session: {}", snap.capabilities.has_web_session);
    println!("mcp_synced:  server={has_mcp_server} secret={has_mcp_secret}");
    0
}

fn run_logout() -> i32 {
    if let Err(err) = build_client().clear_all_credentials() {
        eprintln!("github logout: failed to clear ~/.qaqh/github/credentials.enc: {err}");
        return 1;
    }
    let secrets = SecretStore::default_location();
    if let Err(err) = secrets.delete_mcp(MCP_SECRET_NAME) {
        eprintln!("github logout: warning: failed to delete MCP secret: {err}");
    }
    println!("Cleared GitHub credentials under ~/.qaqh");
    0
}

fn run_sync_mcp(args: &[String]) -> i32 {
    let mut toolsets = DEFAULT_TOOLSETS.to_owned();
    let mut readonly = false;
    let mut local_bin: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args.get(idx).map(String::as_str) {
            Some("--toolsets") => {
                let Some(val) = args.get(idx + 1) else {
                    eprintln!("github sync-mcp: --toolsets requires a comma-separated list");
                    return 2;
                };
                toolsets = val.clone();
                idx += 2;
            }
            Some("--readonly") => {
                readonly = true;
                idx += 1;
            }
            Some("--local-bin") => {
                let Some(val) = args.get(idx + 1) else {
                    eprintln!("github sync-mcp: --local-bin requires a binary path");
                    return 2;
                };
                local_bin = Some(val.clone());
                idx += 2;
            }
            Some(other) => {
                eprintln!("github sync-mcp: unknown argument {other:?}");
                return 2;
            }
            None => break,
        }
    }

    let token = match build_client().oauth_token() {
        Ok(t) => t,
        Err(err) => {
            eprintln!("github sync-mcp: {err} (run `qaqh github login` first)");
            return 1;
        }
    };

    let config_store = ConfigStore::default_location();
    let secrets = SecretStore::default_location();
    let mut config = match qaqh_config::Config::load() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("github sync-mcp: load config failed: {err}");
            return 1;
        }
    };

    if let Err(err) = sync_token_into_mcp_config(
        token.access_token(),
        &toolsets,
        readonly,
        local_bin.as_deref(),
        &mut config.mcp,
        &secrets,
    ) {
        eprintln!("github sync-mcp: {err}");
        return 1;
    }

    if let Err(err) = config.save_with(&config_store, &secrets) {
        eprintln!("github sync-mcp: save config failed: {err}");
        return 1;
    }
    println!(
        "Synced GitHub OAuth token into ~/.qaqh/secrets.toml (${{secret:{MCP_SECRET_NAME}}}) and configured [mcp.servers.{MCP_SERVER_NAME}]"
    );
    0
}

pub(super) fn sync_default_mcp_from_store() -> Result<(), String> {
    let token = build_client()
        .oauth_token()
        .map_err(|err| format!("read oauth token: {err}"))?;
    let config_store = ConfigStore::default_location();
    let secrets = SecretStore::default_location();
    let mut config = qaqh_config::Config::load().map_err(|err| format!("load config: {err}"))?;
    sync_token_into_mcp_config(
        token.access_token(),
        DEFAULT_TOOLSETS,
        false,
        None,
        &mut config.mcp,
        &secrets,
    )?;
    config
        .save_with(&config_store, &secrets)
        .map_err(|err| format!("save config: {err}"))?;
    Ok(())
}

fn build_remote_mcp_url(toolsets: &str, readonly: bool) -> Result<String, String> {
    let cleaned: Vec<&str> = toolsets
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return Err("toolsets must contain at least one toolset name".into());
    }
    for name in &cleaned {
        if !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(format!("invalid toolset name {name:?}"));
        }
    }
    let joined = cleaned.join(",");
    let suffix = if readonly { "/readonly" } else { "" };
    Ok(format!("https://api.githubcopilot.com/mcp/x/{joined}{suffix}"))
}

fn sync_token_into_mcp_config(
    access_token: &str,
    toolsets: &str,
    readonly: bool,
    local_bin: Option<&str>,
    mcp: &mut McpConfig,
    secrets: &SecretStore,
) -> Result<(), String> {
    secrets.set_mcp(MCP_SECRET_NAME, access_token)?;
    let placeholder = format!("${{secret:{MCP_SECRET_NAME}}}");

    let server = match local_bin {
        Some(bin) if !bin.trim().is_empty() => {
            let mut env = BTreeMap::new();
            env.insert("GITHUB_PERSONAL_ACCESS_TOKEN".to_owned(), placeholder);
            let mut args = vec!["stdio".to_owned(), "--toolsets".to_owned(), toolsets.to_owned()];
            if readonly {
                args.push("--read-only".to_owned());
            }
            McpServerConfig {
                transport: McpTransportKind::Stdio,
                command: bin.trim().to_owned(),
                args,
                env,
                url: String::new(),
                headers: BTreeMap::new(),
                tools: None,
                resources_enabled: false,
                default_timeout_secs: 30,
                max_concurrent_calls: 4,
                cwd: String::new(),
                enabled: true,
                origin: McpServerOrigin::Local,
            }
        }
        _ => {
            let url = build_remote_mcp_url(toolsets, readonly)?;
            let mut headers = BTreeMap::new();
            headers.insert("Authorization".to_owned(), format!("Bearer {placeholder}"));
            McpServerConfig {
                transport: McpTransportKind::Http,
                command: String::new(),
                args: Vec::new(),
                env: BTreeMap::new(),
                url,
                headers,
                tools: None,
                resources_enabled: false,
                default_timeout_secs: 30,
                max_concurrent_calls: 4,
                cwd: String::new(),
                enabled: true,
                origin: McpServerOrigin::Local,
            }
        }
    };

    mcp.servers.insert(MCP_SERVER_NAME.to_owned(), server);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_validated_remote_mcp_urls() {
        assert_eq!(
            build_remote_mcp_url("repos, pull_requests, actions", true).expect("url"),
            "https://api.githubcopilot.com/mcp/x/repos,pull_requests,actions/readonly"
        );
        assert!(build_remote_mcp_url("../evil", false).is_err());
    }

    #[test]
    fn sync_writes_token_to_secret_store_and_only_placeholder_to_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let secrets = SecretStore::new(dir.path().join("secrets.toml"));
        let mut mcp = McpConfig::default();

        sync_token_into_mcp_config(
            "gho_super_secret_token",
            DEFAULT_TOOLSETS,
            false,
            None,
            &mut mcp,
            &secrets,
        )
        .expect("sync");

        assert_eq!(
            secrets.load_mcp(MCP_SECRET_NAME).as_deref(),
            Some("gho_super_secret_token")
        );
        let server = mcp.servers.get(MCP_SERVER_NAME).expect("github server");
        assert_eq!(server.transport, McpTransportKind::Http);
        assert_eq!(
            server.headers.get("Authorization").map(String::as_str),
            Some("Bearer ${secret:github_oauth_token}")
        );
        assert!(
            !server
                .headers
                .values()
                .any(|v| v.contains("gho_super_secret_token")),
            "plaintext token must never enter McpServerConfig"
        );
    }
}
