//! `SqliteStore` against real SQLite: in-memory unless a test needs a
//! file.

use std::str::FromStr;

use chrono::{DateTime, Duration, TimeZone, Utc};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tg_oauth::decide::PendingStatus;
use tg_oauth::store::{
    Client, ClientKind, NewCode, NewGrant, NewPending, OAuthStore, SqliteStore, StoreError,
};
use tg_oauth::{Lifetimes, hash_secret};

const CLIENT: &str = "https://claude.ai/oauth/mcp-oauth-client-metadata";
const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 28, 12, 0, 0).unwrap()
}

async fn memory_pool() -> SqlitePool {
    // `:memory:` is per connection: keep exactly one, forever.
    SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(SqliteConnectOptions::from_str("sqlite::memory:").unwrap())
        .await
        .unwrap()
}

async fn store() -> SqliteStore {
    let pool = memory_pool().await;
    SqliteStore::migrate(&pool).await.unwrap();
    let s = SqliteStore::new(pool);
    s.put_client(&client(), now()).await.unwrap();
    s
}

fn client() -> Client {
    Client {
        id: CLIENT.into(),
        kind: ClientKind::Cimd,
        name: "Claude".into(),
        redirect_uris: vec![REDIRECT.into()],
    }
}

fn new_pending(id: &str) -> NewPending {
    NewPending {
        id: id.into(),
        client_id: CLIENT.into(),
        redirect_uri: REDIRECT.into(),
        state: Some("xyz".into()),
        challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
        resource: "https://rl.example/mcp".into(),
        requester_ip: Some("203.0.113.7".into()),
        code_hash: hash_secret("482019"),
        created_at: now(),
        expires_at: now() + Duration::minutes(5),
    }
}

fn grant(id: &str) -> NewGrant {
    NewGrant {
        id: id.into(),
        client_id: CLIENT.into(),
        approved_at: now(),
    }
}

fn code(hash: &str) -> NewCode {
    NewCode {
        hash: hash.into(),
        redirect_uri: REDIRECT.into(),
        challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
        resource: "https://rl.example/mcp".into(),
        expires_at: now() + Duration::seconds(60),
    }
}

/// A grant with an access/refresh pair `a1`/`r1`.
async fn store_with_tokens() -> SqliteStore {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    s.finish_pending("p1", &grant("g1"), &code("c1"))
        .await
        .unwrap();
    s.issue_tokens("g1", "a1", "r1", now(), &Lifetimes::default())
        .await
        .unwrap();
    s
}

#[tokio::test]
async fn client_roundtrip() {
    let s = store().await;
    assert_eq!(s.get_client(CLIENT).await.unwrap(), Some(client()));
    assert_eq!(s.get_client("nope").await.unwrap(), None);
}

#[tokio::test]
async fn pending_roundtrip_and_count() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    s.set_message_ref("p1", 42).await.unwrap();
    let p = s.get_pending("p1").await.unwrap().unwrap();
    assert_eq!(p.view.status, PendingStatus::Pending);
    assert_eq!(p.view.attempts, 0);
    assert_eq!(p.view.expires_at, now() + Duration::minutes(5));
    assert_eq!(p.message_ref, Some(42));
    assert_eq!(p.state.as_deref(), Some("xyz"));
    assert_eq!(s.count_live_pending(now()).await.unwrap(), 1);
    let later = now() + Duration::minutes(5);
    assert_eq!(s.count_live_pending(later).await.unwrap(), 0);
}

#[tokio::test]
async fn pending_attempts_lock_at_max() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    for n in 1..=4 {
        let v = s.record_failed_attempt("p1", 5).await.unwrap().unwrap();
        assert_eq!((v.attempts, v.status), (n, PendingStatus::Pending));
    }
    let v = s.record_failed_attempt("p1", 5).await.unwrap().unwrap();
    assert_eq!((v.attempts, v.status), (5, PendingStatus::Failed));
    // A failed row no longer changes.
    assert!(s.record_failed_attempt("p1", 5).await.unwrap().is_none());
    assert!(
        s.record_failed_attempt("unknown", 5)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn deny_only_while_pending() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    assert!(s.set_denied("p1").await.unwrap());
    assert!(!s.set_denied("p1").await.unwrap());
    let p = s.get_pending("p1").await.unwrap().unwrap();
    assert_eq!(p.view.status, PendingStatus::Denied);
}

#[tokio::test]
async fn finish_pending_twice_conflicts() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    s.finish_pending("p1", &grant("g1"), &code("c1"))
        .await
        .unwrap();
    let again = s.finish_pending("p1", &grant("g2"), &code("c2")).await;
    assert!(matches!(again, Err(StoreError::Conflict)));
    // The failed transaction left nothing behind.
    assert!(s.take_code("c2").await.unwrap().is_none());
}

#[tokio::test]
async fn take_code_second_time_reports_used() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    s.finish_pending("p1", &grant("g1"), &code("c1"))
        .await
        .unwrap();
    let first = s.take_code("c1").await.unwrap().unwrap();
    assert!(!first.view.used);
    assert_eq!(first.grant_id, "g1");
    assert_eq!(first.view.client_id, CLIENT);
    assert!(s.take_code("c1").await.unwrap().unwrap().view.used);
}

#[tokio::test]
async fn access_token_finds_grant() {
    let s = store_with_tokens().await;
    let info = s.access_grant("a1", now()).await.unwrap().unwrap();
    assert_eq!(
        (info.grant_id.as_str(), info.client_id.as_str()),
        ("g1", CLIENT)
    );
    // A refresh token is not an access token.
    assert!(s.access_grant("r1", now()).await.unwrap().is_none());
    let later = now() + Duration::hours(1);
    assert!(s.access_grant("a1", later).await.unwrap().is_none());
}

#[tokio::test]
async fn rotate_refresh_marks_old_used() {
    let s = store_with_tokens().await;
    let lt = Lifetimes::default();
    s.rotate_refresh("r1", "g1", "a2", "r2", now(), &lt)
        .await
        .unwrap();
    assert!(s.get_refresh("r1").await.unwrap().unwrap().view.used);
    let new = s.get_refresh("r2").await.unwrap().unwrap();
    assert!(!new.view.used);
    assert_eq!(new.view.expires_at, now() + Duration::days(30));
    let again = s.rotate_refresh("r1", "g1", "a3", "r3", now(), &lt).await;
    assert!(matches!(again, Err(StoreError::Conflict)));
}

#[tokio::test]
async fn revoke_grant_kills_access_token() {
    let s = store_with_tokens().await;
    s.revoke_grant("g1", now()).await.unwrap();
    assert!(s.access_grant("a1", now()).await.unwrap().is_none());
    assert!(s.get_refresh("r1").await.unwrap().is_none());
    assert!(s.list_grants().await.unwrap().is_empty());
}

#[tokio::test]
async fn touch_grant_throttled() {
    let s = store_with_tokens().await;
    assert!(s.touch_grant("g1", now()).await.unwrap());
    let soon = now() + Duration::seconds(30);
    assert!(!s.touch_grant("g1", soon).await.unwrap());
    let later = now() + Duration::minutes(1);
    assert!(s.touch_grant("g1", later).await.unwrap());
    let g = &s.list_grants().await.unwrap()[0];
    assert_eq!(
        (g.client_name.as_str(), g.last_used_at),
        ("Claude", Some(later))
    );
}

#[tokio::test]
async fn expired_prompts_reported_once() {
    let s = store().await;
    s.create_pending(&new_pending("p1")).await.unwrap();
    s.set_message_ref("p1", 42).await.unwrap();
    assert!(s.expired_unclosed_pending(now()).await.unwrap().is_empty());
    let later = now() + Duration::minutes(5);
    let due = s.expired_unclosed_pending(later).await.unwrap();
    assert_eq!(due, vec![("p1".to_string(), 42)]);
    s.close_prompt("p1").await.unwrap();
    assert!(s.expired_unclosed_pending(later).await.unwrap().is_empty());
}

#[tokio::test]
async fn purge_removes_only_expired() {
    let s = store_with_tokens().await;
    s.create_pending(&new_pending("p2")).await.unwrap();
    // Two minutes later only the 60-second code has expired.
    let soon = now() + Duration::minutes(2);
    assert_eq!(s.purge_expired(soon).await.unwrap(), 1);
    assert!(s.access_grant("a1", soon).await.unwrap().is_some());
    assert!(s.get_pending("p2").await.unwrap().is_some());
    // After 31 days everything has expired: tokens, pending rows, grant.
    let month = now() + Duration::days(31);
    assert_eq!(s.purge_expired(month).await.unwrap(), 5);
    assert!(s.get_refresh("r1").await.unwrap().is_none());
    assert!(s.list_grants().await.unwrap().is_empty());
    // Clients stay.
    assert!(s.get_client(CLIENT).await.unwrap().is_some());
}

#[tokio::test]
async fn pending_survives_reconnect() {
    let path = std::env::temp_dir().join(format!("tg-oauth-{}.db", tg_oauth::new_id()));
    let opts = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    {
        let pool = SqlitePool::connect_with(opts.clone()).await.unwrap();
        SqliteStore::migrate(&pool).await.unwrap();
        let s = SqliteStore::new(pool.clone());
        s.put_client(&client(), now()).await.unwrap();
        s.create_pending(&new_pending("p1")).await.unwrap();
        pool.close().await;
    }
    let pool = SqlitePool::connect_with(opts).await.unwrap();
    SqliteStore::migrate(&pool).await.unwrap();
    let found = SqliteStore::new(pool.clone())
        .get_pending("p1")
        .await
        .unwrap();
    pool.close().await;
    std::fs::remove_file(&path).ok();
    assert!(found.is_some());
}

#[tokio::test]
async fn migrations_coexist() {
    let pool = memory_pool().await;
    let mut app = sqlx::migrate!("tests/fixtures/app_migrations");
    app.set_ignore_missing(true);
    // Host first, then the crate, then both again as on every restart.
    app.run(&pool).await.unwrap();
    SqliteStore::migrate(&pool).await.unwrap();
    app.run(&pool).await.unwrap();
    SqliteStore::migrate(&pool).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 2);
}
