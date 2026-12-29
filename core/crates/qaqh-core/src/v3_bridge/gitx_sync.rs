//! `ADR-0101` Stage 1：精确暂存、远端同步与单一权威 `grants.json` 桥接。

use std::path::PathBuf;
use std::sync::Arc;

use qaqh_github::auth::{CredentialStore, FileCredentialStore, OAuthAppConfig};
use qaqh_github::{GitHubClient, GitHubClientConfig};
use qaqh_gitx::grants::{GrantLookup, GrantStore, StoredGrantScope};
use qaqh_gitx::remote::{DEFAULT_NETWORK_TIMEOUT, fetch, pull, push, resolve_remote};
use qaqh_gitx::{GitxError, WorktreeManager};
use qaqh_protocol::{
    ErrorCode, GitAuthGrantChallenge, GitAuthGrantMode, GitAuthGrantScope, GitRemoteTransport,
    GitRemoteView, GitxResponse, RpcError, SessionId,
};

use super::{CallContext, RealBackend, bad_request, internal};
use super::gitx::{ensure_session_idle, map_gitx_error};

struct HostCredInfo {
    provider: String,
    login: Option<String>,
    scopes: Vec<String>,
    has_oauth: bool,
}

fn inspect_host_credentials(host: &str) -> HostCredInfo {
    if host.eq_ignore_ascii_case("github.com") {
        let store = FileCredentialStore::default_location();
        match store.load() {
            Ok(creds) => match creds.oauth {
                Some(tok) => HostCredInfo {
                    provider: "GitHub".to_owned(),
                    login: tok.login().map(ToOwned::to_owned),
                    scopes: tok.scopes().to_vec(),
                    has_oauth: true,
                },
                None => HostCredInfo {
                    provider: "GitHub".to_owned(),
                    login: None,
                    scopes: vec!["repo".to_owned(), "workflow".to_owned()],
                    has_oauth: false,
                },
            },
            Err(_) => HostCredInfo {
                provider: "GitHub".to_owned(),
                login: None,
                scopes: vec!["repo".to_owned(), "workflow".to_owned()],
                has_oauth: false,
            },
        }
    } else {
        HostCredInfo {
            provider: host.to_owned(),
            login: None,
            scopes: Vec::new(),
            has_oauth: false,
        }
    }
}

async fn ensure_fresh_host_oauth(host: &str) -> Result<(), RpcError> {
    if !host.eq_ignore_ascii_case("github.com") {
        return Err(RpcError {
            code: ErrorCode::Unauthenticated,
            message: format!("no OAuth credential provider configured for host `{host}`"),
            retryable: false,
        });
    }
    let store = Arc::new(FileCredentialStore::default_location());
    let client = GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    );
    client.oauth_token_refreshed().await.map(|_| ()).map_err(|err| RpcError {
        code: ErrorCode::Unauthenticated,
        message: format!("GitHub OAuth credential unavailable: {err}"),
        retryable: false,
    })
}

fn validate_grant_scope_matches_remote(
    scope: &GitAuthGrantScope,
    host: &str,
    repo_slug: Option<&str>,
) -> Result<(), RpcError> {
    let stored = StoredGrantScope::from_wire(scope);
    if !stored.matches(host, repo_slug) {
        return Err(bad_request(format!(
            "grant scope does not match remote host `{host}` / repo `{}`",
            repo_slug.unwrap_or("<unknown>")
        )));
    }
    Ok(())
}

fn build_challenge(
    remote: &GitRemoteView,
    action_label: &str,
    cred: &HostCredInfo,
    denied_remembered: bool,
) -> GitxResponse {
    GitxResponse::AuthGrantRequired(GitAuthGrantChallenge {
        provider: cred.provider.clone(),
        host: remote.host.clone().unwrap_or_default(),
        repo_slug: remote.repo_slug.clone(),
        login: cred.login.clone(),
        action_label: action_label.to_owned(),
        scopes: cred.scopes.clone(),
        is_ssh_remote: remote.transport == GitRemoteTransport::Ssh,
        denied_remembered,
    })
}

fn current_helper_exe() -> Result<PathBuf, RpcError> {
    std::env::current_exe().map_err(|e| internal(format!("locate qaqh executable: {e}")))
}

async fn authorize_remote_call(
    remote: &GitRemoteView,
    grant: &GitAuthGrantMode,
    action_label: &str,
    grant_store: &GrantStore,
) -> Result<Result<Option<(String, PathBuf)>, GitxResponse>, RpcError> {
    if matches!(grant, GitAuthGrantMode::Anonymous) {
        return Ok(Ok(None));
    }
    let host = remote.host.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    let cred = inspect_host_credentials(&host);
    if remote.transport == GitRemoteTransport::Ssh {
        return match grant {
            GitAuthGrantMode::UseExisting => Ok(Err(build_challenge(remote, action_label, &cred, false))),
            GitAuthGrantMode::AllowOnce | GitAuthGrantMode::AllowAndRemember { .. } => Ok(Ok(None)),
            GitAuthGrantMode::Anonymous => Ok(Ok(None)),
        };
    }
    if remote.transport != GitRemoteTransport::Https || host.is_empty() {
        return Ok(Ok(None));
    }

    match grant {
        GitAuthGrantMode::UseExisting => match grant_store
            .lookup(&host, remote.repo_slug.as_deref())
            .map_err(map_gitx_error)?
        {
            GrantLookup::Unknown => {
                return Ok(Err(build_challenge(remote, action_label, &cred, false)));
            }
            GrantLookup::Denied(_) => {
                return Ok(Err(build_challenge(remote, action_label, &cred, true)));
            }
            GrantLookup::Allowed(_) => {}
        },
        GitAuthGrantMode::AllowOnce => {}
        GitAuthGrantMode::AllowAndRemember { scope } => {
            validate_grant_scope_matches_remote(scope, &host, remote.repo_slug.as_deref())?;
            grant_store
                .set(
                    StoredGrantScope::from_wire(scope),
                    cred.provider.clone(),
                    cred.login.clone(),
                    true,
                )
                .map_err(map_gitx_error)?;
        }
        GitAuthGrantMode::Anonymous => return Ok(Ok(None)),
    }

    if !cred.has_oauth {
        return Err(RpcError {
            code: ErrorCode::Unauthenticated,
            message: format!("OAuth login required for `{host}` (run `qaqh github login`)"),
            retryable: false,
        });
    }
    ensure_fresh_host_oauth(&host).await?;
    let exe = current_helper_exe()?;
    Ok(Ok(Some((host, exe))))
}

pub(super) async fn handle_stage(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    paths: Vec<String>,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::Stage")?;
    backend.session_for(context, &session_id).await?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let count = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        WorktreeManager::new(root).stage(&paths).map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx stage task: {e}")))??;
    Ok(GitxResponse::Staged { count })
}

pub(super) async fn handle_unstage(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    paths: Vec<String>,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::Unstage")?;
    backend.session_for(context, &session_id).await?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let count = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        WorktreeManager::new(root)
            .unstage(&paths)
            .map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx unstage task: {e}")))??;
    Ok(GitxResponse::Unstaged { count })
}

pub(super) async fn handle_commit_staged(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    message: String,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::CommitStaged")?;
    backend.session_for(context, &session_id).await?;
    if message.trim().is_empty() {
        return Err(bad_request("commit message must not be empty"));
    }
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let commit = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        WorktreeManager::new(root)
            .commit_staged(&message)
            .map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx commit_staged task: {e}")))??;
    Ok(GitxResponse::Committed { commit })
}

pub(super) async fn handle_remotes(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
) -> Result<GitxResponse, RpcError> {
    backend.session_for(context, &session_id).await?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let remotes = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        WorktreeManager::new(root).remotes().map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx remotes task: {e}")))??;
    Ok(GitxResponse::Remotes(remotes))
}

pub(super) async fn handle_fetch(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    remote: Option<String>,
    prune: bool,
    grant: GitAuthGrantMode,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::Fetch")?;
    backend.session_for(context, &session_id).await?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let (root, resolved) = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        let resolved = resolve_remote(&root, remote.as_deref()).map_err(map_gitx_error)?;
        Ok::<_, RpcError>((root, resolved))
    })
    .await
    .map_err(|e| internal(format!("gitx fetch resolve task: {e}")))??;

    let grant_store = GrantStore::default();
    let helper = match authorize_remote_call(&resolved, &grant, "拉取远端引用", &grant_store).await? {
        Ok(h) => h,
        Err(challenge) => return Ok(challenge),
    };
    let remote_name = resolved.name.clone();
    let updated_refs = tokio::task::spawn_blocking(move || {
        let cred = helper.as_ref().map(|(h, p)| (h.as_str(), p.as_path()));
        fetch(&root, &remote_name, prune, cred, DEFAULT_NETWORK_TIMEOUT).map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx fetch task: {e}")))??;
    Ok(GitxResponse::Fetched {
        remote: resolved.name,
        updated_refs,
    })
}

pub(super) async fn handle_pull(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    remote: Option<String>,
    branch: Option<String>,
    rebase: bool,
    grant: GitAuthGrantMode,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::Pull")?;
    backend.session_for(context, &session_id).await?;
    // 方案 A（ADR-0101）：Pull 会修改工作树文件，必检会话空闲。
    ensure_session_idle(backend, session_id.as_str())?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let (root, resolved) = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        let resolved = resolve_remote(&root, remote.as_deref()).map_err(map_gitx_error)?;
        Ok::<_, RpcError>((root, resolved))
    })
    .await
    .map_err(|e| internal(format!("gitx pull resolve task: {e}")))??;

    let grant_store = GrantStore::default();
    let helper = match authorize_remote_call(&resolved, &grant, "拉取更新", &grant_store).await? {
        Ok(h) => h,
        Err(challenge) => return Ok(challenge),
    };
    let remote_name = resolved.name.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let cred = helper.as_ref().map(|(h, p)| (h.as_str(), p.as_path()));
        pull(
            &root,
            &remote_name,
            branch.as_deref(),
            rebase,
            cred,
            DEFAULT_NETWORK_TIMEOUT,
        )
        .map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx pull task: {e}")))??;
    Ok(GitxResponse::Pulled {
        remote: outcome.remote,
        branch: outcome.branch,
        head_sha: outcome.head_sha,
        fast_forwarded: outcome.fast_forwarded,
    })
}

pub(super) async fn handle_push(
    backend: &RealBackend,
    context: &CallContext,
    session_id: SessionId,
    remote: Option<String>,
    branch: Option<String>,
    set_upstream: bool,
    force_with_lease: bool,
    grant: GitAuthGrantMode,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::Push")?;
    backend.session_for(context, &session_id).await?;
    let service = backend.service.clone();
    let session = session_id.as_str().to_string();
    let (root, resolved) = tokio::task::spawn_blocking(move || {
        let root = super::workspace::effective_session_workspace(&service, &session)
            .map_err(bad_request)?;
        let resolved = resolve_remote(&root, remote.as_deref()).map_err(map_gitx_error)?;
        Ok::<_, RpcError>((root, resolved))
    })
    .await
    .map_err(|e| internal(format!("gitx push resolve task: {e}")))??;

    let grant_store = GrantStore::default();
    let helper = match authorize_remote_call(&resolved, &grant, "推送提交", &grant_store).await? {
        Ok(h) => h,
        Err(challenge) => return Ok(challenge),
    };
    let remote_name = resolved.name.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let cred = helper.as_ref().map(|(h, p)| (h.as_str(), p.as_path()));
        push(
            &root,
            &remote_name,
            branch.as_deref(),
            set_upstream,
            force_with_lease,
            cred,
            DEFAULT_NETWORK_TIMEOUT,
        )
        .map_err(map_gitx_error)
    })
    .await
    .map_err(|e| internal(format!("gitx push task: {e}")))??;
    Ok(GitxResponse::Pushed {
        remote: outcome.remote,
        branch: outcome.branch,
        upstream: outcome.upstream,
        summary: outcome.summary,
    })
}

pub(super) fn handle_auth_grants(context: &CallContext) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::AuthGrants")?;
    let records = GrantStore::default().load().map_err(map_gitx_error)?;
    Ok(GitxResponse::AuthGrants(
        records.iter().map(|r| r.to_wire()).collect(),
    ))
}

pub(super) fn handle_set_auth_grant(
    context: &CallContext,
    scope: GitAuthGrantScope,
    provider: String,
    allow: bool,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::SetAuthGrant")?;
    let stored_scope = StoredGrantScope::from_wire(&scope);
    let cred = inspect_host_credentials(stored_scope.host());
    let record = GrantStore::default()
        .set(
            stored_scope,
            if provider.trim().is_empty() {
                cred.provider
            } else {
                provider.trim().to_owned()
            },
            cred.login,
            allow,
        )
        .map_err(map_gitx_error)?;
    Ok(GitxResponse::AuthGrantUpdated(record.to_wire()))
}

pub(super) fn handle_revoke_auth_grant(
    context: &CallContext,
    scope: GitAuthGrantScope,
) -> Result<GitxResponse, RpcError> {
    context.identity.require_owner("Gitx::RevokeAuthGrant")?;
    let removed = GrantStore::default()
        .revoke(&StoredGrantScope::from_wire(&scope))
        .map_err(map_gitx_error)?;
    Ok(GitxResponse::AuthGrantRevoked { removed })
}

pub(super) fn map_stage1_error(error: &GitxError) -> Option<RpcError> {
    match error {
        GitxError::EmptyIndex => Some(bad_request(error.to_string())),
        GitxError::LockConflict(_) => Some(RpcError {
            code: ErrorCode::Conflict,
            message: error.to_string(),
            retryable: true,
        }),
        GitxError::Timeout { .. } => Some(RpcError {
            code: ErrorCode::Unavailable,
            message: error.to_string(),
            retryable: true,
        }),
        GitxError::GrantStore(_) => Some(internal(error.to_string())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn unauthorized_remote_call_returns_challenge_without_running_git() {
        let dir = tempfile::tempdir().unwrap();
        let store = GrantStore::new(dir.path().join("grants.json"));
        let remote = GitRemoteView {
            name: "origin".into(),
            fetch_url: "https://github.com/owner/repo.git".into(),
            push_url: "https://github.com/owner/repo.git".into(),
            host: Some("github.com".into()),
            repo_slug: Some("owner/repo".into()),
            transport: GitRemoteTransport::Https,
        };
        let res = authorize_remote_call(&remote, &GitAuthGrantMode::UseExisting, "推送", &store)
            .await
            .unwrap();
        assert!(matches!(
            res,
            Err(GitxResponse::AuthGrantRequired(ref c))
                if c.host == "github.com" && !c.denied_remembered && !c.is_ssh_remote
        ));

        store
            .set(
                StoredGrantScope::Repo {
                    host: "github.com".into(),
                    slug: "owner/repo".into(),
                },
                "GitHub".into(),
                None,
                false,
            )
            .unwrap();
        let denied =
            authorize_remote_call(&remote, &GitAuthGrantMode::UseExisting, "推送", &store)
                .await
                .unwrap();
        assert!(matches!(
            denied,
            Err(GitxResponse::AuthGrantRequired(ref c)) if c.denied_remembered
        ));
    }
}
