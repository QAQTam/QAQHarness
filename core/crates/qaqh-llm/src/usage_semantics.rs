
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use qaqh_config_schema::provider::CacheUsageSemantics;

const INCLUSIVE_RATIO: f64 = 0.9;

const EXCLUSIVE_RATIO: f64 = 0.5;

const MAX_LATCHES: usize = 512;

const ENV_OVERRIDE: &str = "QAQH_CACHE_USAGE_SEMANTICS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolved {
    Inclusive,
    Exclusive,
}

#[derive(Debug, Clone)]
pub(crate) struct Scope {

    fixed: Option<Resolved>,
    key: String,
}

impl Scope {

    pub(crate) fn new(declared: CacheUsageSemantics, key: impl Into<String>) -> Self {
        Self {
            fixed: declared_resolution(declared).or_else(env_resolution),
            key: key.into(),
        }
    }

    pub(crate) fn resolve(&self, input: u32, creation: u32, cache_read: u32) -> Resolved {
        if let Some(fixed) = self.fixed {
            return fixed;
        }
        observe(&self.key, input, creation, cache_read)
    }
}

pub(crate) fn split(semantics: Resolved, input: u32, creation: u32, cache_read: u32) -> (u32, u32) {
    match semantics {
        Resolved::Inclusive => {
            let hit = cache_read.min(input);
            (input.saturating_sub(hit), hit)
        }
        Resolved::Exclusive => (input.saturating_add(creation), cache_read),
    }
}

fn detect(input: u32, cache_read: u32) -> Option<Resolved> {
    if cache_read == 0 {

        return None;
    }
    let input = f64::from(input);
    let cache_read = f64::from(cache_read);
    if input >= cache_read * INCLUSIVE_RATIO {
        Some(Resolved::Inclusive)
    } else if input < cache_read * EXCLUSIVE_RATIO {
        Some(Resolved::Exclusive)
    } else {
        None
    }
}

fn declared_resolution(declared: CacheUsageSemantics) -> Option<Resolved> {
    match declared {
        CacheUsageSemantics::Auto => None,
        CacheUsageSemantics::Inclusive => Some(Resolved::Inclusive),
        CacheUsageSemantics::Exclusive => Some(Resolved::Exclusive),
    }
}

fn env_resolution() -> Option<Resolved> {
    parse_override(std::env::var(ENV_OVERRIDE).ok().as_deref())
}

fn parse_override(raw: Option<&str>) -> Option<Resolved> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "inclusive" => Some(Resolved::Inclusive),
        "exclusive" => Some(Resolved::Exclusive),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Latch {
    decided: Option<Resolved>,
    pending: Option<Resolved>,
    last_signature: Option<(u32, u32, u32)>,
}

fn latches() -> &'static Mutex<HashMap<String, Latch>> {
    static LATCHES: OnceLock<Mutex<HashMap<String, Latch>>> = OnceLock::new();
    LATCHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn observe(key: &str, input: u32, creation: u32, cache_read: u32) -> Resolved {
    let Some(signal) = detect(input, cache_read) else {
        return Resolved::Exclusive;
    };
    let mut map = latches().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > MAX_LATCHES {
        map.clear();
    }
    let latch = map.entry(key.to_string()).or_default();
    if let Some(decided) = latch.decided {
        return decided;
    }
    let signature = (input, creation, cache_read);
    if latch.last_signature == Some(signature) {

        return Resolved::Exclusive;
    }
    latch.last_signature = Some(signature);
    if latch.pending == Some(signal) {
        latch.decided = Some(signal);
        latch.pending = None;
        log::info!(
            "[usage] cache semantics latched to {signal:?} for {key} (input={input} creation={creation} cache_read={cache_read})"
        );
        return signal;
    }
    latch.pending = Some(signal);
    Resolved::Exclusive
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(key: &str) -> Scope {
        Scope::new(CacheUsageSemantics::Auto, key)
    }

    #[test]
    fn inclusive_and_exclusive_signals_are_opposite() {

        assert_eq!(detect(6835, 6144), Some(Resolved::Inclusive));

        assert_eq!(detect(200, 15_000), Some(Resolved::Exclusive));

        assert_eq!(detect(6835, 0), None);

        assert_eq!(detect(8000, 10_000), None);
    }

    #[test]
    fn latch_needs_two_agreeing_samples() {
        let key = "latch-two-samples";
        let s = scope(key);
        assert_eq!(
            s.resolve(6835, 0, 6144),
            Resolved::Exclusive,
            "首个样本只登记待确认信号，先按协议契约的 exclusive 读数"
        );
        assert_eq!(
            s.resolve(7100, 0, 6600),
            Resolved::Inclusive,
            "第二个一致样本锁定 inclusive"
        );
        assert_eq!(
            s.resolve(200, 0, 15_000),
            Resolved::Inclusive,
            "锁定后不再翻转"
        );
    }

    #[test]
    fn one_big_paste_does_not_latch() {
        let key = "latch-big-paste";
        let s = scope(key);

        assert_eq!(s.resolve(20_000, 0, 15_000), Resolved::Exclusive);

        assert_eq!(s.resolve(200, 0, 15_000), Resolved::Exclusive);
        assert_eq!(
            s.resolve(210, 0, 15_100),
            Resolved::Exclusive,
            "两次不一致 → 不锁定，继续按协议契约读"
        );
    }

    #[test]
    fn the_same_response_observed_twice_does_not_self_confirm() {
        let key = "latch-dedupe";
        let s = scope(key);
        let usage = (6835, 0, 6144);
        assert_eq!(s.resolve(usage.0, usage.1, usage.2), Resolved::Exclusive);
        assert_eq!(
            s.resolve(usage.0, usage.1, usage.2),
            Resolved::Exclusive,
            "同签名重复观测不算第二次样本"
        );
        assert_eq!(
            s.resolve(6836, 0, 6145),
            Resolved::Inclusive,
            "换一组数字才算第二样本"
        );
    }

    #[test]
    fn declared_semantics_wins_without_observation() {
        let key = "declared-inclusive";
        let s = Scope::new(CacheUsageSemantics::Inclusive, key);

        assert_eq!(s.resolve(200, 0, 15_000), Resolved::Inclusive);

        assert_eq!(
            scope(key).resolve(200, 0, 15_000),
            Resolved::Exclusive,
            "声明不写 latch，Auto 作用域仍从协议契约起步"
        );
    }

    #[test]
    fn env_spelling_is_case_insensitive_and_strict() {
        assert_eq!(
            parse_override(Some(" Inclusive ")),
            Some(Resolved::Inclusive)
        );
        assert_eq!(parse_override(Some("EXCLUSIVE")), Some(Resolved::Exclusive));
        assert_eq!(parse_override(Some("auto")), None);
        assert_eq!(parse_override(None), None);
    }

    #[test]
    fn split_follows_the_two_semantics() {

        assert_eq!(split(Resolved::Inclusive, 6835, 0, 6144), (691, 6144));

        assert_eq!(split(Resolved::Exclusive, 481, 50, 413_000), (531, 413_000));

        assert_eq!(split(Resolved::Inclusive, 100, 0, 500), (0, 100));
    }
}
