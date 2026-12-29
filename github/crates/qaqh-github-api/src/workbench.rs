use qaqh_github_types::{
    IssueComment, IssueDetail, IssueFilter, IssueLabel, IssueState, IssueSummary, PullDetail,
    PullFile, PullFilter, PullListItem, PullReview, PullState, ReleaseAsset, ReleaseDetail,
    RepoSlug, parse_review_state,
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::GitHubApiClient;
use crate::error::ApiError;

#[derive(Deserialize)]
struct UserRefWire {
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
struct LabelWire {
    name: String,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

impl From<LabelWire> for IssueLabel {
    fn from(wire: LabelWire) -> Self {
        Self {
            name: wire.name,
            color: wire.color,
            description: wire.description,
        }
    }
}

#[derive(Deserialize)]
struct IssueWire {
    number: u64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    state: String,
    #[serde(default)]
    user: Option<UserRefWire>,
    #[serde(default)]
    labels: Vec<LabelWire>,
    #[serde(default)]
    comments: u64,
    html_url: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    pull_request: Option<Value>,
}

fn parse_issue_state(raw: &str) -> IssueState {
    if raw.eq_ignore_ascii_case("closed") {
        IssueState::Closed
    } else {
        IssueState::Open
    }
}

fn issue_detail_from_wire(wire: IssueWire) -> IssueDetail {
    IssueDetail {
        number: wire.number,
        title: wire.title,
        body: wire.body.unwrap_or_default(),
        state: parse_issue_state(&wire.state),
        author: wire.user.map(|u| u.login).unwrap_or_default(),
        labels: wire.labels.into_iter().map(IssueLabel::from).collect(),
        comments_count: wire.comments,
        html_url: wire.html_url,
        created_at: wire.created_at,
        updated_at: wire.updated_at,
    }
}

#[derive(Deserialize)]
struct CommentWire {
    id: u64,
    #[serde(default)]
    user: Option<UserRefWire>,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    created_at: String,
}

#[derive(Deserialize)]
struct PullRefWire {
    #[serde(rename = "ref")]
    git_ref: String,
    #[serde(default)]
    sha: String,
}

#[derive(Deserialize)]
struct PullWire {
    number: u64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    merged: Option<bool>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    mergeable: Option<bool>,
    #[serde(default)]
    user: Option<UserRefWire>,
    head: PullRefWire,
    base: PullRefWire,
    #[serde(default)]
    labels: Vec<LabelWire>,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changed_files: u64,
    #[serde(default)]
    comments: u64,
    #[serde(default)]
    review_comments: u64,
    html_url: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
}

fn parse_pull_state(state: &str, draft: bool, merged: bool) -> PullState {
    if merged {
        PullState::Merged
    } else if state.eq_ignore_ascii_case("closed") {
        PullState::Closed
    } else if draft {
        PullState::Draft
    } else {
        PullState::Open
    }
}

#[derive(Deserialize)]
struct PullFileWire {
    filename: String,
    status: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changes: u64,
    #[serde(default)]
    patch: Option<String>,
}

#[derive(Deserialize)]
struct PullReviewWire {
    id: u64,
    #[serde(default)]
    user: Option<UserRefWire>,
    state: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    submitted_at: Option<String>,
}

#[derive(Deserialize)]
struct ReleaseAssetWire {
    id: u64,
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    download_count: u64,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct ReleaseWire {
    id: u64,
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    author: Option<UserRefWire>,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseAssetWire>,
}

fn require_positive_number(number: u64, kind: &str) -> Result<(), ApiError> {
    if number == 0 {
        return Err(ApiError::InvalidInput(format!("{kind} number must be > 0")));
    }
    Ok(())
}

impl GitHubApiClient {
    /// Lists repository issues (excluding pull requests returned by GitHub's `/issues` endpoint).
    pub async fn list_issues(
        &self,
        slug: &RepoSlug,
        filter: IssueFilter,
        per_page: u8,
    ) -> Result<Vec<IssueSummary>, ApiError> {
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/issues?state={}&sort=updated&direction=desc&per_page={cap}",
            slug.owner(),
            slug.repo(),
            filter.as_query_str()
        );
        let (items, _): (Vec<IssueWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .filter(|item| item.pull_request.is_none())
            .map(|wire| IssueSummary {
                number: wire.number,
                title: wire.title,
                state: parse_issue_state(&wire.state),
                author: wire.user.map(|u| u.login).unwrap_or_default(),
                labels: wire.labels.into_iter().map(IssueLabel::from).collect(),
                comments_count: wire.comments,
                html_url: wire.html_url,
                updated_at: wire.updated_at,
            })
            .collect())
    }

    pub async fn get_issue(
        &self,
        slug: &RepoSlug,
        number: u64,
    ) -> Result<IssueDetail, ApiError> {
        require_positive_number(number, "issue")?;
        let path = format!("/repos/{}/{}/issues/{number}", slug.owner(), slug.repo());
        let (wire, _): (IssueWire, _) = self.get_json(&path).await?;
        Ok(issue_detail_from_wire(wire))
    }

    pub async fn list_issue_comments(
        &self,
        slug: &RepoSlug,
        number: u64,
        per_page: u8,
    ) -> Result<Vec<IssueComment>, ApiError> {
        require_positive_number(number, "issue")?;
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/issues/{number}/comments?per_page={cap}",
            slug.owner(),
            slug.repo()
        );
        let (items, _): (Vec<CommentWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .map(|wire| IssueComment {
                id: wire.id,
                author: wire.user.map(|u| u.login).unwrap_or_default(),
                body: wire.body.unwrap_or_default(),
                html_url: wire.html_url,
                created_at: wire.created_at,
            })
            .collect())
    }

    pub async fn create_issue(
        &self,
        slug: &RepoSlug,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<IssueDetail, ApiError> {
        if title.trim().is_empty() {
            return Err(ApiError::InvalidInput("issue title must not be empty".into()));
        }
        let path = format!("/repos/{}/{}/issues", slug.owner(), slug.repo());
        let payload = if labels.is_empty() {
            json!({ "title": title.trim(), "body": body })
        } else {
            json!({ "title": title.trim(), "body": body, "labels": labels })
        };
        let wire: IssueWire = self.send_json(Method::POST, &path, payload).await?;
        Ok(issue_detail_from_wire(wire))
    }

    pub async fn set_issue_state(
        &self,
        slug: &RepoSlug,
        number: u64,
        state: IssueState,
    ) -> Result<IssueDetail, ApiError> {
        require_positive_number(number, "issue")?;
        let path = format!("/repos/{}/{}/issues/{number}", slug.owner(), slug.repo());
        let wire: IssueWire = self
            .send_json(
                Method::PATCH,
                &path,
                json!({ "state": state.as_api_str() }),
            )
            .await?;
        Ok(issue_detail_from_wire(wire))
    }

    pub async fn list_pulls(
        &self,
        slug: &RepoSlug,
        filter: PullFilter,
        per_page: u8,
    ) -> Result<Vec<PullListItem>, ApiError> {
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/pulls?state={}&sort=updated&direction=desc&per_page={cap}",
            slug.owner(),
            slug.repo(),
            filter.as_query_str()
        );
        let (items, _): (Vec<PullWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .map(|wire| {
                let merged = wire.merged.unwrap_or(false) || wire.merged_at.is_some();
                PullListItem {
                    number: wire.number,
                    title: wire.title,
                    state: parse_pull_state(&wire.state, wire.draft, merged),
                    is_draft: wire.draft,
                    author: wire.user.map(|u| u.login).unwrap_or_default(),
                    head_ref: wire.head.git_ref,
                    base_ref: wire.base.git_ref,
                    labels: wire.labels.into_iter().map(IssueLabel::from).collect(),
                    comments_count: wire.comments.saturating_add(wire.review_comments),
                    html_url: wire.html_url,
                    updated_at: wire.updated_at,
                }
            })
            .collect())
    }

    pub async fn get_pull(&self, slug: &RepoSlug, number: u64) -> Result<PullDetail, ApiError> {
        require_positive_number(number, "pull request")?;
        let path = format!("/repos/{}/{}/pulls/{number}", slug.owner(), slug.repo());
        let (wire, _): (PullWire, _) = self.get_json(&path).await?;
        let merged = wire.merged.unwrap_or(false) || wire.merged_at.is_some();
        Ok(PullDetail {
            number: wire.number,
            title: wire.title,
            body: wire.body.unwrap_or_default(),
            state: parse_pull_state(&wire.state, wire.draft, merged),
            is_draft: wire.draft,
            merged,
            mergeable: wire.mergeable,
            author: wire.user.map(|u| u.login).unwrap_or_default(),
            head_ref: wire.head.git_ref,
            head_sha: wire.head.sha,
            base_ref: wire.base.git_ref,
            labels: wire.labels.into_iter().map(IssueLabel::from).collect(),
            additions: wire.additions,
            deletions: wire.deletions,
            changed_files: wire.changed_files,
            comments_count: wire.comments.saturating_add(wire.review_comments),
            html_url: wire.html_url,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
        })
    }

    pub async fn list_pull_files(
        &self,
        slug: &RepoSlug,
        number: u64,
        per_page: u8,
    ) -> Result<Vec<PullFile>, ApiError> {
        require_positive_number(number, "pull request")?;
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/pulls/{number}/files?per_page={cap}",
            slug.owner(),
            slug.repo()
        );
        let (items, _): (Vec<PullFileWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .map(|wire| PullFile {
                filename: wire.filename,
                status: wire.status,
                additions: wire.additions,
                deletions: wire.deletions,
                changes: wire.changes,
                patch: wire.patch,
            })
            .collect())
    }

    pub async fn list_pull_reviews(
        &self,
        slug: &RepoSlug,
        number: u64,
        per_page: u8,
    ) -> Result<Vec<PullReview>, ApiError> {
        require_positive_number(number, "pull request")?;
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/pulls/{number}/reviews?per_page={cap}",
            slug.owner(),
            slug.repo()
        );
        let (items, _): (Vec<PullReviewWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .map(|wire| PullReview {
                id: wire.id,
                author: wire.user.map(|u| u.login).unwrap_or_default(),
                state: parse_review_state(&wire.state),
                body: wire.body.unwrap_or_default(),
                html_url: wire.html_url,
                submitted_at: wire.submitted_at,
            })
            .collect())
    }

    pub async fn list_releases(
        &self,
        slug: &RepoSlug,
        per_page: u8,
    ) -> Result<Vec<ReleaseDetail>, ApiError> {
        let cap = per_page.clamp(1, 100);
        let path = format!(
            "/repos/{}/{}/releases?per_page={cap}",
            slug.owner(),
            slug.repo()
        );
        let (items, _): (Vec<ReleaseWire>, _) = self.get_json(&path).await?;
        Ok(items
            .into_iter()
            .map(|wire| ReleaseDetail {
                id: wire.id,
                tag_name: wire.tag_name,
                name: wire.name,
                body: wire.body.unwrap_or_default(),
                is_draft: wire.draft,
                is_prerelease: wire.prerelease,
                author: wire.author.map(|u| u.login).unwrap_or_default(),
                html_url: wire.html_url,
                published_at: wire.published_at,
                assets: wire
                    .assets
                    .into_iter()
                    .map(|a| ReleaseAsset {
                        id: a.id,
                        name: a.name,
                        size_bytes: a.size,
                        download_count: a.download_count,
                        browser_download_url: a.browser_download_url,
                    })
                    .collect(),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::OAuthToken;
    use qaqh_github_types::ReviewState;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_token() -> OAuthToken {
        OAuthToken::new(
            "gho_workbench_test".into(),
            "bearer".into(),
            vec!["repo".into()],
            1_700_000_000,
            Some("QAQTam".into()),
        )
        .expect("token")
    }

    async fn serve_sequence(responses: Vec<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            for body in responses {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn list_issues_filters_pull_requests_and_supports_create_patch() {
        let base = serve_sequence(vec![
            r#"[
                {"number":12,"title":"real bug","state":"open","user":{"login":"alice"},"labels":[{"name":"bug","color":"d73a4a","description":"crash"}],"comments":2,"html_url":"https://github.com/o/r/issues/12","updated_at":"2026-12-29T00:00:00Z"},
                {"number":13,"title":"pr disguised as issue","state":"open","user":{"login":"bob"},"labels":[],"comments":0,"html_url":"https://github.com/o/r/pull/13","updated_at":"2026-12-29T00:00:00Z","pull_request":{"url":"https://api.github.com/repos/o/r/pulls/13"}}
            ]"#,
            r#"{"number":14,"title":"new task","body":"details","state":"open","user":{"login":"QAQTam"},"labels":[{"name":"enhancement"}],"comments":0,"html_url":"https://github.com/o/r/issues/14","created_at":"2026-12-29T01:00:00Z","updated_at":"2026-12-29T01:00:00Z"}"#,
            r#"{"number":14,"title":"new task","body":"details","state":"closed","user":{"login":"QAQTam"},"labels":[],"comments":0,"html_url":"https://github.com/o/r/issues/14","created_at":"2026-12-29T01:00:00Z","updated_at":"2026-12-29T02:00:00Z"}"#,
        ])
        .await;
        let client = GitHubApiClient::with_base_url(test_token(), base).expect("client");
        let slug = RepoSlug::parse("o/r").expect("slug");

        let issues = client
            .list_issues(&slug, IssueFilter::Open, 20)
            .await
            .expect("issues");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].number, 12);
        assert_eq!(issues[0].state, IssueState::Open);
        assert_eq!(issues[0].labels[0].name, "bug");

        let created = client
            .create_issue(&slug, "new task", "details", &["enhancement".into()])
            .await
            .expect("create");
        assert_eq!(created.number, 14);

        let closed = client
            .set_issue_state(&slug, 14, IssueState::Closed)
            .await
            .expect("patch");
        assert_eq!(closed.state, IssueState::Closed);

        assert!(matches!(
            client.create_issue(&slug, "   ", "body", &[]).await,
            Err(ApiError::InvalidInput(_))
        ));
        assert!(matches!(
            client.get_issue(&slug, 0).await,
            Err(ApiError::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn parses_pulls_files_reviews_and_releases() {
        let base = serve_sequence(vec![
            r#"[{"number":99,"title":"feat wb","state":"open","draft":true,"user":{"login":"dev"},"head":{"ref":"feat/wb","sha":"abc123"},"base":{"ref":"main","sha":"def456"},"labels":[],"comments":1,"review_comments":2,"html_url":"https://github.com/o/r/pull/99","updated_at":"2026-12-29T03:00:00Z"}]"#,
            r#"{"number":99,"title":"feat wb","body":"desc","state":"closed","draft":false,"merged":true,"mergeable":null,"user":{"login":"dev"},"head":{"ref":"feat/wb","sha":"abc123"},"base":{"ref":"main","sha":"def456"},"labels":[],"additions":50,"deletions":12,"changed_files":3,"comments":1,"review_comments":2,"html_url":"https://github.com/o/r/pull/99","created_at":"2026-12-29T01:00:00Z","updated_at":"2026-12-29T03:00:00Z"}"#,
            r#"[{"filename":"src/lib.rs","status":"modified","additions":10,"deletions":2,"changes":12,"patch":"@@ -1,2 +1,3 @@\n+hi"}]"#,
            r#"[{"id":7,"user":{"login":"reviewer"},"state":"APPROVED","body":"LGTM","html_url":"https://github.com/o/r/pull/99#pullrequestreview-7","submitted_at":"2026-12-29T03:10:00Z"}]"#,
            r#"[{"id":5,"tag_name":"v27-Canary","name":"Canary","body":"notes","draft":false,"prerelease":true,"author":{"login":"ci"},"html_url":"https://github.com/o/r/releases/tag/v27-Canary","published_at":"2026-12-29T04:00:00Z","assets":[{"id":1,"name":"qaqharness-canary-win.msi","size":12345,"download_count":9,"browser_download_url":"https://example.com/a.msi"}]}]"#,
        ])
        .await;
        let client = GitHubApiClient::with_base_url(test_token(), base).expect("client");
        let slug = RepoSlug::parse("o/r").expect("slug");

        let pulls = client
            .list_pulls(&slug, PullFilter::Open, 10)
            .await
            .expect("pulls");
        assert_eq!(pulls[0].state, PullState::Draft);
        assert_eq!(pulls[0].comments_count, 3);

        let detail = client.get_pull(&slug, 99).await.expect("pull detail");
        assert!(detail.merged);
        assert_eq!(detail.state, PullState::Merged);
        assert_eq!(detail.additions, 50);

        let files = client
            .list_pull_files(&slug, 99, 20)
            .await
            .expect("pull files");
        assert_eq!(files[0].filename, "src/lib.rs");
        assert_eq!(files[0].patch.as_deref(), Some("@@ -1,2 +1,3 @@\n+hi"));

        let reviews = client
            .list_pull_reviews(&slug, 99, 20)
            .await
            .expect("reviews");
        assert_eq!(reviews[0].state, ReviewState::Approved);
        assert_eq!(reviews[0].body, "LGTM");

        let releases = client.list_releases(&slug, 10).await.expect("releases");
        assert!(releases[0].is_prerelease);
        assert_eq!(releases[0].assets[0].name, "qaqharness-canary-win.msi");
        assert_eq!(releases[0].assets[0].download_count, 9);
    }
}
