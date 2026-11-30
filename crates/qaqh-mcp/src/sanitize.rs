
pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| !secret.is_empty())
        .collect();
    ordered.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let mut out = text.to_owned();
    for secret in ordered {
        out = out.replace(secret, "[redacted]");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_all_values_with_fixed_marker() {
        let secrets = vec!["sk-alpha".to_owned(), "sk-beta-longer".to_owned()];
        let out = redact_secrets("key=sk-alpha other=sk-beta-longer none=sk-gamma", &secrets);
        assert_eq!(out, "key=[redacted] other=[redacted] none=sk-gamma");
    }

    #[test]
    fn longer_value_replaced_first_no_partial_leak() {

        let secrets = vec!["abc".to_owned(), "abcdef".to_owned()];
        let out = redact_secrets("x=abcdef y=abc", &secrets);
        assert_eq!(out, "x=[redacted] y=[redacted]");
    }

    #[test]
    fn empty_secrets_are_skipped() {
        assert_eq!(redact_secrets("a= b=", &["".to_owned()]), "a= b=");
        assert_eq!(redact_secrets("plain", &[]), "plain");
    }
}
