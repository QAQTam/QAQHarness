
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficialPage {

    pub title: String,

    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficialHit {

    pub title: String,

    pub url: String,

    pub summary: String,

    pub content: Option<String>,
}

pub trait OfficialWebTools: Send + Sync {

    fn fetch(&self, url: &str, timeout: Duration) -> Result<OfficialPage, String>;

    fn search(
        &self,
        query: &str,
        count: Option<u32>,
        need_content: bool,
    ) -> Result<Vec<OfficialHit>, String>;
}

#[derive(Clone)]
pub struct OfficialWebBackend(Arc<dyn OfficialWebTools>);

impl OfficialWebBackend {

    pub fn new(backend: Arc<dyn OfficialWebTools>) -> Self {
        Self(backend)
    }

    pub fn inner(&self) -> &dyn OfficialWebTools {
        self.0.as_ref()
    }
}

impl fmt::Debug for OfficialWebBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OfficialWebBackend(<official web tools>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub;

    impl OfficialWebTools for Stub {
        fn fetch(&self, url: &str, _timeout: Duration) -> Result<OfficialPage, String> {
            Ok(OfficialPage {
                title: "stub".into(),
                content: format!("fetched {url}"),
            })
        }

        fn search(
            &self,
            query: &str,
            count: Option<u32>,
            need_content: bool,
        ) -> Result<Vec<OfficialHit>, String> {
            Ok(vec![OfficialHit {
                title: query.into(),
                url: "https://example.test".into(),
                summary: format!("{count:?}/{need_content}"),
                content: None,
            }])
        }
    }

    #[test]
    fn backend_is_shareable_and_debug_is_redacted() {
        let backend = OfficialWebBackend::new(Arc::new(Stub));
        let cloned = backend.clone();
        assert_eq!(
            cloned
                .inner()
                .fetch("https://example.test", Duration::from_secs(1))
                .expect("stub fetch")
                .content,
            "fetched https://example.test"
        );
        let debug = format!("{backend:?}");
        assert_eq!(debug, "OfficialWebBackend(<official web tools>)");
        assert!(!debug.contains("example.test"), "Debug 不得带实现细节");
    }

    #[test]
    fn search_passes_through_optional_arguments() {
        let backend = OfficialWebBackend::new(Arc::new(Stub));
        let hits = backend
            .inner()
            .search("q", Some(5), true)
            .expect("stub search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].summary, "Some(5)/true");
    }
}
