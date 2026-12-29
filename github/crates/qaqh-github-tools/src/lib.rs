#![cfg_attr(not(test), forbid(unsafe_code))]

mod auth_tools;
mod ci_tools;
mod repo_tools;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use qaqh_github::auth::{FileCredentialStore, OAuthAppConfig};
use qaqh_github::types::AuthSnapshot;
use qaqh_github::{GitHubClient, GitHubClientConfig};
use qaqh_protocol::{AuthInteractionView, InteractionResolution};
use qaqh_tool_core::v2::{
    ErasedAsyncTool, ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure,
};
use qaqh_tool_core::{ToolCallContext, ToolInteractionHost};

pub type OnOAuthSaved = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct GitHubToolDeps {
    pub client_factory: Arc<dyn Fn() -> GitHubClient + Send + Sync>,
    pub interaction_host: Option<Arc<dyn ToolInteractionHost>>,
    pub on_oauth_saved: Option<OnOAuthSaved>,
}

impl GitHubToolDeps {
    pub(crate) fn client(&self) -> GitHubClient {
        (self.client_factory)()
    }
}

pub fn default_github_client() -> GitHubClient {
    let store = Arc::new(FileCredentialStore::default_location());
    GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    )
}

/// Builds the native GitHub tool surface (auth, CI aggregation/live logs/control,
/// and read-only Issues/PRs/Releases inspection).
pub fn build_github_tools(
    interaction_host: Option<Arc<dyn ToolInteractionHost>>,
    on_oauth_saved: Option<OnOAuthSaved>,
) -> Vec<ErasedAsyncTool> {
    build_github_tools_with_client(
        Arc::new(default_github_client),
        interaction_host,
        on_oauth_saved,
    )
}

pub fn build_github_tools_with_client(
    client_factory: Arc<dyn Fn() -> GitHubClient + Send + Sync>,
    interaction_host: Option<Arc<dyn ToolInteractionHost>>,
    on_oauth_saved: Option<OnOAuthSaved>,
) -> Vec<ErasedAsyncTool> {
    let deps = GitHubToolDeps {
        client_factory,
        interaction_host,
        on_oauth_saved,
    };
    vec![
        ErasedAsyncTool::erase(auth_tools::GitHubAuthStatusTool::new(deps.clone())),
        ErasedAsyncTool::erase(auth_tools::GitHubLoginTool::new(deps.clone())),
        ErasedAsyncTool::erase(ci_tools::GitHubCiStatusTool::new(deps.clone())),
        ErasedAsyncTool::erase(ci_tools::GitHubCiLogsTool::new(deps.clone())),
        ErasedAsyncTool::erase(ci_tools::GitHubCiControlTool::new(deps.clone())),
        ErasedAsyncTool::erase(repo_tools::GitHubIssuesTool::new(deps.clone())),
        ErasedAsyncTool::erase(repo_tools::GitHubPullsTool::new(deps.clone())),
        ErasedAsyncTool::erase(repo_tools::GitHubReleasesTool::new(deps)),
    ]
}

pub(crate) fn exec_failure(reason: impl Into<String>, hint: Option<String>) -> ToolFailure {
    let failure = ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::io_fault(),
        ErrorDetail::IoFault {
            reason: reason.into(),
        },
    );
    match hint {
        Some(h) => failure.with_hint(h),
        None => failure,
    }
}

pub(crate) fn field_failure(field: &str, reason: impl Into<String>) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::ArgsDecode,
        ToolErrorCode::field_violation(),
        ErrorDetail::FieldViolation {
            field: field.to_owned(),
            reason: reason.into(),
        },
    )
}

/// Ensures valid GitHub OAuth credentials exist; if unauthenticated and a `ToolInteractionHost`
/// is connected, raises a trusted native `InteractionKind::Auth` card, polls Device Flow in the
/// same turn, persists DPAPI credentials, triggers MCP sync, and resumes cleanly.
pub(crate) async fn ensure_oauth_interactive(
    deps: &GitHubToolDeps,
    ctx: &ToolCallContext,
    force_relogin: bool,
) -> Result<(AuthSnapshot, bool, Option<String>), ToolFailure> {
    let client = deps.client();
    if !force_relogin
        && let Ok(snap) = client.auth_snapshot()
        && snap.capabilities.has_oauth_token
    {
        return Ok((snap, false, None));
    }

    let Some(host) = deps.interaction_host.as_ref() else {
        return Err(exec_failure(
            "GitHub OAuth not authenticated and no interactive UI host is attached",
            Some("Run `qaqh github login` in a terminal to sign in via Device Flow.".into()),
        ));
    };

    let device = client.start_oauth_device_flow().await.map_err(|err| {
        exec_failure(
            format!("failed to start GitHub OAuth Device Flow: {err}"),
            Some("Check network/proxy connectivity to github.com and retry.".into()),
        )
    })?;

    let expires_at_ms = chrono::Utc::now()
        .timestamp_millis()
        .saturating_add(i64::try_from(device.expires_in_secs).unwrap_or(900) * 1000);
    let expires_at_ms = u64::try_from(expires_at_ms).ok();

    let auth_view = AuthInteractionView {
        provider: "github".to_owned(),
        user_code: device.user_code.clone(),
        verification_uri: device.verification_uri.clone(),
        scopes: vec!["repo".into(), "workflow".into(), "read:org".into()],
    };
    let active = host
        .raise_auth_interaction(
            ctx.call_id.clone(),
            "GitHub 授权登录".to_owned(),
            format!(
                "请在浏览器打开 {} 并输入验证码 {} 完成授权（凭据将加密保存至 ~/.qaqh）。",
                device.verification_uri, device.user_code
            ),
            auth_view,
            expires_at_ms,
        )
        .await
        .map_err(|err| exec_failure(format!("failed to show GitHub login card: {err}"), None))?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_for_poll = Arc::clone(&cancel_flag);
    let client_for_poll = deps.client();
    let device_for_poll = device.clone();

    let mut poll_handle = tokio::spawn(async move {
        client_for_poll
            .finish_oauth_device_flow(&device_for_poll, &cancel_for_poll)
            .await
    });

    let user_cancel = active.cancel.clone();
    let turn_cancel = ctx.cancellation.clone();

    enum Outcome {
        PollDone(Result<Result<AuthSnapshot, qaqh_github::GitHubError>, tokio::task::JoinError>),
        UserDismissed,
        TurnCancelled,
    }

    let outcome = tokio::select! {
        res = &mut poll_handle => Outcome::PollDone(res),
        _ = user_cancel.cancelled() => Outcome::UserDismissed,
        _ = turn_cancel.cancelled() => Outcome::TurnCancelled,
    };

    match outcome {
        Outcome::UserDismissed => {
            cancel_flag.store(true, Ordering::Relaxed);
            poll_handle.abort();
            active.finish(Some(InteractionResolution::Dismissed)).await;
            Err(exec_failure(
                "user cancelled GitHub OAuth login",
                Some("Ask the user before retrying github_login.".into()),
            ))
        }
        Outcome::TurnCancelled => {
            cancel_flag.store(true, Ordering::Relaxed);
            poll_handle.abort();
            active.finish(None).await;
            Err(exec_failure("turn cancelled while waiting for GitHub login", None))
        }
        Outcome::PollDone(Ok(Ok(snap))) => {
            let mcp_note = deps
                .on_oauth_saved
                .as_ref()
                .map(|cb| match cb() {
                    Ok(()) => "synced to GitHub MCP".to_owned(),
                    Err(err) => format!("MCP sync warning: {err}"),
                });
            active
                .finish(Some(InteractionResolution::AuthCompleted {
                    account: snap.login.clone(),
                }))
                .await;
            Ok((snap, true, mcp_note))
        }
        Outcome::PollDone(Ok(Err(err))) => {
            active.finish(Some(InteractionResolution::Abandoned)).await;
            Err(exec_failure(
                format!("GitHub OAuth Device Flow failed: {err}"),
                Some("Retry github_login to issue a fresh device code.".into()),
            ))
        }
        Outcome::PollDone(Err(join_err)) => {
            active.finish(Some(InteractionResolution::Abandoned)).await;
            Err(exec_failure(
                format!("GitHub OAuth poll task aborted: {join_err}"),
                None,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;

    use qaqh_github::auth::{CredentialStore, MemoryCredentialStore, OAuthAppConfig};
    use qaqh_tool_core::permission::PermissionLevel;
    use qaqh_tool_core::tool_api::{
        ActiveAuthInteraction, BoxInteractionFuture, CancellationToken, SandboxMode, SandboxSpec,
        ToolCallSource,
    };
    use qaqh_tool_core::v2::NativeToolRegistry;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    struct StubInteractionHost {
        seen_views: Arc<Mutex<Vec<AuthInteractionView>>>,
        resolutions: Arc<Mutex<Vec<Option<InteractionResolution>>>>,
        auto_cancel: bool,
    }

    impl ToolInteractionHost for StubInteractionHost {
        fn raise_auth_interaction(
            &self,
            _call_id: String,
            _title: String,
            _body: String,
            auth: AuthInteractionView,
            _expires_at_ms: Option<u64>,
        ) -> BoxInteractionFuture<'_, Result<ActiveAuthInteraction, String>> {
            let seen = Arc::clone(&self.seen_views);
            let resolutions = Arc::clone(&self.resolutions);
            let auto_cancel = self.auto_cancel;
            Box::pin(async move {
                seen.lock().expect("lock").push(auth);
                let cancel = CancellationToken::new();
                if auto_cancel {
                    let c = cancel.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        c.cancel();
                    });
                }
                let finish_fn = Box::new(move |res: Option<InteractionResolution>| {
                    Box::pin(async move {
                        resolutions.lock().expect("lock").push(res);
                    })
                        as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
                });
                Ok(ActiveAuthInteraction::new(
                    "int_test_auth".into(),
                    cancel,
                    finish_fn,
                ))
            })
        }
    }

    fn test_ctx() -> ToolCallContext {
        ToolCallContext {
            call_id: "call_gh_1".into(),
            session_id: "ses_gh_1".into(),
            workspace_root: PathBuf::from("."),
            permission_level: PermissionLevel::ReadOnly,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        }
    }

    #[test]
    fn github_tools_register_cleanly_in_native_registry() {
        let tools = build_github_tools(None, None);
        let registry = NativeToolRegistry::build(tools).expect("unique tool names");
        for name in [
            "github_auth_status",
            "github_login",
            "github_ci_status",
            "github_ci_logs",
            "github_ci_control",
            "github_issues",
            "github_pulls",
            "github_releases",
        ] {
            assert!(registry.snapshot().get(name).is_some(), "missing tool {name}");
        }
    }

    #[tokio::test]
    async fn interactive_login_raises_auth_card_completes_and_triggers_mcp_sync() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            for idx in 0..3 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = match idx {
                    0 => r#"{"device_code":"dev_1","user_code":"TEST-9988","verification_uri":"https://github.com/login/device","expires_in":600,"interval":1}"#,
                    1 => r#"{"access_token":"gho_mock_ok","token_type":"bearer","scope":"repo workflow"}"#,
                    _ => r#"{"login":"QAQTam"}"#,
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let store: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::default());
        let base = format!("http://{addr}");
        let client_factory: Arc<dyn Fn() -> GitHubClient + Send + Sync> = {
            let store = Arc::clone(&store);
            let base = base.clone();
            Arc::new(move || {
                GitHubClient::new(
                    Arc::clone(&store),
                    GitHubClientConfig {
                        api_base_url: base.clone(),
                        web_base_url: base.clone(),
                        oauth_app: Some(OAuthAppConfig {
                            client_id: "client_test".into(),
                            scopes: vec!["repo".into(), "workflow".into()],
                            host_base_url: base.clone(),
                        }),
                    },
                )
            })
        };

        let seen = Arc::new(Mutex::new(Vec::new()));
        let resolutions = Arc::new(Mutex::new(Vec::new()));
        let host: Arc<dyn ToolInteractionHost> = Arc::new(StubInteractionHost {
            seen_views: Arc::clone(&seen),
            resolutions: Arc::clone(&resolutions),
            auto_cancel: false,
        });
        let synced = Arc::new(AtomicBool::new(false));
        let synced_bg = Arc::clone(&synced);
        let deps = GitHubToolDeps {
            client_factory,
            interaction_host: Some(host),
            on_oauth_saved: Some(Arc::new(move || {
                synced_bg.store(true, Ordering::SeqCst);
                Ok(())
            })),
        };

        let (snap, did_login, note) = ensure_oauth_interactive(&deps, &test_ctx(), false)
            .await
            .expect("interactive login");
        assert!(did_login);
        assert_eq!(snap.login.as_deref(), Some("QAQTam"));
        assert!(synced.load(Ordering::SeqCst));
        assert_eq!(note.as_deref(), Some("synced to GitHub MCP"));

        let views = seen.lock().expect("lock");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].provider, "github");
        assert_eq!(views[0].user_code, "TEST-9988");

        let res = resolutions.lock().expect("lock");
        assert_eq!(
            *res,
            vec![Some(InteractionResolution::AuthCompleted {
                account: Some("QAQTam".into()),
            })]
        );
    }

    #[tokio::test]
    async fn interactive_login_cancels_cleanly_when_user_dismisses_card() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            for idx in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = if idx == 0 {
                    r#"{"device_code":"dev_2","user_code":"CANC-1122","verification_uri":"https://github.com/login/device","expires_in":600,"interval":2}"#
                } else {
                    r#"{"error":"authorization_pending"}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let store: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::default());
        let base = format!("http://{addr}");
        let client_factory: Arc<dyn Fn() -> GitHubClient + Send + Sync> = {
            let store = Arc::clone(&store);
            let base = base.clone();
            Arc::new(move || {
                GitHubClient::new(
                    Arc::clone(&store),
                    GitHubClientConfig {
                        api_base_url: base.clone(),
                        web_base_url: base.clone(),
                        oauth_app: Some(OAuthAppConfig {
                            client_id: "client_test".into(),
                            scopes: vec!["repo".into(), "workflow".into()],
                            host_base_url: base.clone(),
                        }),
                    },
                )
            })
        };

        let seen = Arc::new(Mutex::new(Vec::new()));
        let resolutions = Arc::new(Mutex::new(Vec::new()));
        let host: Arc<dyn ToolInteractionHost> = Arc::new(StubInteractionHost {
            seen_views: Arc::clone(&seen),
            resolutions: Arc::clone(&resolutions),
            auto_cancel: true,
        });
        let deps = GitHubToolDeps {
            client_factory,
            interaction_host: Some(host),
            on_oauth_saved: None,
        };

        let err = ensure_oauth_interactive(&deps, &test_ctx(), false)
            .await
            .expect_err("must cancel");
        assert!(format!("{err:?}").contains("cancelled"));
        let res = resolutions.lock().expect("lock");
        assert_eq!(*res, vec![Some(InteractionResolution::Dismissed)]);
    }
}
