
use std::collections::BTreeMap;

use serde_json::Value;

use qaqh_config_schema::provider::ProviderUsage;

const MODELED_KEYS: &[&str] = &[
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "input_tokens",
    "output_tokens",
    "prompt_cache_hit_tokens",
    "prompt_cache_miss_tokens",
    "cached_tokens",
    "prompt_tokens_details",
    "completion_tokens_details",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "reasoning_tokens",
];

const MAX_EXTRAS: usize = 16;

pub(crate) struct UsageSeed {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,

    pub total_tokens: Option<u32>,
    pub cache_hit_tokens: u32,
    pub cache_miss_tokens: u32,

    pub cache_reported: bool,
    pub reasoning_tokens: u32,
}

pub(crate) fn normalize(seed: UsageSeed, raw: Option<&Value>) -> ProviderUsage {
    ProviderUsage {
        prompt_tokens: seed.prompt_tokens,
        completion_tokens: seed.completion_tokens,
        total_tokens: seed
            .total_tokens
            .unwrap_or_else(|| seed.prompt_tokens.saturating_add(seed.completion_tokens)),
        prompt_cache_hit_tokens: seed.cache_hit_tokens,
        prompt_cache_miss_tokens: seed.cache_miss_tokens,
        reasoning_tokens: seed.reasoning_tokens,
        cache_usage_reported: Some(seed.cache_reported),
        extras: extras_from_raw(raw),
    }
}

fn extras_from_raw(raw: Option<&Value>) -> BTreeMap<String, i64> {
    let mut extras = BTreeMap::new();
    let Some(object) = raw.and_then(Value::as_object) else {
        return extras;
    };
    for (key, value) in object {
        if extras.len() >= MAX_EXTRAS {
            break;
        }
        if MODELED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let Some(number) = value.as_i64() else {
            continue;
        };
        extras.insert(key.clone(), number);
    }
    extras
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seed() -> UsageSeed {
        UsageSeed {
            prompt_tokens: 4970,
            completion_tokens: 16,
            total_tokens: None,
            cache_hit_tokens: 4928,
            cache_miss_tokens: 42,
            cache_reported: true,
            reasoning_tokens: 32,
        }
    }

    #[test]
    fn derives_total_when_endpoint_omits_it() {
        let info = normalize(seed(), None);
        assert_eq!(info.total_tokens, 4986);
        assert!(info.extras.is_empty());
    }

    #[test]
    fn keeps_provider_native_fields_out_of_the_modeled_set() {

        let raw = json!({
            "prompt_tokens": 4970,
            "completion_tokens": 16,
            "total_tokens": 4986,
            "prompt_cache_hit_tokens": 4928,
            "prompt_cache_miss_tokens": 42,
            "cached_tokens": 0,
            "prompt_tokens_details": { "cached_tokens": 0 },
            "completion_tokens_details": { "reasoning_tokens": 32 },
            "reasoning_tokens": 32,
            "prompt_cache_write_tokens": 0,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
            "completion_thinking_tokens": 32,
            "credit": 7
        });
        let extras = normalize(seed(), Some(&raw)).extras;
        assert_eq!(extras.get("credit"), Some(&7));
        assert_eq!(extras.get("completion_thinking_tokens"), Some(&32));
        assert_eq!(extras.get("prompt_cache_write_tokens"), Some(&0));

        for key in MODELED_KEYS {
            assert!(extras.get(*key).is_none(), "{key} 不该进 extras");
        }
    }

    #[test]
    fn drops_non_integer_and_caps_the_key_count() {
        let mut raw = serde_json::Map::new();
        raw.insert("note".into(), json!("不是数字"));
        raw.insert("nil".into(), Value::Null);
        raw.insert("fractional".into(), json!(1.5));
        for index in 0..MAX_EXTRAS + 8 {
            raw.insert(format!("field_{index:02}"), json!(index));
        }
        let extras = extras_from_raw(Some(&Value::Object(raw)));
        assert_eq!(extras.len(), MAX_EXTRAS);
        assert!(extras.get("note").is_none());
        assert!(extras.get("nil").is_none());
        assert!(extras.get("fractional").is_none());
    }
}
