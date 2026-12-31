
use crate::provider::{CredentialSource, Wire};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreset {

    pub id: &'static str,

    pub name: &'static str,

    pub base_url: &'static str,

    pub wire: Wire,

    pub credential: CredentialSource,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek 官方",
        base_url: "https://api.deepseek.com",
        wire: Wire::Chat,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "deepseek-oauth",
        name: "DeepSeek 官方（OAuth 套餐）",
        base_url: "https://api.deepseek.com",
        wire: Wire::Responses,
        credential: CredentialSource::DeepseekAccount,
    },
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        wire: Wire::Chat,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "anthropic",
        name: "Anthropic",
        base_url: "https://api.anthropic.com",
        wire: Wire::Messages,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "gemini",
        name: "Google Gemini",

        base_url: "https://generativelanguage.googleapis.com/v1beta",
        wire: Wire::Gemini,
        credential: CredentialSource::ApiKey,
    },

    ProviderPreset {
        id: "qianwen",
        name: "千问 AI 平台（Anthropic 兼容面）",
        base_url: "https://maas.qianwenaiapi.com/apps/anthropic",
        wire: Wire::Messages,
        credential: CredentialSource::ApiKey,
    },

    ProviderPreset {
        id: "qwen-token-plan-cn",
        name: "Qwen (Token-Plan CN)",
        base_url: "https://token-plan.maas.qianwenaiapi.com/apps/anthropic",
        wire: Wire::Messages,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "glm-coding-plan",
        name: "智谱 GLM（Coding Plan）",
        base_url: "https://open.bigmodel.cn/api/v1",
        wire: Wire::Responses,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        wire: Wire::Responses,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "kimi",
        name: "Kimi API",
        base_url: "https://api.moonshot.cn/anthropic",
        wire: Wire::Messages,
        credential: CredentialSource::ApiKey,
    },
    ProviderPreset {
        id: "ark-plan",
        name: "火山方舟（Plan）",
        base_url: "https://ark.cn-beijing.volces.com/api/plan",
        wire: Wire::Messages,
        credential: CredentialSource::ApiKey,
    },
];

pub fn provider_preset(id: &str) -> Option<&'static ProviderPreset> {
    PROVIDER_PRESETS.iter().find(|preset| preset.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_ids_are_valid_provider_ids_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for preset in PROVIDER_PRESETS {
            assert!(
                !preset.id.is_empty()
                    && preset.id.len() <= 64
                    && preset.id.chars().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || c == '_'
                        || c == '-'),
                "preset id {:?} must satisfy the provider id charset",
                preset.id
            );
            assert!(
                seen.insert(preset.id),
                "duplicate preset id {:?}",
                preset.id
            );
            assert!(preset.base_url.starts_with("https://"), "{:?}", preset.id);
        }
    }

    #[test]
    fn lookup_misses_return_none() {
        assert!(provider_preset("deepseek").is_some());
        let glm = provider_preset("glm-coding-plan").expect("glm coding plan preset");
        assert_eq!(glm.base_url, "https://open.bigmodel.cn/api/v1");
        assert_eq!(glm.wire, Wire::Responses);
        let kimi = provider_preset("kimi").expect("kimi preset");
        assert_eq!(kimi.base_url, "https://api.moonshot.cn/anthropic");
        assert_eq!(kimi.wire, Wire::Messages);
        assert_eq!(kimi.credential, CredentialSource::ApiKey);
        let ark = provider_preset("ark-plan").expect("ark plan preset");
        assert_eq!(ark.base_url, "https://ark.cn-beijing.volces.com/api/plan");
        assert_eq!(ark.wire, Wire::Messages);
        assert_eq!(ark.credential, CredentialSource::ApiKey);
        assert!(provider_preset("no-such-preset").is_none());
    }
}
