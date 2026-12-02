
use serde_json::Value;

pub fn parse_arg(args: &str, key: &str) -> Option<String> {
    serde_json::from_str::<Value>(args)
        .ok()
        .and_then(|v| v.get(key)?.as_str().map(|s| s.to_string()))
}

pub fn parse_arg_or(args: &str, key: &str, default: &str) -> String {
    parse_arg(args, key).unwrap_or_else(|| default.to_string())
}

pub fn parse_opt(args: &str, key: &str) -> Option<String> {
    parse_arg(args, key)
}
