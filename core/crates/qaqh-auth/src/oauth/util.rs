
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub fn random_urlsafe(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    SystemRandom::new()
        .fill(&mut buf)
        .expect("system CSPRNG failure: refusing to derive OAuth secrets without entropy");
    base64url_encode(&buf)
}

pub fn random_transaction_value() -> String {
    random_urlsafe(32)
}

pub fn random_uuid_v4() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn base64url_encode(bytes: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn base64url_decode(input: &str) -> Result<Vec<u8>, String> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_PAD_INDIFFERENT};

    let normalized = input.replace('+', "-").replace('/', "_");
    URL_SAFE_PAD_INDIFFERENT
        .decode(normalized.as_bytes())
        .map_err(|e| format!("base64url 解码失败: {e}"))
}

pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url_encode(&digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips_and_matches_rfc_examples() {
        assert_eq!(base64url_encode(b""), "");
        assert_eq!(base64url_encode(b"f"), "Zg");
        assert_eq!(base64url_encode(b"fo"), "Zm8");
        assert_eq!(base64url_encode(b"foo"), "Zm9v");
        assert_eq!(base64url_encode(&[0xfb, 0xff]), "-_8");
        for raw in [
            vec![],
            vec![1u8],
            vec![0xff, 0x00, 0x7f, 0x80],
            b"hello world".to_vec(),
        ] {
            let encoded = base64url_encode(&raw);
            assert_eq!(
                base64url_decode(&encoded).expect("decode"),
                raw,
                "{encoded}"
            );
        }

        assert_eq!(base64url_decode("Zm9vYg==").expect("padded"), b"foob");
        assert!(base64url_decode("a").is_err());
        assert!(base64url_decode("****").is_err());
    }

    #[test]
    fn random_values_stay_in_the_urlsafe_alphabet() {

        for size in [16usize, 32, 48] {
            let value = random_urlsafe(size);
            assert!(!value.contains(['+', '/', '=']), "{value}");
        }
    }

    #[test]
    fn transaction_values_are_long_and_unique() {
        let a = random_transaction_value();
        let b = random_transaction_value();
        assert_ne!(a, b);
        assert_eq!(a.len(), 43, "32 字节 → 43 字符: {a}");
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }

    #[test]
    fn uuid_v4_is_shaped_like_a_uuid() {
        let first = random_uuid_v4();
        let second = random_uuid_v4();
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        assert_eq!(first.chars().filter(|c| *c == '-').count(), 4);
        assert_eq!(first.chars().nth(14), Some('4'), "version 位: {first}");
        let variant = first.chars().nth(19).expect("variant");
        assert!(
            matches!(variant, '8' | '9' | 'a' | 'b'),
            "variant 位: {first}"
        );
    }

    #[test]
    fn constant_time_eq_matches_semantics() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn now_ms_is_a_plausible_epoch_millisecond_clock() {

        assert!(now_ms() > 1_577_836_800_000);
    }

    #[test]
    fn pkce_challenge_matches_rfc7636_appendix_b() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
