#![cfg_attr(not(test), deny(unsafe_code))]


use qaqh_config_schema::policy::ToolCategory;
use qaqh_tool_core::ToolRisk;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::artifact::{ContentRef2, ToolArtifact};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ResourceAccess, ResourceScope, ToolDomain, ToolSpec,
};

const READ_ONLY_UNBOUND: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: true,
    workspace_bound: false,
    interactive: false,
    image_output: false,
};

fn spec_of(name: &'static str, description: &'static str) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static tool name must be valid"),
        domain: ToolDomain::Web,
        description: description.to_owned(),
        category: ToolCategory::Net,
        risk: ToolRisk::ReadOnly,
        capabilities: READ_ONLY_UNBOUND,
        output_budget: OutputBudget::default(),
        default_timeout: Duration::from_secs(30),
    }
}

fn bridge(error: ToolExecutionError) -> qaqh_tool_core::v2::ToolFailure {
    error.to_v2_failure()
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.to_string())
}

impl AsyncTool for WebFetchTool {
    type Args = WebFetchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of("web_fetch", "Fetch a URL over HTTP.")
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["web", "http", "url", "fetch", "browser", "download", "page"]
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        let mut resources = Vec::new();
        if let Some(host) = url_host(&args.url) {
            resources.push(ResourceAccess::NetworkHost { host });
        }
        if let Some(output) = args.output.as_deref().filter(|path| !path.is_empty()) {
            resources.push(ResourceAccess::WritePath {
                path: output.to_owned(),
            });
        }
        if resources.is_empty() {
            ResourceScope::None
        } else {
            ResourceScope::Declared(resources)
        }
    }

    fn run(&self, ctx: std::sync::Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let sink = std::sync::Arc::clone(&self.sink);
        Box::pin(async move {
            let url = args.url.clone();
            if !url.starts_with("http") {
                let mut error = ToolError::new(
                    ToolErrorKind::InvalidArguments,
                    "web_fetch: 'url' (starting with http) is required; web search is handled by the model's built-in web_search tool",
                );
                error.code = ToolErrorCode::parse_or_builtin(
                    "missing_url",
                    ToolErrorKind::InvalidArguments,
                );
                error.hint =
                    Some("Pass a URL to fetch, or rely on the model's server-side web_search.".into());
                return Err(ToolExecutionError::Recoverable(error).to_v2_failure());
            }
            let content = match ctx.official_web.clone() {
                Some(backend) => {
                    let ctx_bg = std::sync::Arc::clone(&ctx);
                    let url_bg = url.clone();
                    let output_bg = args.output.clone();
                    tokio::task::spawn_blocking(move || {
                        fetch_official(
                            &ctx_bg,
                            sink.as_ref(),
                            &backend,
                            &url_bg,
                            output_bg.as_deref(),
                        )
                    })
                    .await
                    .map_err(|join_err| {
                        qaqh_tool_core::v2::ToolFailure::new(
                            qaqh_tool_core::v2::ErrorStage::Execution,
                            qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                            qaqh_tool_core::v2::ErrorDetail::IoFault {
                                reason: format!("official web fetch worker failed: {join_err}"),
                            },
                        )
                    })?
                    .map_err(bridge)?
                }
                None => {
                    let timeout = Duration::from_secs(ctx.timeout.as_secs().max(1));
                    let readable = fetch_readable(http_agent(), url.clone(), timeout)
                        .await
                        .map_err(bridge)?;
                    if let Some(output) = args.output.clone() {
                        let ctx_bg = std::sync::Arc::clone(&ctx);
                        tokio::task::spawn_blocking(move || {
                            persist_output(&ctx_bg, sink.as_ref(), Some(&output), readable)
                        })
                        .await
                        .map_err(|join_err| {
                            qaqh_tool_core::v2::ToolFailure::new(
                                qaqh_tool_core::v2::ErrorStage::Execution,
                                qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                                qaqh_tool_core::v2::ErrorDetail::IoFault {
                                    reason: format!("persist output worker failed: {join_err}"),
                                },
                            )
                        })?
                    } else {
                        readable
                    }
                }
            };
            Ok(ToolArtifact::WebDocument {
                url,
                content: ContentRef2::Inline { text: content },
            })
        })
    }
}

impl AsyncTool for SearchTool {
    type Args = WebSearchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of("search", "Search the web via official Search API.")
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["web", "internet", "online", "query", "lookup"]
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Globe,
            "搜索网页",
            "已搜索网页",
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: std::sync::Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let query = args.query.clone();
            SearchTool
                .execute(&ctx, args)
                .map(|output| ToolArtifact::WebDocument {
                    url: query,
                    content: ContentRef2::Inline {
                        text: output.text.clone(),
                    },
                })
                .map_err(bridge)
        })
    }
}


use std::path::{Path, PathBuf};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use qaqh_tool_core::tool_api::{
    ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebFetchArgs {
    /// URL
    #[serde(default)]
    pub url: String,
    /// Save to file (optional)
    #[serde(default)]
    pub output: Option<String>,
}

pub trait WebOutputSink: Send + Sync {
    fn persist(
        &self,
        ctx: &ToolCallContext,
        target: &Path,
        output: &str,
        readable: &str,
    ) -> std::io::Result<()>;
}

#[derive(Clone)]
pub struct WebFetchTool {
    sink: std::sync::Arc<dyn WebOutputSink>,
}

impl WebFetchTool {
    pub fn new(sink: std::sync::Arc<dyn WebOutputSink>) -> Self {
        Self { sink }
    }
}

pub(crate) fn http_agent() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .build()
                .expect("reqwest client must build")
        })
        .clone()
}

fn format_error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![error.to_string()];
    let mut current = error.source();
    while let Some(source) = current {
        let text = source.to_string();
        if parts.last().is_none_or(|prev| prev != &text) {
            parts.push(text);
        }
        current = source.source();
    }
    parts.join(": ")
}

#[allow(clippy::result_large_err)]
pub(crate) async fn fetch_readable(
    client: reqwest::Client,
    url: String,
    timeout: Duration,
) -> Result<String, ToolExecutionError> {
    const MAX_WEB_BODY_BYTES: u64 = 512 * 1024;
    const MAX_ERROR_SNIPPET_BYTES: usize = 4096;
    const MAX_ERROR_SNIPPET_CHARS: usize = 256;
    let request = client.get(&url).timeout(timeout).header(
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36",
    );
    let mut response = request.send().await.map_err(|error| {
        web_fetch_payload_error("fetch_error", format_error_chain(&error), "")
    })?;
    let status = response.status();
    if !status.is_success() {
        let mut snippet_bytes = Vec::new();
        while snippet_bytes.len() < MAX_ERROR_SNIPPET_BYTES
            && let Ok(Some(chunk)) = response.chunk().await
        {
            let remain = MAX_ERROR_SNIPPET_BYTES - snippet_bytes.len();
            snippet_bytes.extend_from_slice(&chunk[..chunk.len().min(remain)]);
        }
        let snippet: String = String::from_utf8_lossy(&snippet_bytes)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_ERROR_SNIPPET_CHARS)
            .collect();
        let message = if snippet.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {snippet}")
        };
        let hint = if status.as_u16() == 403 || status.as_u16() == 429 {
            "Check rate limits, authentication requirements, or retry later."
        } else if status.as_u16() == 404 {
            "Verify the URL exists or try a different path."
        } else {
            "Verify the URL or retry later."
        };
        return Err(web_fetch_payload_error("http_status", message, hint));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_WEB_BODY_BYTES)
    {
        return Err(web_fetch_payload_error(
            "response_too_large",
            format!("Response exceeds the {MAX_WEB_BODY_BYTES} byte limit"),
            "Fetch a narrower URL or use a source with a paginated API.",
        ));
    }
    let is_html = response
        .headers()
        .get("Content-Type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("html"));
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        web_fetch_payload_error(
            "read_error",
            format!("Failed reading response body: {}", format_error_chain(&error)),
            "Retry the request or verify network/TLS stability.",
        )
    })? {
        if (bytes.len() as u64).saturating_add(chunk.len() as u64) > MAX_WEB_BODY_BYTES {
            return Err(web_fetch_payload_error(
                "response_too_large",
                format!("Response exceeds the {MAX_WEB_BODY_BYTES} byte limit"),
                "Fetch a narrower URL or use a source with a paginated API.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let byte_len = bytes.len();
    let body = String::from_utf8(bytes).map_err(|error| {
        web_fetch_payload_error(
            "invalid_utf8",
            format!("Response body ({byte_len} bytes) is not valid UTF-8: {error}"),
            "Fetch a text/JSON/HTML URL instead of binary content.",
        )
    })?;
    Ok(if is_html || body.trim_start().starts_with('<') {
        html2text::from_read(body.as_bytes(), body.len().min(120_000)).unwrap_or(body)
    } else {
        body
    })
}

const MAX_OFFICIAL_BODY_CHARS: usize = 120_000;

const MAX_SEARCH_HIT_CHARS: usize = 4_000;

#[allow(clippy::result_large_err)]
pub(crate) fn fetch_official(
    ctx: &ToolCallContext,
    sink: &dyn WebOutputSink,
    backend: &qaqh_tool_core::tool_api::OfficialWebBackend,
    url: &str,
    output: Option<&str>,
) -> Result<String, ToolExecutionError> {
    let page = backend.inner().fetch(url, ctx.timeout).map_err(|message| {
        web_error(
            ToolErrorKind::Unavailable,
            "official_fetch_error",
            format!("web_fetch: 官方抓取失败（{message}）"),
            Some("换一个 URL 重试；若该 profile 不需要官方面，把 official_web_tools 关掉即回自实现抓取。"),
        )
    })?;
    let title = page.title.trim();
    let mut readable = if title.is_empty() {
        page.content
    } else {
        format!("# {title}\n\n{}", page.content)
    };
    if readable.chars().count() > MAX_OFFICIAL_BODY_CHARS {
        readable = readable.chars().take(MAX_OFFICIAL_BODY_CHARS).collect();
        readable.push_str("\n\n…[truncated by web_fetch]");
    }
    Ok(persist_output(ctx, sink, output, readable))
}

pub(crate) fn persist_output(
    ctx: &ToolCallContext,
    sink: &dyn WebOutputSink,
    output: Option<&str>,
    readable: String,
) -> String {
    let Some(output) = output else {
        return readable;
    };
    let target = qaqh_config_schema::platform::strip_trailing_separators(&resolve_output_path(ctx, output));
    let guard_res = if std::fs::symlink_metadata(&target).is_ok() {
        qaqh_config_schema::platform::reject_link_or_reparse(&target)
    } else {
        Ok(())
    };
    let write_res = guard_res.and_then(|()| sink.persist(ctx, &target, output, &readable));
    match write_res {
        Ok(()) => format!(
            "[saved to {}]
{}",
            display_workspace_path(ctx, &target),
            readable
        ),
        Err(error) => format!(
            "[ERROR] failed to save web_fetch output to {}: {error}
{}",
            display_workspace_path(ctx, &target),
            readable
        ),
    }
}

pub struct SearchTool;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchArgs {
    /// Search query (1–128 characters; supports the official `site:` / `lang:` / `after:` syntax)
    pub query: String,
    /// Number of results (1–50, endpoint default 10)
    #[serde(default)]
    pub count: Option<u32>,
    /// Also return each result's page body (default false; bodies cost many tokens)
    #[serde(default)]
    pub need_content: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WebSearchOutput {
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) text: String,
}

impl SearchTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WebSearchArgs,
    ) -> Result<WebSearchOutput, ToolExecutionError> {
        let Some(backend) = &ctx.official_web else {
            return Err(web_error(
                ToolErrorKind::Unavailable,
                "official_search_unavailable",
                "search: 当前 profile 没有启用官方搜索（official_web_tools）",
                Some(
                    "这个工具只在声明了官方工具面的端点上出现；其它端点用模型内置的 web_search 或 web_fetch。",
                ),
            ));
        };
        let hits = backend
            .inner()
            .search(&args.query, args.count, args.need_content)
            .map_err(|message| {
                web_error(
                    ToolErrorKind::Unavailable,
                    "official_search_error",
                    format!("search: 官方搜索失败（{message}）"),
                    Some("稍后重试；持续失败时检查 DeepSeek 账号登录态与额度。"),
                )
            })?;
        Ok(WebSearchOutput {
            text: render_hits(&args.query, &hits),
        })
    }
}

fn render_hits(query: &str, hits: &[qaqh_tool_core::tool_api::OfficialHit]) -> String {
    if hits.is_empty() {
        return format!("No results for {query:?}.");
    }
    let mut out = String::new();
    for (idx, hit) in hits.iter().enumerate() {
        out.push_str(&format!(
            "{}. {}\n   {}\n",
            idx + 1,
            hit.title.trim(),
            hit.url.trim()
        ));
        let summary = hit.summary.trim();
        if !summary.is_empty() {
            out.push_str(&format!("   {summary}\n"));
        }
        if let Some(content) = &hit.content {
            let body: String = content.trim().chars().take(MAX_SEARCH_HIT_CHARS).collect();
            if !body.is_empty() {
                out.push_str(&format!("   ---\n   {}\n", body.replace('\n', "\n   ")));
            }
        }
    }
    out
}

fn resolve_output_path(ctx: &ToolCallContext, raw_path: &str) -> PathBuf {
    let path = Path::new(raw_path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else if ctx.workspace_root.as_os_str().is_empty() {
        PathBuf::from(raw_path)
    } else {
        ctx.workspace_root.join(path)
    };
    qaqh_tool_core::path_util::normalize_lexically(&joined)
}

fn display_workspace_path(ctx: &ToolCallContext, target: &Path) -> String {
    target
        .strip_prefix(&ctx.workspace_root)
        .unwrap_or(target)
        .to_string_lossy()
        .replace('\\', "/")
}

fn web_fetch_payload_error(
    code: &str,
    message: impl Into<String>,
    hint: &str,
) -> ToolExecutionError {

    web_error(
        ToolErrorKind::Execution,
        code,
        message,
        Some(hint).filter(|hint| !hint.is_empty()),
    )
}

fn web_error(
    kind: ToolErrorKind,
    code: &str,
    message: impl Into<String>,
    hint: Option<&str>,
) -> ToolExecutionError {
    let mut error = ToolError::new(kind, message);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    if let Some(hint) = hint {
        error = error.with_hint(hint);
    }
    ToolExecutionError::Recoverable(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::Path;
    use std::thread::JoinHandle;

    fn spawn_web_server(
        content_type: &str,
        body: Vec<u8>,
        include_content_length: bool,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("server address");
        let content_type = content_type.to_string();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept test request");
            let mut writer = stream.try_clone().expect("clone stream");
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).expect("read request line");
                if read == 0 || line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            assert!(request.starts_with("GET / HTTP/1.1"), "{request}");
            let length_header = if include_content_length {
                format!("content-length: {}\r\n", body.len())
            } else {
                String::new()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\n{length_header}connection: close\r\n\r\n"
            );
            let _ = writer.write_all(response.as_bytes());
            let _ = writer.write_all(&body);
        });
        (format!("http://{address}/"), server)
    }

    struct TestWriteSink;

    impl WebOutputSink for TestWriteSink {
        fn persist(
            &self,
            _ctx: &ToolCallContext,
            target: &Path,
            _output: &str,
            readable: &str,
        ) -> std::io::Result<()> {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target, readable)
        }
    }

    fn test_web_fetch_tool() -> WebFetchTool {
        WebFetchTool::new(std::sync::Arc::new(TestWriteSink))
    }

    fn ctx(root: &Path) -> ToolCallContext {
        ToolCallContext {
            call_id: "web-fetch-test".to_string(),
            session_id: "web-fetch-test-session".to_string(),
            workspace_root: root.to_path_buf(),
            permission_level: qaqh_config_schema::policy::PermissionLevel::ReadOnly,
            sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
            sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        }
    }

    #[derive(Default)]
    struct StubBackend {
        page: Option<qaqh_tool_core::tool_api::OfficialPage>,
        hits: Vec<qaqh_tool_core::tool_api::OfficialHit>,
        calls: std::sync::Mutex<Vec<(String, Option<u32>, bool)>>,
    }

    impl qaqh_tool_core::tool_api::OfficialWebTools for StubBackend {
        fn fetch(
            &self,
            url: &str,
            _timeout: Duration,
        ) -> Result<qaqh_tool_core::tool_api::OfficialPage, String> {
            Ok(self.page.clone().unwrap_or(qaqh_tool_core::tool_api::OfficialPage {
                title: "Stub Title".to_string(),
                content: format!("body of {url}"),
            }))
        }

        fn search(
            &self,
            query: &str,
            count: Option<u32>,
            need_content: bool,
        ) -> Result<Vec<qaqh_tool_core::tool_api::OfficialHit>, String> {
            self.calls.lock().expect("stub calls lock").push((
                query.to_string(),
                count,
                need_content,
            ));
            Ok(self.hits.clone())
        }
    }

    fn ctx_with_official(root: &Path, backend: std::sync::Arc<StubBackend>) -> ToolCallContext {
        ToolCallContext {
            official_web: Some(qaqh_tool_core::tool_api::OfficialWebBackend::new(backend)),
            ..ctx(root)
        }
    }

    #[tokio::test]
    async fn official_fetch_skips_the_network_and_still_persists_output() {
        use qaqh_tool_core::v2::{AsyncTool, ContentRef2, ToolArtifact};

        let dir = tempfile::tempdir().expect("tempdir");
        let backend = std::sync::Arc::new(StubBackend::default());
        let ctx = std::sync::Arc::new(ctx_with_official(dir.path(), backend));

        let artifact = test_web_fetch_tool()
            .run(
                ctx,
                WebFetchArgs {
                    url: "https://example.test/a".to_string(),
                    output: Some("page.md".to_string()),
                },
            )
            .await
            .expect("official fetch");
        let ToolArtifact::WebDocument {
            content: ContentRef2::Inline { text: content },
            ..
        } = artifact
        else {
            panic!("WebDocument expected");
        };

        assert!(content.starts_with("[saved to page.md]"), "{content}");
        assert!(content.contains("# Stub Title"), "{content}");
        assert!(content.contains("body of https://example.test/a"));
        let saved = std::fs::read_to_string(dir.path().join("page.md")).expect("saved file");
        assert!(saved.contains("body of https://example.test/a"));
    }

    #[test]
    fn search_without_a_backend_is_an_unavailable_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let error = SearchTool
            .execute(
                &ctx(dir.path()),
                WebSearchArgs {
                    query: "rust".to_string(),
                    count: None,
                    need_content: false,
                },
            )
            .expect_err("no official backend");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "official_search_unavailable");
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {}", error.code),
        }
    }

    #[test]
    fn search_renders_hits_and_forwards_arguments() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = std::sync::Arc::new(StubBackend {
            page: None,
            hits: vec![
                qaqh_tool_core::tool_api::OfficialHit {
                    title: "First".to_string(),
                    url: "https://a.test".to_string(),
                    summary: "短摘要".to_string(),
                    content: None,
                },
                qaqh_tool_core::tool_api::OfficialHit {
                    title: "Second".to_string(),
                    url: "https://b.test".to_string(),
                    summary: String::new(),
                    content: Some("line1\nline2".to_string()),
                },
            ],
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let ctx = ctx_with_official(dir.path(), backend.clone());

        let out = SearchTool
            .execute(
                &ctx,
                WebSearchArgs {
                    query: "rust".to_string(),
                    count: Some(3),
                    need_content: true,
                },
            )
            .expect("search");
        let text = out.text;

        assert!(text.contains("1. First"), "{text}");
        assert!(text.contains("https://a.test"));
        assert!(text.contains("短摘要"));
        assert!(text.contains("2. Second"));
        assert!(text.contains("line1"), "{text}");
        assert_eq!(
            backend.calls.lock().expect("calls").as_slice(),
            &[("rust".to_string(), Some(3), true)]
        );
    }

    #[test]
    fn search_with_no_hits_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = std::sync::Arc::new(StubBackend::default());
        let ctx = ctx_with_official(dir.path(), backend);

        let out = SearchTool
            .execute(
                &ctx,
                WebSearchArgs {
                    query: "nothing".to_string(),
                    count: None,
                    need_content: false,
                },
            )
            .expect("search");
        let text = out.text;
        assert!(text.contains("No results"), "{text}");
    }

    #[tokio::test]
    async fn missing_url_preserves_legacy_code_and_hint() {
        use qaqh_tool_core::v2::{AsyncTool, ErrorStage};

        let dir = tempfile::tempdir().expect("tempdir");
        let failure = test_web_fetch_tool()
            .run(
                std::sync::Arc::new(ctx(dir.path())),
                WebFetchArgs {
                    url: String::new(),
                    output: None,
                },
            )
            .await
            .expect_err("missing url");
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert!(failure.recovery_hint.is_some());
    }

    #[test]
    fn web_fetch_schema_is_type_generated() {

        let schema = qaqh_tool_core::tool_api::schema::schema_of::<WebFetchArgs>();
        assert!(
            schema["properties"]["url"].is_object(),
            "generated schema must expose url"
        );
        assert!(
            schema["properties"]["output"].is_object(),
            "generated schema must expose output"
        );
        assert_eq!(
            schema["additionalProperties"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn output_path_resolves_against_explicit_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let resolved = resolve_output_path(&ctx(dir.path()), "nested/page.md");
        assert_eq!(resolved, dir.path().join("nested/page.md"));
        assert_eq!(
            display_workspace_path(&ctx(dir.path()), &resolved),
            "nested/page.md"
        );
    }

    #[tokio::test]
    async fn web_fetch_async_fetches_and_persists_without_block_in_place() {
        use qaqh_tool_core::v2::{AsyncTool, ContentRef2, ToolArtifact};

        let dir = tempfile::tempdir().expect("tempdir");
        let (url, server) = spawn_web_server("text/plain", b"hello from web".to_vec(), true);
        let artifact = test_web_fetch_tool()
            .run(
                std::sync::Arc::new(ctx(dir.path())),
                WebFetchArgs {
                    url,
                    output: None,
                },
            )
            .await
            .expect("web_fetch run");
        let ToolArtifact::WebDocument {
            content: ContentRef2::Inline { text },
            ..
        } = artifact
        else {
            panic!("WebDocument expected");
        };
        assert_eq!(text, "hello from web");
        server.join().expect("server join");
    }

    #[tokio::test]
    async fn web_fetch_rejects_body_over_limit() {
        let (url, _server) = spawn_web_server("text/plain", vec![b'x'; 512 * 1024 + 1], false);
        let error = fetch_readable(http_agent(), url, Duration::from_secs(2))
            .await
            .expect_err("body limit");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "response_too_large");
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {}", error.code),
        }
    }

    #[test]
    fn persist_output_reports_error_instead_of_swallowing() {
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("existing_dir");
        std::fs::create_dir_all(&target_dir).unwrap();
        let text = persist_output(&ctx(dir.path()), &TestWriteSink, Some("existing_dir"), "body".to_string());
        assert!(
            text.contains("[ERROR]"),
            "persist_output must not swallow write failure and pretend saved: {text}"
        );
        assert!(
            !text.contains("[saved to"),
            "failed persist must not emit [saved to]: {text}"
        );
    }

    #[tokio::test]
    async fn web_fetch_reports_http_status_error() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("server address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("read") == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-type: text/plain\r\ncontent-length: 9\r\nconnection: close\r\n\r\nnot found",
            );
        });
        let error = fetch_readable(http_agent(), format!("http://{address}/"), Duration::from_secs(5))
            .await
            .expect_err("404 must fail closed");
        server.join().expect("server join");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "http_status");
                assert!(error.detail.contains("404"), "{}", error.detail);
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {}", error.code),
        }
    }

    #[tokio::test]
    async fn web_fetch_reports_invalid_utf8_instead_of_body_limit() {
        let (url, server) = spawn_web_server("application/octet-stream", vec![0xff, 0xfe, 0xfd], true);
        let error = fetch_readable(http_agent(), url, Duration::from_secs(5))
            .await
            .expect_err("invalid utf-8 must fail");
        server.join().expect("server join");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "invalid_utf8");
                assert!(
                    !error.detail.contains("body limit"),
                    "invalid utf-8 must not report body limit: {}",
                    error.detail
                );
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {}", error.code),
        }
    }

    #[tokio::test]
    async fn web_fetch_preserves_read_error_cause_instead_of_body_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("server address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("read") == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 100\r\nconnection: close\r\n\r\nshort",
            );
            drop(stream);
        });
        let error = fetch_readable(http_agent(), format!("http://{address}/"), Duration::from_secs(5))
            .await
            .expect_err("truncated body must fail");
        server.join().expect("server join");
        match error {
            ToolExecutionError::Recoverable(error) => {
                assert_eq!(error.code.as_str(), "read_error");
                assert!(
                    !error.detail.contains("body limit"),
                    "truncated read error must not blame body limit: {}",
                    error.detail
                );
            }
            ToolExecutionError::Fatal(error) => panic!("unexpected fatal: {}", error.code),
        }
    }
}


#[cfg(test)]
#[tokio::test]
async fn web_fetch_declares_network_host_and_fails_closed_on_bad_args() {
    use qaqh_tool_core::v2::{ErasedAsyncTool, ErrorDetail, ErrorStage};

    struct NoopSink;
    impl WebOutputSink for NoopSink {
        fn persist(&self, _: &ToolCallContext, _: &Path, _: &str, _: &str) -> std::io::Result<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = std::sync::Arc::new(ToolCallContext {
        call_id: "web-args".to_string(),
        session_id: "web-args-s".to_string(),
        workspace_root: dir.path().to_path_buf(),
        permission_level: qaqh_config_schema::policy::PermissionLevel::ReadOnly,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::workspace_write(dir.path().to_path_buf()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(30),
        cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    });
    let tool = ErasedAsyncTool::erase(WebFetchTool::new(std::sync::Arc::new(NoopSink)));
    let declared = tool.resources(&serde_json::json!({ "url": "https://example.com/a" }));
    let ResourceScope::Declared(resources) = declared else {
        panic!("web_fetch must declare its network host");
    };
    assert_eq!(resources[0].key(), "example.com");

    let failure = tool
        .run(ctx, &serde_json::json!({}))
        .expect("decode ok")
        .await
        .expect_err("missing url must fail");
    assert_eq!(failure.stage, ErrorStage::ArgsDecode);
    assert_eq!(failure.code.as_str(), "field_violation");
    assert!(matches!(failure.detail, ErrorDetail::FieldViolation { .. }));
}

#[cfg(test)]
#[test]
fn url_host_extracts_authority() {
    assert_eq!(
        url_host("https://example.com:8443/a?b#c").as_deref(),
        Some("example.com")
    );
    assert_eq!(url_host("not-a-url"), None);
    assert_eq!(url_host("ftp://user@host.example/x").as_deref(), Some("host.example"));
}
