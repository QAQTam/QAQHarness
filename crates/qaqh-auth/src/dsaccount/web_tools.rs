
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::dsaccount::client::DsClient;
use crate::dsaccount::error::{DsCode, DsError};
use crate::dsaccount::protocol;

const MAX_QUERY_CHARS: usize = 128;

const MAX_QUESTION_CHARS: usize = 128;

const MAX_COUNT: u32 = 50;

const MAX_FETCH_URL_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchRequest {

    pub query: String,

    pub count: Option<u32>,

    pub ori_question: Option<String>,

    pub localization: Option<String>,

    pub need_content: bool,
}

impl WebSearchRequest {

    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            count: None,
            ori_question: None,
            localization: None,
            need_content: false,
        }
    }

    pub fn with_count(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }

    pub fn with_original_question(mut self, question: impl Into<String>) -> Self {
        self.ori_question = Some(question.into());
        self
    }

    pub fn with_content(mut self, need_content: bool) -> Self {
        self.need_content = need_content;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct WebSearchHit {

    #[serde(default)]
    pub rerank_score: f64,

    #[serde(default)]
    pub title: String,

    #[serde(default)]
    pub url: String,

    #[serde(default)]
    pub snippet: String,

    #[serde(default)]
    pub summary: String,

    #[serde(default)]
    pub content: String,

    #[serde(default)]
    pub site_name: Option<String>,

    #[serde(default)]
    pub site_icon: Option<String>,

    #[serde(default)]
    pub date: Option<String>,

    #[serde(default)]
    pub authority: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct FetchedPage {

    #[serde(default)]
    pub title: String,

    #[serde(default)]
    pub content: String,
}

#[derive(Deserialize)]
struct SearchEnvelope {
    #[serde(default)]
    results: Vec<WebSearchHit>,
}

impl DsClient {

    pub fn search_web(
        &self,
        token: &str,
        request: &WebSearchRequest,
    ) -> Result<Vec<WebSearchHit>, DsError> {
        let body = search_body(request)?;
        let headers = self.headers(Some(token));
        let response = self.http.post_json(
            &self.inference_url(protocol::WEB_SEARCH_PATH),
            &Self::pairs(&headers),
            &body,
        )?;
        Self::ensure_success(&response)?;
        let envelope: SearchEnvelope = serde_json::from_str(&response.body).map_err(|_| {

            DsError::new(DsCode::Protocol, "Search 响应不是合法的 results 结构")
        })?;
        Ok(envelope.results)
    }

    pub fn fetch_web(&self, token: &str, url: &str) -> Result<FetchedPage, DsError> {
        validate_fetch_url(url)?;
        let headers = self.headers(Some(token));
        let response = self.http.post_json(
            &self.inference_url(protocol::WEB_FETCH_PATH),
            &Self::pairs(&headers),
            &json!({ "url": url }),
        )?;
        Self::ensure_success(&response)?;
        serde_json::from_str::<FetchedPage>(&response.body).map_err(|_| {
            DsError::new(
                DsCode::Protocol,
                "Fetch 响应不是合法的 {title, content} 结构",
            )
        })
    }
}

fn search_body(request: &WebSearchRequest) -> Result<Value, DsError> {
    let chars = request.query.chars().count();
    if chars == 0 || chars > MAX_QUERY_CHARS || request.query.trim().is_empty() {
        return Err(invalid(format!(
            "query 必须为 1～{MAX_QUERY_CHARS} 个非空白字符（收到 {chars}）"
        )));
    }
    let mut body = Map::new();
    body.insert("query".into(), json!(request.query));
    if let Some(count) = request.count {
        if !(1..=MAX_COUNT).contains(&count) {
            return Err(invalid(format!(
                "count 必须在 1～{MAX_COUNT} 之间（收到 {count}）"
            )));
        }
        body.insert("count".into(), json!(count));
    }
    if let Some(question) = &request.ori_question {
        let chars = question.chars().count();
        if chars == 0 || chars > MAX_QUESTION_CHARS {
            return Err(invalid(format!(
                "ori_question 必须为 1～{MAX_QUESTION_CHARS} 个字符（收到 {chars}）"
            )));
        }
        body.insert("ori_question".into(), json!(question));
    }
    if let Some(localization) = &request.localization {
        body.insert("localization".into(), json!(localization));
    }
    body.insert("need_content".into(), json!(request.need_content));
    Ok(Value::Object(body))
}

fn validate_fetch_url(raw: &str) -> Result<(), DsError> {
    if raw.len() > MAX_FETCH_URL_BYTES {
        return Err(invalid(format!(
            "url 长度不得超过 {MAX_FETCH_URL_BYTES} 字节（收到 {}）",
            raw.len()
        )));
    }
    let parsed = url::Url::parse(raw).map_err(|_| invalid("url 不是合法 URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid("url 必须是 http(s)"));
    }
    if parsed.host_str().is_none() {
        return Err(invalid("url 必须带 host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("url 不得携带用户名或密码"));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> DsError {
    DsError::new(DsCode::Protocol, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_body_omits_defaults_and_carries_the_flags() {
        let body = search_body(&WebSearchRequest::new("DeepSeek V4").with_count(5))
            .expect("valid request");
        assert_eq!(body["query"], "DeepSeek V4");
        assert_eq!(body["count"], 5);
        assert_eq!(body["need_content"], false);
        assert!(body.get("ori_question").is_none(), "未提供就不下发");
        assert!(body.get("localization").is_none(), "未提供就不下发");
    }

    #[test]
    fn search_validation_matches_the_official_ranges() {
        for query in ["", "   ", &"字".repeat(MAX_QUERY_CHARS + 1)] {
            assert_eq!(
                search_body(&WebSearchRequest::new(query))
                    .expect_err("invalid query")
                    .code(),
                DsCode::Protocol,
                "query={query:?}"
            );
        }
        assert!(search_body(&WebSearchRequest::new("字".repeat(MAX_QUERY_CHARS))).is_ok());
        for count in [0, MAX_COUNT + 1] {
            assert_eq!(
                search_body(&WebSearchRequest::new("q").with_count(count))
                    .expect_err("invalid count")
                    .code(),
                DsCode::Protocol,
                "count={count}"
            );
        }
        assert!(search_body(&WebSearchRequest::new("q").with_count(MAX_COUNT)).is_ok());
        assert!(
            search_body(
                &WebSearchRequest::new("q").with_original_question("问".repeat(MAX_QUESTION_CHARS))
            )
            .is_ok()
        );
        assert!(
            search_body(
                &WebSearchRequest::new("q")
                    .with_original_question("问".repeat(MAX_QUESTION_CHARS + 1))
            )
            .is_err()
        );
    }

    #[test]
    fn fetch_url_validation_rejects_non_http_and_userinfo() {
        assert!(validate_fetch_url("https://example.com/a").is_ok());
        for url in [
            "",
            "example.com/a",
            "ftp://example.com/a",
            "https://user:pass@example.com/a",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                validate_fetch_url(url).expect_err("invalid url").code(),
                DsCode::Protocol,
                "url={url}"
            );
        }
    }

    #[test]
    fn hits_tolerate_missing_optional_fields() {
        let hits: Vec<WebSearchHit> =
            serde_json::from_str::<SearchEnvelope>(r#"{"results":[{"title":"t","url":"u"}]}"#)
                .expect("parse")
                .results;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "t");
        assert_eq!(hits[0].snippet, "");
        assert_eq!(hits[0].site_name, None);
        assert_eq!(hits[0].rerank_score, 0.0);
    }
}
