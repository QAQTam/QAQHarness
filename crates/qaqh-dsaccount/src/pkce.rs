
use qaqh_oauth_core::util::{constant_time_eq, pkce_challenge, random_transaction_value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    verifier: String,
    challenge: String,
    state: String,
}

impl Pkce {

    pub fn new() -> Self {
        let verifier = random_transaction_value();
        Self {
            challenge: pkce_challenge(&verifier),
            verifier,
            state: random_transaction_value(),
        }
    }

    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    pub fn state(&self) -> &str {
        &self.state
    }

    pub fn state_matches(&self, received: &str) -> bool {
        constant_time_eq(self.state.as_bytes(), received.as_bytes())
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_is_the_sha256_of_the_verifier() {

        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn fresh_attempts_are_distinct_and_state_comparison_is_exact() {
        let first = Pkce::new();
        let second = Pkce::new();
        assert_ne!(first.verifier(), second.verifier());
        assert_ne!(first.state(), second.state());
        assert_eq!(first.verifier().len(), 43);
        assert_eq!(first.challenge().len(), 43);
        assert!(first.state_matches(first.state()));
        assert!(!first.state_matches(second.state()));
        assert!(!first.state_matches(""));
    }
}
