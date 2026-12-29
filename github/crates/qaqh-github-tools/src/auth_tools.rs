use std::sync::Arc;
use std::time::Duration;

use qaqh_github::auth::default_credentials_path;
use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, ToolCapabilities};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ResourceScope, ToolArtifact, ToolDomain, ToolModeMembership,
    ToolSpec,
};
use qaqh_tool_core::{OutputBudget, ToolCallContext, ToolName, ToolRisk};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{GitHubToolDeps, ensure_oauth_interactive, exec_failure};

const READ_CAPS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: true,
    workspace_bound: false,
    interactive: false,
    image_output: false,
};

const LOGIN_CAPS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(2),
    idempotent: false,
    workspace_bound: false,
    interactive: true,
    image_output: false,
};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct EmptyArgs {}

pub(crate) struct GitHubAuthStatusTool {
    deps: GitHubToolDeps,
}

impl GitHubAuthStatusTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubAuthStatusTool {
    type Args = EmptyArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_auth_status").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "Check GitHub OAuth and Web live-CI session status stored under ~/.qaqh (never returns raw tokens or cookies).".into(),
            category: ToolCategory::Read,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(10),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "auth", "login", "oauth", "token", "status"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let snap = deps
                .client()
                .auth_snapshot()
                .map_err(|err| exec_failure(format!("failed to read GitHub credentials: {err}"), None))?;
            let account = snap.login.as_deref().unwrap_or("none");
            let scopes = if snap.scopes.is_empty() {
                "none".to_owned()
            } else {
                snap.scopes.join(", ")
            };
            let msg = format!(
                "store: {}\noauth_authenticated: {}\naccount: {}\nscopes: {}\nweb_session_live_ci: {}",
                default_credentials_path().display(),
                snap.capabilities.has_oauth_token,
                account,
                scopes,
                snap.capabilities.has_web_session
            );
            Ok(ToolArtifact::ControlAck {
                tool: "github_auth_status".into(),
                message: msg,
            })
        })
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct GitHubLoginArgs {
    /// Set true to force a fresh OAuth Device Flow login even if already signed in.
    #[serde(default)]
    pub force: bool,
}

pub(crate) struct GitHubLoginTool {
    deps: GitHubToolDeps,
}

impl GitHubLoginTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubLoginTool {
    type Args = GitHubLoginArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_login").expect("valid static tool name"),
            domain: ToolDomain::Interaction,
            description: "Sign in to GitHub via interactive OAuth Device Flow (opens a native login card in the UI, saves encrypted credentials under ~/.qaqh, and syncs GitHub MCP).".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: LOGIN_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "login", "auth", "oauth", "device", "signin"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let (snap, did_login, mcp_note) =
                ensure_oauth_interactive(&deps, &ctx, args.force).await?;
            let account = snap.login.as_deref().unwrap_or("unknown");
            let status = if did_login {
                "Signed in to GitHub via interactive OAuth Device Flow"
            } else {
                "Already signed in to GitHub"
            };
            let mut lines = vec![
                format!("{status}: @{account}"),
                format!("scopes: {}", snap.scopes.join(", ")),
                format!("web_session_live_ci: {}", snap.capabilities.has_web_session),
            ];
            if let Some(note) = mcp_note {
                lines.push(note);
            }
            Ok(ToolArtifact::ControlAck {
                tool: "github_login".into(),
                message: lines.join("\n"),
            })
        })
    }
}
