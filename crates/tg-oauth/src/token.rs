//! Random secrets and how they are stored.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// Which kind of bearer secret a token is; the prefix tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Access,
    Refresh,
}

impl TokenKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Access => "rla_",
            Self::Refresh => "rlr_",
        }
    }
}

/// A new token: prefix plus 32 random bytes in unpadded base64url.
pub fn new_token(kind: TokenKind) -> String {
    let bytes: [u8; 32] = rand::random();
    format!("{}{}", kind.prefix(), URL_SAFE_NO_PAD.encode(bytes))
}

/// SHA-256 as lowercase hex. Secrets are stored only in this form.
pub fn hash_secret(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An unguessable identifier (16 random bytes, base64url), for pending
/// requests and dynamically registered client IDs.
pub fn new_id() -> String {
    let bytes: [u8; 16] = rand::random();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A 6-digit one-time code, leading zeros kept. `random_range` draws
/// uniformly, so no digit pattern is more likely than another.
pub fn new_one_time_code() -> String {
    format!("{:06}", rand::random_range(0..1_000_000u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_has_prefix_and_length() {
        let a = new_token(TokenKind::Access);
        let r = new_token(TokenKind::Refresh);
        assert!(a.starts_with("rla_"), "{a}");
        assert!(r.starts_with("rlr_"), "{r}");
        // 32 bytes in unpadded base64url is 43 characters.
        assert_eq!(a.len(), 4 + 43);
        assert_ne!(a, new_token(TokenKind::Access));
    }

    #[test]
    fn hash_is_hex_sha256() {
        assert_eq!(
            hash_secret("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn id_is_url_safe() {
        let id = new_id();
        assert_eq!(id.len(), 22);
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
    }

    #[test]
    fn one_time_code_is_six_digits() {
        for _ in 0..1000 {
            let c = new_one_time_code();
            assert_eq!(c.len(), 6, "{c}");
            assert!(c.bytes().all(|b| b.is_ascii_digit()), "{c}");
        }
    }
}
