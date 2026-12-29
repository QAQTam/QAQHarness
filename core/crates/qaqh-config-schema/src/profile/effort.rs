use crate::profile::model::{ProfilesDocument, ProviderDef};
use crate::provider::{CredentialSource, Wire};

pub const EFFORT_LADDER: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub fn canonical_reasoning_effort(raw: &str) -> Option<&'static str> {
    let folded = raw.trim().to_ascii_lowercase();
    let spaced = folded.replace(['_', '-'], " ");
    let token = match spaced.as_str() {
        "extra high" | "x high" => "xhigh",
        other => other,
    };
    EFFORT_LADDER.iter().copied().find(|level| *level == token)
}

fn effort_rank(token: &str) -> Option<usize> {
    EFFORT_LADDER.iter().position(|level| *level == token)
}

fn host_matches(base_url: &str, domains: &[&str]) -> bool {
    let rest = base_url
        .trim()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url.trim());
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host
        .split(':')
        .next()
        .unwrap_or(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    domains.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

/// Responses ceiling that will actually be applied on the wire.
/// `None` means the resolved effort is sent unchanged.
pub fn transmitted_responses_ceiling(
    base_url: &str,
    wire: Wire,
    credential: CredentialSource,
    configured: Option<&str>,
    reasoning_levels: &[String],
) -> Option<String> {
    if wire != Wire::Responses {
        return None;
    }
    if credential == CredentialSource::DeepseekAccount
        || host_matches(base_url, &["bigmodel.cn", "z.ai"])
    {
        return Some("max".into());
    }
    let mut ceiling = configured
        .and_then(canonical_reasoning_effort)
        .map(str::to_string);
    if host_matches(base_url, &["openrouter.ai"]) && ceiling.as_deref() == Some("high") {
        let higher = reasoning_levels.is_empty()
            || reasoning_levels.iter().any(|level| {
                matches!(
                    canonical_reasoning_effort(level),
                    Some("xhigh" | "max" | "ultra")
                )
            });
        if higher {
            ceiling = Some(
                if reasoning_levels
                    .iter()
                    .any(|level| canonical_reasoning_effort(level) == Some("ultra"))
                {
                    "ultra".into()
                } else {
                    "max".into()
                },
            );
        }
    }
    ceiling
}

pub fn accepted_reasoning_effort(
    provider: &ProviderDef,
    model: &crate::profile::model::ModelDef,
    effort: &str,
) -> Option<&'static str> {
    if !model.capabilities.reasoning {
        return None;
    }
    let canonical = canonical_reasoning_effort(effort)?;
    let listed = model
        .reasoning_levels
        .iter()
        .any(|level| canonical_reasoning_effort(level) == Some(canonical));
    if !listed {
        return None;
    }
    let ceiling = transmitted_responses_ceiling(
        &provider.base_url,
        provider.wire,
        provider.credential,
        provider
            .compat
            .as_ref()
            .and_then(|compat| compat.responses_effort_max.as_deref()),
        &model.reasoning_levels,
    );
    if let Some(max) = ceiling.as_deref() {
        let rank = effort_rank(canonical)?;
        let max_rank = effort_rank(max)?;
        if rank > max_rank {
            return None;
        }
    }
    if let Some(allow) = provider
        .compat
        .as_ref()
        .and_then(|compat| compat.effort_allowlist.as_deref())
    {
        let allowed = allow
            .iter()
            .any(|item| canonical_reasoning_effort(item) == Some(canonical));
        if !allowed {
            return None;
        }
    }
    Some(canonical)
}

pub fn selectable_model_efforts(
    doc: &ProfilesDocument,
    provider_id: &str,
    model_id: &str,
) -> Vec<String> {
    let Some(provider) = doc.providers.get(provider_id) else {
        return Vec::new();
    };
    let Some(model) = provider
        .models
        .get(model_id)
        .filter(|model| model.capabilities.reasoning)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for level in &model.reasoning_levels {
        if let Some(token) = accepted_reasoning_effort(provider, model, level) {
            if !out.iter().any(|seen| seen == token) {
                out.push(token.to_string());
            }
        }
    }
    out
}

pub fn default_model_effort(
    doc: &ProfilesDocument,
    provider_id: &str,
    model_id: &str,
) -> Option<String> {
    let provider = doc.providers.get(provider_id)?;
    let model = provider
        .models
        .get(model_id)
        .filter(|model| model.capabilities.reasoning)?;
    let raw = model.defaults.reasoning_effort.as_deref()?;
    accepted_reasoning_effort(provider, model, raw).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::model::{ModelDef, ModelDefaults, ProfilesDocument, ProviderDef};
    use crate::provider::EndpointCompat;
    use std::collections::BTreeMap;

    #[test]
    fn aliases_collapse_to_the_ladder_token() {
        assert_eq!(canonical_reasoning_effort("xHigh"), Some("xhigh"));
        assert_eq!(canonical_reasoning_effort("Xhigh"), Some("xhigh"));
        assert_eq!(canonical_reasoning_effort("Extra High"), Some("xhigh"));
        assert_eq!(canonical_reasoning_effort("extra_high"), Some("xhigh"));
        assert_eq!(canonical_reasoning_effort("not-a-level"), None);
    }

    fn grok_doc(ceiling: Option<&str>) -> ProfilesDocument {
        let mut doc = ProfilesDocument::default();
        doc.providers.insert(
            "magpie".into(),
            ProviderDef {
                name: "magpie".into(),
                base_url: "http://127.0.0.1:3425/v1".into(),
                wire: Wire::Responses,
                credential: CredentialSource::ApiKey,
                api_key: None,
                headers: BTreeMap::new(),
                compat: ceiling.map(|level| EndpointCompat {
                    responses_effort_max: Some(level.into()),
                    ..EndpointCompat::default()
                }),
                models: BTreeMap::from([(
                    "grok".into(),
                    ModelDef {
                        reasoning_levels: vec![
                            "high".into(),
                            "xHigh".into(),
                            "xhigh".into(),
                            "Xhigh".into(),
                            "Extra High".into(),
                        ],
                        capabilities: crate::provider::ModelCapabilities {
                            reasoning: true,
                            ..Default::default()
                        },
                        defaults: ModelDefaults {
                            reasoning_effort: Some("high".into()),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )]),
            },
        );
        doc
    }

    #[test]
    fn picker_and_resolver_share_the_canonical_xhigh_token() {
        let doc = grok_doc(None);
        assert_eq!(
            selectable_model_efforts(&doc, "magpie", "grok"),
            vec!["high".to_string(), "xhigh".to_string()]
        );
        let provider = doc.providers.get("magpie").unwrap();
        let model = provider.models.get("grok").unwrap();
        assert_eq!(
            accepted_reasoning_effort(provider, model, "Extra High"),
            Some("xhigh")
        );
    }

    #[test]
    fn explicit_high_ceiling_rejects_xhigh() {
        let doc = grok_doc(Some("high"));
        assert_eq!(
            selectable_model_efforts(&doc, "magpie", "grok"),
            vec!["high".to_string()]
        );
        let provider = doc.providers.get("magpie").unwrap();
        let model = provider.models.get("grok").unwrap();
        assert_eq!(accepted_reasoning_effort(provider, model, "xhigh"), None);
    }

    #[test]
    fn openrouter_explicit_high_ceiling_rises_with_declared_levels() {
        assert_eq!(
            transmitted_responses_ceiling(
                "https://openrouter.ai/api/v1",
                Wire::Responses,
                CredentialSource::ApiKey,
                Some("high"),
                &["high".into(), "max".into()],
            )
            .as_deref(),
            Some("max")
        );
        assert_eq!(
            transmitted_responses_ceiling(
                "http://127.0.0.1:3425/v1",
                Wire::Responses,
                CredentialSource::ApiKey,
                None,
                &["xhigh".into()],
            ),
            None
        );
    }
}
