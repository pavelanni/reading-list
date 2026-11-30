//! Request checks the protocol depends on. Pure functions: no I/O, so
//! the tests below pin them down exactly.

use crate::OAuthError;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::{Choice, ConstantTimeEq};

/// Is `verifier` a syntactically valid PKCE code verifier?
/// RFC 7636 §4.1: 43 to 128 characters, each one of the "unreserved"
/// characters `A-Z a-z 0-9 - . _ ~`.
pub fn verifier_is_well_formed(verifier: &str) -> bool {
    verifier
        .chars()
        .all(|c| matches!(c, 'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '.' | '_' | '~' ))
        && (verifier.len() >= 43 && verifier.len() <= 128)
}

/// Does `verifier` match the `challenge` stored at `/authorize`?
/// S256 only (RFC 7636 §4.2, §4.6): the challenge is
/// `BASE64URL-ENCODE(SHA256(ASCII(verifier)))` without padding.
/// A malformed verifier never matches. Compare in constant time.
pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    if !verifier_is_well_formed(verifier) {
        return false;
    }
    let challenge_bytes = Sha256::digest(verifier);
    let our_challenge = URL_SAFE_NO_PAD.encode(challenge_bytes);
    let eq: Choice = our_challenge.as_bytes().ct_eq(challenge.as_bytes());
    eq.into()
}

/// May a client use `requested` as its redirect URI? It must exactly
/// equal one of the client's `registered` URIs **and** one of the
/// operator's `allowed` URIs (OAuth 2.1 §7.5.1: exact string match).
/// Otherwise `OAuthError::InvalidRedirectUri`.
pub fn validate_redirect(
    requested: &str,
    registered: &[String],
    allowed: &[String],
) -> Result<(), OAuthError> {
    if registered.iter().any(|u| u == requested) && allowed.iter().any(|u| u == requested) {
        Ok(())
    } else {
        Err(OAuthError::InvalidRedirectUri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 7636 Appendix B.
    const RFC_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const RFC_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    const CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pkce_rfc7636_appendix_b() {
        assert!(verify_pkce(RFC_VERIFIER, RFC_CHALLENGE));
    }

    #[test]
    fn pkce_wrong_verifier_false() {
        let other = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXX";
        assert!(!verify_pkce(other, RFC_CHALLENGE));
    }

    #[test]
    fn pkce_plain_value_false() {
        // A client sending the "plain" method would use the verifier
        // itself as the challenge; S256-only must reject that.
        assert!(!verify_pkce(RFC_VERIFIER, RFC_VERIFIER));
    }

    #[test]
    fn pkce_malformed_verifier_false() {
        // Too short, even if someone computed the matching challenge.
        assert!(!verify_pkce(
            "abc",
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        ));
    }

    #[test]
    fn verifier_length_bounds() {
        assert!(!verifier_is_well_formed(&"a".repeat(42)));
        assert!(verifier_is_well_formed(&"a".repeat(43)));
        assert!(verifier_is_well_formed(&"a".repeat(128)));
        assert!(!verifier_is_well_formed(&"a".repeat(129)));
    }

    #[test]
    fn verifier_accepts_all_unreserved() {
        let v = "ABCXYZabcxyz0189-._~".repeat(3);
        assert!(verifier_is_well_formed(&v));
    }

    #[test]
    fn verifier_rejects_plus_and_slash() {
        assert!(!verifier_is_well_formed(&format!("{}+", "a".repeat(43))));
        assert!(!verifier_is_well_formed(&format!("{}/", "a".repeat(43))));
    }

    #[test]
    fn verifier_rejects_non_ascii() {
        // 43 characters but more bytes: "é" is two bytes in UTF-8.
        assert!(!verifier_is_well_formed(&format!("{}é", "a".repeat(42))));
    }

    #[test]
    fn redirect_exact_match_ok() {
        assert!(validate_redirect(CALLBACK, &list(&[CALLBACK]), &list(&[CALLBACK])).is_ok());
    }

    #[test]
    fn redirect_trailing_slash_rejected() {
        let req = format!("{CALLBACK}/");
        let err = validate_redirect(&req, &list(&[CALLBACK]), &list(&[CALLBACK])).unwrap_err();
        assert!(matches!(err, OAuthError::InvalidRedirectUri));
    }

    #[test]
    fn redirect_query_appended_rejected() {
        let req = format!("{CALLBACK}?next=https://evil.example");
        assert!(validate_redirect(&req, &list(&[CALLBACK]), &list(&[CALLBACK])).is_err());
    }

    #[test]
    fn redirect_registered_but_not_allowed_rejected() {
        let evil = "https://evil.example/cb";
        assert!(validate_redirect(evil, &list(&[evil]), &list(&[CALLBACK])).is_err());
    }

    #[test]
    fn redirect_allowed_but_not_registered_rejected() {
        let other = "https://claude.com/api/mcp/auth_callback";
        assert!(validate_redirect(other, &list(&[CALLBACK]), &list(&[CALLBACK, other])).is_err());
    }
}
