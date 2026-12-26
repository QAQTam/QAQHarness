//! 配置文档（`providers.toml` JSON）与 V3 词表的接缝。
//!
//! `qaqh_config_schema::profile::ProviderDef` 的 `wire` / `credential` 字段用的是后端配置域
//! 的类型 crate 里的同名枚举——本仓不依赖那个 crate（`qaqh-config` 也没有
//! re-export 这两个枚举）。配置文档是磁盘 JSON，两个字段在盘上就是下面这几个稳定字符串
//! （daemon 的 `ListProviderPresets` 也按同一组字符串构造 V3 词表），因此这里按
//! **磁盘字符串**投影到 [`qaqh_protocol`] 的词表，前端全局只用 V3 枚举。
//!
//! 这不是协议转换层：只处理配置文件里的两个纯值字段。

use qaqh_protocol::{CredentialSource, Wire};
use qaqh_config_schema::profile::ProviderDef;

/// 磁盘字符串 → 凭据类别（未知值按 `ApiKey`：BYOK 是配置文档的缺省语义）。
fn credential_of(raw: &str) -> CredentialSource {
    match raw {
        "chatgpt_plan" => CredentialSource::ChatgptPlan,
        "deepseek_account" => CredentialSource::DeepseekAccount,
        _ => CredentialSource::ApiKey,
    }
}

/// 磁盘字符串 → 线缆协议类别（未知值按 `Chat`，与 `ProviderDef` 的 `#[default]` 同口径）。
fn wire_of(raw: &str) -> Wire {
    match raw {
        "responses" => Wire::Responses,
        "messages" => Wire::Messages,
        "gemini" => Wire::Gemini,
        _ => Wire::Chat,
    }
}

fn field_str(provider: &ProviderDef, field: &str) -> String {
    serde_json::to_value(provider)
        .ok()
        .and_then(|value| value.get(field).and_then(|field| field.as_str()).map(str::to_owned))
        .unwrap_or_default()
}

/// 服务商的凭据类别（V3 词表）。
pub fn credential_kind(provider: &ProviderDef) -> CredentialSource {
    credential_of(&field_str(provider, "credential"))
}

/// 服务商的线缆协议类别（V3 词表）。
pub fn wire_kind(provider: &ProviderDef) -> Wire {
    wire_of(&field_str(provider, "wire"))
}

/// V3 线缆协议 → 磁盘短名（表单回填与 `config.upsertProvider` 载荷同源）。
pub fn wire_label(wire: Wire) -> &'static str {
    match wire {
        Wire::Chat => "chat",
        Wire::Responses => "responses",
        Wire::Messages => "messages",
        Wire::Gemini => "gemini",
    }
}

/// 磁盘短名 → V3 线缆协议（未知值拒绝：表单不该把垃圾写给 daemon）。
pub fn wire_from_label(raw: &str) -> Option<Wire> {
    match raw {
        "chat" => Some(Wire::Chat),
        "responses" => Some(Wire::Responses),
        "messages" => Some(Wire::Messages),
        "gemini" => Some(Wire::Gemini),
        _ => None,
    }
}

/// `ProviderDef` → 磁盘线缆短名（表格展示/表单回填）。
pub fn wire_label_of(provider: &ProviderDef) -> &'static str {
    wire_label(wire_kind(provider))
}

/// V3 凭据类别 → 磁盘短名（`config.upsertProvider` 载荷）。
pub fn credential_label(credential: CredentialSource) -> &'static str {
    match credential {
        CredentialSource::ApiKey => "api_key",
        CredentialSource::ChatgptPlan => "chatgpt_plan",
        CredentialSource::DeepseekAccount => "deepseek_account",
    }
}

/// 判定该 Provider 是否指向 OpenRouter 网关（用于前端仅对 OpenRouter 显式路由控件）。
pub fn is_openrouter_provider(provider_id: &str, provider: &ProviderDef) -> bool {
    if provider_id.eq_ignore_ascii_case("openrouter") {
        return true;
    }
    let Some((_, rest)) = provider.base_url.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    host.eq_ignore_ascii_case("openrouter.ai")
        || host.to_ascii_lowercase().ends_with(".openrouter.ai")
}

/// 判定该模型 id 是否属于 `qwen4-max` 系列（含带日期/厂商前缀变体）。
pub fn is_qwen4_max_model_id(model_id: &str) -> bool {
    let m = model_id.trim().to_ascii_lowercase();
    let tail = m.rsplit('/').next().unwrap_or(m.as_str());
    tail == "qwen4-max" || tail.starts_with("qwen4-max-")
}

/// 判定该 Provider 是否指向 Qwen Token-Plan（千问 Anthropic 兼容网关）。
pub fn is_qwen_token_plan_provider(provider_id: &str, provider: &ProviderDef) -> bool {
    if provider_id.eq_ignore_ascii_case("qwen-token-plan-cn") {
        return true;
    }
    let Some((_, rest)) = provider.base_url.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    host.eq_ignore_ascii_case("qianwenaiapi.com")
        || host.to_ascii_lowercase().ends_with(".qianwenaiapi.com")
}

/// 生成 OpenRouter 路由策略的紧凑摘要（用于模型行副标题与 tooltip）。
pub fn openrouter_routing_summary(
    routing: &qaqh_config_schema::profile::OpenRouterProviderRouting,
) -> Option<String> {
    if routing.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if !routing.only.is_empty() {
        parts.push(format!("钉选 {}", routing.only.join(",")));
    }
    match routing.allow_fallbacks {
        Some(false) => parts.push("禁回退".into()),
        Some(true) if parts.is_empty() => parts.push("允许回退".into()),
        _ => {}
    }
    if routing.require_parameters == Some(true) {
        parts.push("强校验参数".into());
    }
    if !routing.order.is_empty() {
        parts.push(format!("优先 {}", routing.order.join(",")));
    }
    if !routing.ignore.is_empty() {
        parts.push(format!("排除 {}", routing.ignore.join(",")));
    }
    if !parts.is_empty() {
        Some(parts.join(" · "))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qwen4_max_and_token_plan_predicates_match_expected_variants() {
        assert!(is_qwen4_max_model_id("qwen4-max"));
        assert!(is_qwen4_max_model_id("qwen4-max-2026-11"));
        assert!(is_qwen4_max_model_id("qwen/qwen4-max"));
        assert!(!is_qwen4_max_model_id("qwen3.5-plus"));

        let p: ProviderDef = serde_json::from_value(serde_json::json!({
            "name": "Qwen",
            "base_url": "https://token-plan.maas.qianwenaiapi.com/apps/anthropic"
        }))
        .expect("provider");
        assert!(is_qwen_token_plan_provider("custom-id", &p));
        let p2: ProviderDef = serde_json::from_value(serde_json::json!({
            "name": "Other",
            "base_url": "https://api.openai.com/v1"
        }))
        .expect("provider");
        assert!(is_qwen_token_plan_provider("qwen-token-plan-cn", &p2));
        assert!(!is_qwen_token_plan_provider("openrouter", &p2));
    }
}
