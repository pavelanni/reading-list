//! Persistence behind one trait, so a host can bring its own database.
//! The `sqlite` feature provides [`SqliteStore`].
//!
//! Every method that the design calls "atomic" is one SQL statement or
//! one transaction in the implementation; the decisions in
//! [`crate::decide`] run on the snapshots these methods return.

use std::future::Future;

use chrono::{DateTime, Utc};

use crate::Lifetimes;
use crate::decide::{CodeView, PendingView, RefreshView};

#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteStore;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A guarded write found the row already changed (consumed, used).
    #[error("row already changed by another request")]
    Conflict,
    #[error("storage backend: {0}")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    /// Client ID Metadata Document: the client ID is an HTTPS URL.
    Cimd,
    /// Dynamic Client Registration (RFC 7591).
    Dcr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub kind: ClientKind,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

/// What `/authorize` stores before sending the Telegram prompt.
#[derive(Debug, Clone)]
pub struct NewPending {
    pub id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub state: Option<String>,
    pub challenge: String,
    pub resource: String,
    pub requester_ip: Option<String>,
    pub code_hash: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// A stored approval request.
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub state: Option<String>,
    pub challenge: String,
    pub resource: String,
    pub requester_ip: Option<String>,
    pub message_ref: Option<i64>,
    /// The part the decisions read.
    pub view: PendingView,
}

#[derive(Debug, Clone)]
pub struct NewGrant {
    pub id: String,
    pub client_id: String,
    pub approved_at: DateTime<Utc>,
}

/// An authorization code to issue with a new grant. Client and grant
/// come from the grant it is created with.
#[derive(Debug, Clone)]
pub struct NewCode {
    pub hash: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub resource: String,
    pub expires_at: DateTime<Utc>,
}

/// A code row after `take_code` marked it used.
#[derive(Debug, Clone)]
pub struct TakenCode {
    pub grant_id: String,
    /// `view.used` is the state *before* this call: `true` means replay.
    pub view: CodeView,
}

#[derive(Debug, Clone)]
pub struct StoredRefresh {
    pub grant_id: String,
    pub view: RefreshView,
}

/// The grant behind a valid access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantInfo {
    pub grant_id: String,
    pub client_id: String,
}

/// One row of the `/clients` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSummary {
    pub id: String,
    pub client_name: String,
    pub approved_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

type R<T> = Result<T, StoreError>;

/// All persistence the flow needs. Methods return `impl Future + Send`
/// (like reading-list's `Notifier`) so axum handlers stay `Send`.
pub trait OAuthStore: Clone + Send + Sync + 'static {
    // Clients
    fn put_client(&self, c: &Client, now: DateTime<Utc>) -> impl Future<Output = R<()>> + Send;
    fn get_client(&self, id: &str) -> impl Future<Output = R<Option<Client>>> + Send;

    // Pending approvals
    fn create_pending(&self, p: &NewPending) -> impl Future<Output = R<()>> + Send;
    fn get_pending(&self, id: &str) -> impl Future<Output = R<Option<Pending>>> + Send;
    fn set_message_ref(&self, id: &str, message_ref: i64) -> impl Future<Output = R<()>> + Send;
    /// Requests still `pending` and not expired at `now`.
    fn count_live_pending(&self, now: DateTime<Utc>) -> impl Future<Output = R<u32>> + Send;
    /// Count one wrong code, atomically; the row becomes `failed` when
    /// `attempts` reaches `max_attempts`. Only a `pending` row changes.
    /// Returns the row after the update, or `None` if no pending row
    /// with that id exists.
    fn record_failed_attempt(
        &self,
        id: &str,
        max_attempts: u32,
    ) -> impl Future<Output = R<Option<PendingView>>> + Send;
    /// `pending` → `denied`. `false` if the row was no longer pending.
    fn set_denied(&self, id: &str) -> impl Future<Output = R<bool>> + Send;
    /// In one transaction: `pending` → `consumed`, insert the grant and
    /// its authorization code. `Conflict` if the row was not pending.
    fn finish_pending(
        &self,
        id: &str,
        grant: &NewGrant,
        code: &NewCode,
    ) -> impl Future<Output = R<()>> + Send;
    /// Expired requests whose Telegram prompt still shows the code.
    fn expired_unclosed_pending(
        &self,
        now: DateTime<Utc>,
    ) -> impl Future<Output = R<Vec<(String, i64)>>> + Send;
    /// The prompt was edited; never report this row again.
    fn close_prompt(&self, id: &str) -> impl Future<Output = R<()>> + Send;

    // Authorization codes
    /// Mark the code used and return it as it was before.
    fn take_code(&self, hash: &str) -> impl Future<Output = R<Option<TakenCode>>> + Send;

    // Tokens and grants
    fn issue_tokens(
        &self,
        grant_id: &str,
        access_hash: &str,
        refresh_hash: &str,
        now: DateTime<Utc>,
        lifetimes: &Lifetimes,
    ) -> impl Future<Output = R<()>> + Send;
    /// The live grant behind an unexpired access token.
    fn access_grant(
        &self,
        hash: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = R<Option<GrantInfo>>> + Send;
    fn get_refresh(&self, hash: &str) -> impl Future<Output = R<Option<StoredRefresh>>> + Send;
    /// In one transaction: mark `old_refresh_hash` used and issue a new
    /// pair on `grant_id`. `Conflict` if the old token was already used
    /// (two refreshes raced; treat as reuse).
    fn rotate_refresh(
        &self,
        old_refresh_hash: &str,
        grant_id: &str,
        access_hash: &str,
        refresh_hash: &str,
        now: DateTime<Utc>,
        lifetimes: &Lifetimes,
    ) -> impl Future<Output = R<()>> + Send;
    /// Set `revoked_at` and delete the grant's codes and tokens.
    fn revoke_grant(
        &self,
        grant_id: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = R<()>> + Send;
    /// Update `last_used_at`, at most once a minute. `true` if written.
    fn touch_grant(
        &self,
        grant_id: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = R<bool>> + Send;
    /// Unrevoked grants, newest first.
    fn list_grants(&self) -> impl Future<Output = R<Vec<GrantSummary>>> + Send;
    /// Delete expired rows. Returns how many were deleted.
    fn purge_expired(&self, now: DateTime<Utc>) -> impl Future<Output = R<u64>> + Send;
}
