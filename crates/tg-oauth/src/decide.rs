//! State transitions of the flow, as pure functions over snapshots of
//! stored rows. The store loads a row, one of these decides, the store
//! applies the outcome; so every rule is testable without a database.

use chrono::{DateTime, Utc};

use crate::OAuthError;
use crate::checks::verify_pkce;
use crate::hash_secret;

use subtle::{Choice, ConstantTimeEq};

/// Lifecycle of an approval request created by `/authorize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingStatus {
    /// Waiting for the one-time code.
    Pending,
    /// The owner tapped Deny in Telegram.
    Denied,
    /// Too many wrong codes.
    Failed,
    /// The right code was entered; an authorization code was issued.
    Consumed,
}

/// What the decisions need from an `oauth_pending` row. `Debug` hides
/// `code_hash`: a SHA-256 of 6 digits is reversed by trying all 10^6.
#[derive(Clone)]
pub struct PendingView {
    pub status: PendingStatus,
    /// `hash_secret` of the one-time code sent to Telegram.
    pub code_hash: String,
    /// Wrong codes entered so far.
    pub attempts: u32,
    pub expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for PendingView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingView")
            .field("status", &self.status)
            .field("code_hash", &"<redacted>")
            .field("attempts", &self.attempts)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Outcome of a code submitted on the code-entry page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCheck {
    /// Right code: issue an authorization code.
    Accept,
    /// Wrong code; `left` more tries before lockout.
    Retry { left: u32 },
    /// Wrong code and no tries left: the request fails.
    Lockout,
    /// The owner denied this request.
    Denied,
    /// The request timed out.
    Expired,
    /// Already used or already failed.
    Gone,
}

/// Decide what happens when someone submits `submitted` for request `p`.
/// Spaces in `submitted` are ignored ("482 019" equals "482019"). Any
/// wrong code, including one of the wrong length, uses up one of
/// `max_attempts` tries; the try that reaches `max_attempts` is
/// `Lockout`. Compare hashes in constant time.
pub fn check_one_time_code(
    p: &PendingView,
    submitted: &str,
    max_attempts: u32,
    now: DateTime<Utc>,
) -> CodeCheck {
    match p.status {
        PendingStatus::Denied => CodeCheck::Denied,
        PendingStatus::Consumed | PendingStatus::Failed => CodeCheck::Gone,
        PendingStatus::Pending => {
            if p.attempts >= max_attempts {
                return CodeCheck::Lockout;
            }
            if now >= p.expires_at {
                return CodeCheck::Expired;
            }
            let cleaned_submitted = submitted.replace(" ", "");
            let hash_submitted = hash_secret(cleaned_submitted.as_str());
            let eq: Choice = hash_submitted.as_bytes().ct_eq(p.code_hash.as_bytes());
            if bool::from(eq) {
                CodeCheck::Accept
            } else {
                let left_attempts = max_attempts - p.attempts - 1;
                if left_attempts == 0 {
                    CodeCheck::Lockout
                } else {
                    CodeCheck::Retry {
                        left: left_attempts,
                    }
                }
            }
        }
    }
}

/// Outcome of the owner tapping Deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyOutcome {
    Denied,
    AlreadyDecided,
    Expired,
    /// The callback came from someone other than the bot's owner.
    NotOwner,
}

/// Decide a Deny tap from Telegram user `from_user` on request `p`.
/// Only `owner` may deny; only a pending, unexpired request can change.
pub fn decide_deny(p: &PendingView, from_user: u64, owner: u64, now: DateTime<Utc>) -> DenyOutcome {
    if from_user != owner {
        return DenyOutcome::NotOwner;
    }
    if now >= p.expires_at && p.status == PendingStatus::Pending {
        return DenyOutcome::Expired;
    }
    match p.status {
        PendingStatus::Pending => DenyOutcome::Denied,
        _ => DenyOutcome::AlreadyDecided,
    }
}

/// What the decisions need from an `oauth_code` row.
#[derive(Debug, Clone)]
pub struct CodeView {
    pub used: bool,
    pub expires_at: DateTime<Utc>,
    pub client_id: String,
    pub redirect_uri: String,
    /// The resource the code is bound to (RFC 8707).
    pub resource: String,
    /// PKCE `code_challenge` from `/authorize`.
    pub challenge: String,
}

/// Outcome of exchanging an authorization code at `/token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeUse {
    /// Issue access and refresh tokens.
    Issue,
    /// The code was already used: revoke everything issued from it.
    Replay,
    Reject(OAuthError),
}

/// Decide an `authorization_code` grant (RFC 6749 §4.1.3, RFC 7636 §4.6,
/// RFC 8707 §2.2). A used code is `Replay` whatever else is wrong with
/// the request (RFC 6749 §4.1.2). Every other failure is
/// `Reject(OAuthError::InvalidGrant)`. `resource: None` is allowed and
/// means the code's own resource. Use `crate::checks::verify_pkce`.
pub fn decide_code_use(
    c: &CodeView,
    client_id: &str,
    redirect_uri: &str,
    resource: Option<&str>,
    verifier: &str,
    now: DateTime<Utc>,
) -> CodeUse {
    if c.used {
        return CodeUse::Replay;
    }
    if !verify_pkce(verifier, &c.challenge)
        || now >= c.expires_at
        || client_id != c.client_id
        || redirect_uri != c.redirect_uri
    {
        return CodeUse::Reject(OAuthError::InvalidGrant);
    }
    if let Some(r) = resource
        && r != c.resource
    {
        return CodeUse::Reject(OAuthError::InvalidGrant);
    }
    CodeUse::Issue
}

/// What the decisions need from a refresh token row and its grant.
#[derive(Debug, Clone)]
pub struct RefreshView {
    /// Already exchanged for a newer pair.
    pub used: bool,
    pub expires_at: DateTime<Utc>,
    pub client_id: String,
    pub grant_revoked: bool,
}

/// Outcome of a `refresh_token` grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshUse {
    /// Issue a new pair and mark this refresh token used.
    Rotate,
    /// A used refresh token came back: assume theft, revoke the grant.
    Reuse,
    Reject(OAuthError),
}

/// Decide a `refresh_token` grant with rotation (OAuth 2.1 §4.3.1).
/// A revoked grant, an expired token or another client's token is
/// `Reject(OAuthError::InvalidGrant)`; a used token on a live grant is
/// `Reuse`.
pub fn decide_refresh(r: &RefreshView, client_id: &str, now: DateTime<Utc>) -> RefreshUse {
    if r.grant_revoked {
        return RefreshUse::Reject(OAuthError::InvalidGrant);
    }
    if r.used {
        return RefreshUse::Reuse;
    }
    if now >= r.expires_at || client_id != r.client_id {
        return RefreshUse::Reject(OAuthError::InvalidGrant);
    }
    RefreshUse::Rotate
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::hash_secret;

    const OWNER: u64 = 42;
    const MAX: u32 = 5;
    const CLIENT: &str = "client-1";
    const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";
    const RESOURCE: &str = "https://x.net/mcp";
    // RFC 7636 Appendix B.
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-28T12:00:00Z")
            .unwrap()
            .into()
    }

    fn pending(status: PendingStatus, attempts: u32) -> PendingView {
        PendingView {
            status,
            code_hash: hash_secret("482019"),
            attempts,
            expires_at: now() + Duration::minutes(5),
        }
    }

    fn code(used: bool) -> CodeView {
        CodeView {
            used,
            expires_at: now() + Duration::seconds(60),
            client_id: CLIENT.into(),
            redirect_uri: REDIRECT.into(),
            resource: RESOURCE.into(),
            challenge: CHALLENGE.into(),
        }
    }

    fn refresh(used: bool, revoked: bool) -> RefreshView {
        RefreshView {
            used,
            expires_at: now() + Duration::days(30),
            client_id: CLIENT.into(),
            grant_revoked: revoked,
        }
    }

    fn use_code(c: &CodeView) -> CodeUse {
        decide_code_use(c, CLIENT, REDIRECT, Some(RESOURCE), VERIFIER, now())
    }

    const INVALID_GRANT: CodeUse = CodeUse::Reject(OAuthError::InvalidGrant);

    // One-time code

    #[test]
    fn code_check_accepts_correct() {
        let p = pending(PendingStatus::Pending, 0);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, now()),
            CodeCheck::Accept
        );
    }

    #[test]
    fn code_check_strips_spaces_and_rejects_short() {
        let p = pending(PendingStatus::Pending, 0);
        assert_eq!(
            check_one_time_code(&p, "482 019", MAX, now()),
            CodeCheck::Accept
        );
        assert_eq!(
            check_one_time_code(&p, " 482019 ", MAX, now()),
            CodeCheck::Accept
        );
        assert_eq!(
            check_one_time_code(&p, "48201", MAX, now()),
            CodeCheck::Retry { left: 4 }
        );
    }

    #[test]
    fn code_check_wrong_counts_down() {
        let p = pending(PendingStatus::Pending, 2);
        assert_eq!(
            check_one_time_code(&p, "000000", MAX, now()),
            CodeCheck::Retry { left: 2 }
        );
    }

    #[test]
    fn code_check_fifth_failure_locks_out() {
        let p = pending(PendingStatus::Pending, 4);
        assert_eq!(
            check_one_time_code(&p, "000000", MAX, now()),
            CodeCheck::Lockout
        );
    }

    #[test]
    fn code_check_right_code_on_last_try_accepted() {
        let p = pending(PendingStatus::Pending, 4);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, now()),
            CodeCheck::Accept
        );
    }

    #[test]
    fn code_check_expired() {
        let p = pending(PendingStatus::Pending, 0);
        let later = now() + Duration::minutes(5);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, later),
            CodeCheck::Expired
        );
    }

    #[test]
    fn code_check_after_deny_is_denied() {
        let p = pending(PendingStatus::Denied, 0);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, now()),
            CodeCheck::Denied
        );
    }

    #[test]
    fn code_check_consumed_is_gone() {
        let p = pending(PendingStatus::Consumed, 0);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, now()),
            CodeCheck::Gone
        );
        let p = pending(PendingStatus::Failed, 5);
        assert_eq!(
            check_one_time_code(&p, "482019", MAX, now()),
            CodeCheck::Gone
        );
    }

    // Deny

    #[test]
    fn deny_pending_by_owner() {
        let p = pending(PendingStatus::Pending, 0);
        assert_eq!(decide_deny(&p, OWNER, OWNER, now()), DenyOutcome::Denied);
    }

    #[test]
    fn deny_wrong_user_not_owner() {
        let p = pending(PendingStatus::Pending, 0);
        assert_eq!(decide_deny(&p, 7, OWNER, now()), DenyOutcome::NotOwner);
        // Even on a finished request a stranger learns nothing more.
        let p = pending(PendingStatus::Consumed, 0);
        assert_eq!(decide_deny(&p, 7, OWNER, now()), DenyOutcome::NotOwner);
    }

    #[test]
    fn deny_twice_already_decided() {
        let p = pending(PendingStatus::Denied, 0);
        assert_eq!(
            decide_deny(&p, OWNER, OWNER, now()),
            DenyOutcome::AlreadyDecided
        );
        let p = pending(PendingStatus::Consumed, 0);
        assert_eq!(
            decide_deny(&p, OWNER, OWNER, now()),
            DenyOutcome::AlreadyDecided
        );
    }

    #[test]
    fn deny_after_lockout_already_decided() {
        // Five wrong codes marked the request Failed; a late Deny tap
        // must not flip it to Denied.
        let p = pending(PendingStatus::Failed, 5);
        assert_eq!(
            decide_deny(&p, OWNER, OWNER, now()),
            DenyOutcome::AlreadyDecided
        );
    }

    #[test]
    fn deny_denied_or_failed_after_expiry_already_decided() {
        let later = now() + Duration::minutes(6);
        for status in [PendingStatus::Denied, PendingStatus::Failed] {
            let p = pending(status, 0);
            assert_eq!(
                decide_deny(&p, OWNER, OWNER, later),
                DenyOutcome::AlreadyDecided,
                "{status:?}"
            );
        }
    }

    #[test]
    fn deny_consumed_after_expiry_already_decided() {
        // Approved a while ago: "already used" is the truthful answer.
        let p = pending(PendingStatus::Consumed, 0);
        let later = now() + Duration::minutes(6);
        assert_eq!(
            decide_deny(&p, OWNER, OWNER, later),
            DenyOutcome::AlreadyDecided
        );
    }

    #[test]
    fn pending_view_debug_hides_code_hash() {
        let p = pending(PendingStatus::Pending, 0);
        let shown = format!("{p:?}");
        assert!(!shown.contains(&p.code_hash), "{shown}");
        assert!(shown.contains("attempts: 0"), "{shown}");
    }

    #[test]
    fn deny_expired() {
        let p = pending(PendingStatus::Pending, 0);
        let later = now() + Duration::minutes(6);
        assert_eq!(decide_deny(&p, OWNER, OWNER, later), DenyOutcome::Expired);
    }

    // Authorization code

    #[test]
    fn code_use_ok_issues() {
        assert_eq!(use_code(&code(false)), CodeUse::Issue);
    }

    #[test]
    fn code_use_missing_resource_ok() {
        let got = decide_code_use(&code(false), CLIENT, REDIRECT, None, VERIFIER, now());
        assert_eq!(got, CodeUse::Issue);
    }

    #[test]
    fn code_use_replay_detected() {
        assert_eq!(use_code(&code(true)), CodeUse::Replay);
        // Replay wins over every other problem, so a thief's attempt
        // still revokes the grant.
        let got = decide_code_use(&code(true), "thief", REDIRECT, None, "x", now());
        assert_eq!(got, CodeUse::Replay);
    }

    #[test]
    fn code_use_expired_invalid_grant() {
        let later = now() + Duration::seconds(60);
        let got = decide_code_use(
            &code(false),
            CLIENT,
            REDIRECT,
            Some(RESOURCE),
            VERIFIER,
            later,
        );
        assert_eq!(got, INVALID_GRANT);
    }

    #[test]
    fn code_use_wrong_client() {
        let got = decide_code_use(&code(false), "other", REDIRECT, None, VERIFIER, now());
        assert_eq!(got, INVALID_GRANT);
    }

    #[test]
    fn code_use_wrong_redirect() {
        let got = decide_code_use(
            &code(false),
            CLIENT,
            "https://claude.com/api/mcp/auth_callback",
            None,
            VERIFIER,
            now(),
        );
        assert_eq!(got, INVALID_GRANT);
    }

    #[test]
    fn code_use_wrong_resource() {
        let got = decide_code_use(
            &code(false),
            CLIENT,
            REDIRECT,
            Some("https://x.net/other"),
            VERIFIER,
            now(),
        );
        assert_eq!(got, INVALID_GRANT);
    }

    #[test]
    fn code_use_bad_verifier() {
        let bad = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXX";
        let got = decide_code_use(&code(false), CLIENT, REDIRECT, None, bad, now());
        assert_eq!(got, INVALID_GRANT);
    }

    // Refresh token

    #[test]
    fn refresh_ok_rotates() {
        assert_eq!(
            decide_refresh(&refresh(false, false), CLIENT, now()),
            RefreshUse::Rotate
        );
    }

    #[test]
    fn refresh_used_is_reuse() {
        assert_eq!(
            decide_refresh(&refresh(true, false), CLIENT, now()),
            RefreshUse::Reuse
        );
    }

    #[test]
    fn refresh_revoked_grant_invalid_grant() {
        assert_eq!(
            decide_refresh(&refresh(false, true), CLIENT, now()),
            RefreshUse::Reject(OAuthError::InvalidGrant)
        );
    }

    #[test]
    fn refresh_expired_invalid_grant() {
        let later = now() + Duration::days(30);
        assert_eq!(
            decide_refresh(&refresh(false, false), CLIENT, later),
            RefreshUse::Reject(OAuthError::InvalidGrant)
        );
    }

    #[test]
    fn refresh_other_client_invalid_grant() {
        assert_eq!(
            decide_refresh(&refresh(false, false), "other", now()),
            RefreshUse::Reject(OAuthError::InvalidGrant)
        );
    }

    #[test]
    fn refresh_used_from_other_client_is_reuse() {
        // A used token is evidence of theft whoever presents it.
        assert_eq!(
            decide_refresh(&refresh(true, false), "other", now()),
            RefreshUse::Reuse
        );
    }
}
