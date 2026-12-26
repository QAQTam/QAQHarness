
use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::tool_api::{OfficialHit, OfficialPage, OfficialWebBackend, OfficialWebTools};
use qaqh_config_schema::provider::{CredentialSource, EndpointCompat};

pub fn official_web_enabled(credential: CredentialSource, compat: &EndpointCompat) -> bool {
    credential == CredentialSource::DeepseekAccount && compat.official_web_tools
}

pub fn backend_for(
    credential: CredentialSource,
    compat: &EndpointCompat,
) -> Option<OfficialWebBackend> {
    if !official_web_enabled(credential, compat) {
        return None;
    }
    let manager = qaqh_auth::dsaccount::manager()?;
    Some(OfficialWebBackend::new(Arc::new(DsOfficialWeb {
        config: manager.config().clone(),
    })))
}

struct DsOfficialWeb {

    config: qaqh_auth::dsaccount::DsClientConfig,
}

impl DsOfficialWeb {

    fn client(&self, timeout: Duration) -> qaqh_auth::dsaccount::DsClient {
        let mut config = self.config.clone();
        if !timeout.is_zero() {
            config.timeout = timeout;
        }
        qaqh_auth::dsaccount::DsClient::new(config)
    }
}

impl OfficialWebTools for DsOfficialWeb {
    fn fetch(&self, url: &str, timeout: Duration) -> Result<OfficialPage, String> {
        let token = account_token()?;
        let page = self
            .client(timeout)
            .fetch_web(&token, url)
            .map_err(ds_message)?;
        Ok(OfficialPage {
            title: page.title,
            content: page.content,
        })
    }

    fn search(
        &self,
        query: &str,
        count: Option<u32>,
        need_content: bool,
    ) -> Result<Vec<OfficialHit>, String> {
        let token = account_token()?;
        let mut request = qaqh_auth::dsaccount::WebSearchRequest::new(query).with_content(need_content);
        if let Some(count) = count {
            request = request.with_count(count);
        }
        let hits = self
            .client(Duration::ZERO)
            .search_web(&token, &request)
            .map_err(ds_message)?;
        Ok(hits
            .into_iter()
            .map(|hit| OfficialHit {
                title: hit.title,
                url: hit.url,
                summary: hit.summary,

                content: (need_content && !hit.content.is_empty()).then_some(hit.content),
            })
            .collect())
    }
}

fn account_token() -> Result<String, String> {
    let manager = qaqh_auth::dsaccount::manager().ok_or_else(|| {
        "DeepSeek 账号额度需要先登录：请在设置页用 DeepSeek 账号登录后重试".to_string()
    })?;
    manager.token().map_err(|error| error.message().to_string())
}

fn ds_message(error: qaqh_auth::dsaccount::DsError) -> String {
    error.message().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compat(official_web_tools: bool) -> EndpointCompat {
        EndpointCompat {
            official_web_tools,
            ..EndpointCompat::default()
        }
    }

    #[test]
    fn only_the_deepseek_account_credit_with_the_flag_is_enabled() {
        use qaqh_config_schema::provider::CredentialSource;
        let on = compat(true);
        let off = compat(false);

        assert!(official_web_enabled(CredentialSource::DeepseekAccount, &on));
        assert!(!official_web_enabled(
            CredentialSource::DeepseekAccount,
            &off
        ));
        assert!(!official_web_enabled(CredentialSource::ApiKey, &on));
        assert!(!official_web_enabled(CredentialSource::ChatgptPlan, &on));
        assert!(!official_web_enabled(CredentialSource::ApiKey, &off));
    }

    #[test]
    fn backend_is_absent_when_the_flag_is_off() {

        assert!(backend_for(CredentialSource::ApiKey, &compat(false)).is_none());
        assert!(backend_for(CredentialSource::DeepseekAccount, &compat(false)).is_none());
    }
}
