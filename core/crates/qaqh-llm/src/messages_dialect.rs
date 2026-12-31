use crate::gateway::{is_kimi_endpoint, is_volcengine_endpoint};
use crate::ChatRequest;

// Moonshot and Volcengine Messages take top-level cache_control plus
// output_config.effort. thinking.budget_tokens is Anthropic-only and is
// not in the Volcengine Messages schema.
pub(crate) fn apply_output_config_effort(
    base_url: &str,
    request: &mut ChatRequest,
    effort_raw: Option<&str>,
    effort_normalized: Option<&str>,
    prompt_cache: bool,
) -> bool {
    let volcengine = is_volcengine_endpoint(base_url);
    if !is_kimi_endpoint(base_url) && !volcengine {
        request.prompt_cache = prompt_cache;
        return false;
    }
    request.prompt_cache = false;
    request.extra_body.insert(
        "cache_control".to_string(),
        serde_json::json!({ "type": "ephemeral", "ttl": "1h" }),
    );
    let effort = if volcengine {
        match effort_raw.map(str::trim) {
            Some(e @ ("none" | "minimal")) => Some(e),
            _ => effort_normalized,
        }
    } else {
        effort_normalized
    };
    if let Some(effort) = effort {
        request.extra_body.insert(
            "output_config".to_string(),
            serde_json::json!({ "effort": effort }),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volcengine_plan_keeps_none_and_skips_budget_tokens() {
        let mut request = ChatRequest::user("hi");
        request.prompt_cache = true;
        let applied = apply_output_config_effort(
            "https://ark.cn-beijing.volces.com/api/plan",
            &mut request,
            Some("none"),
            Some("low"),
            true,
        );
        assert!(applied);
        assert!(!request.prompt_cache);
        assert!(request.reasoning.is_none());
        assert_eq!(
            request.extra_body["cache_control"],
            serde_json::json!({ "type": "ephemeral", "ttl": "1h" })
        );
        assert_eq!(
            request.extra_body["output_config"],
            serde_json::json!({ "effort": "none" })
        );
    }

    #[test]
    fn other_hosts_keep_block_cache_and_do_not_invent_output_config() {
        let mut request = ChatRequest::user("hi");
        let applied = apply_output_config_effort(
            "https://api.anthropic.com",
            &mut request,
            Some("high"),
            Some("high"),
            true,
        );
        assert!(!applied);
        assert!(request.prompt_cache);
        assert!(!request.extra_body.contains_key("output_config"));
        assert!(!request.extra_body.contains_key("cache_control"));
    }
}
