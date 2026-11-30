//! [`OAuthStore`] on SQLite with sqlx's compile-time checked queries.

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use sqlx::SqlitePool;

use super::{
    Client, ClientKind, GrantInfo, GrantSummary, NewCode, NewGrant, NewPending, OAuthStore,
    Pending, R, StoreError, StoredRefresh, TakenCode,
};
use crate::Lifetimes;
use crate::decide::{CodeView, PendingStatus, PendingView, RefreshView};

/// How long expired approval requests are kept, so the purge never races
/// the task that removes their code from the Telegram chat.
const PENDING_GRACE: Duration = Duration::hours(1);

#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Wrap a pool that [`SqliteStore::migrate`] has already run on.
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Apply the crate's migrations. They share `_sqlx_migrations` with
    /// the host's own, so each migrator must ignore the other's rows.
    pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::migrate::MigrateError> {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.set_ignore_missing(true);
        migrator.run(pool).await
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError::Backend(Box::new(e))
    }
}

fn backend(e: impl std::error::Error + Send + Sync + 'static) -> StoreError {
    StoreError::Backend(Box::new(e))
}

const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// The UTC text format of the migrations, to whole seconds.
fn ts(t: DateTime<Utc>) -> String {
    t.format(TS_FORMAT).to_string()
}

fn parse_ts(s: &str) -> R<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(s, TS_FORMAT)
        .map(|n| n.and_utc())
        .map_err(backend)
}

fn status_from_db(s: &str) -> R<PendingStatus> {
    Ok(match s {
        "pending" => PendingStatus::Pending,
        "denied" => PendingStatus::Denied,
        "failed" => PendingStatus::Failed,
        "consumed" => PendingStatus::Consumed,
        other => return Err(StoreError::Backend(format!("bad status {other:?}").into())),
    })
}

fn kind_to_db(k: ClientKind) -> &'static str {
    match k {
        ClientKind::Cimd => "cimd",
        ClientKind::Dcr => "dcr",
    }
}

fn kind_from_db(s: &str) -> R<ClientKind> {
    match s {
        "cimd" => Ok(ClientKind::Cimd),
        "dcr" => Ok(ClientKind::Dcr),
        other => Err(StoreError::Backend(format!("bad kind {other:?}").into())),
    }
}

fn pending_view(
    status: &str,
    code_hash: String,
    attempts: i64,
    expires_at: &str,
) -> R<PendingView> {
    Ok(PendingView {
        status: status_from_db(status)?,
        code_hash,
        attempts: u32::try_from(attempts).map_err(backend)?,
        expires_at: parse_ts(expires_at)?,
    })
}

impl OAuthStore for SqliteStore {
    async fn put_client(&self, c: &Client, now: DateTime<Utc>) -> R<()> {
        let kind = kind_to_db(c.kind);
        let uris = serde_json::to_string(&c.redirect_uris).map_err(backend)?;
        let now = ts(now);
        sqlx::query!(
            "INSERT INTO oauth_client (id, kind, name, redirect_uris, created_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                 name = excluded.name, redirect_uris = excluded.redirect_uris",
            c.id,
            kind,
            c.name,
            uris,
            now
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_client(&self, id: &str) -> R<Option<Client>> {
        let Some(row) = sqlx::query!(
            "SELECT id, kind, name, redirect_uris FROM oauth_client WHERE id = ?",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Client {
            id: row.id,
            kind: kind_from_db(&row.kind)?,
            name: row.name,
            redirect_uris: serde_json::from_str(&row.redirect_uris).map_err(backend)?,
        }))
    }

    async fn create_pending(&self, p: &NewPending) -> R<()> {
        let created = ts(p.created_at);
        let expires = ts(p.expires_at);
        sqlx::query!(
            "INSERT INTO oauth_pending (id, client_id, redirect_uri, state, challenge,
                 resource, requester_ip, code_hash, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            p.id,
            p.client_id,
            p.redirect_uri,
            p.state,
            p.challenge,
            p.resource,
            p.requester_ip,
            p.code_hash,
            created,
            expires
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_pending(&self, id: &str) -> R<Option<Pending>> {
        let Some(row) = sqlx::query!(
            "SELECT id, client_id, redirect_uri, state, challenge, resource, requester_ip,
                    code_hash, attempts, status, message_ref, expires_at
             FROM oauth_pending WHERE id = ?",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Pending {
            view: pending_view(&row.status, row.code_hash, row.attempts, &row.expires_at)?,
            id: row.id,
            client_id: row.client_id,
            redirect_uri: row.redirect_uri,
            state: row.state,
            challenge: row.challenge,
            resource: row.resource,
            requester_ip: row.requester_ip,
            message_ref: row.message_ref,
        }))
    }

    async fn set_message_ref(&self, id: &str, message_ref: i64) -> R<()> {
        sqlx::query!(
            "UPDATE oauth_pending SET message_ref = ? WHERE id = ?",
            message_ref,
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn count_live_pending(&self, now: DateTime<Utc>) -> R<u32> {
        let now = ts(now);
        let n = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM oauth_pending WHERE status = 'pending' AND expires_at > ?",
            now
        )
        .fetch_one(&self.pool)
        .await?;
        u32::try_from(n).map_err(backend)
    }

    async fn record_failed_attempt(&self, id: &str, max_attempts: u32) -> R<Option<PendingView>> {
        // One statement, so two concurrent wrong codes cannot both read
        // the same count. Every SET expression sees the old row, hence
        // `attempts + 1` in the CASE.
        let Some(row) = sqlx::query!(
            "UPDATE oauth_pending
            SET attempts = attempts + 1,
            status = CASE
                WHEN attempts + 1 >= ? THEN 'failed'
                ELSE status
            END
            WHERE id = ? AND status = 'pending'
            RETURNING status, code_hash, attempts, expires_at",
            max_attempts,
            id
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        pending_view(
            row.status.as_str(),
            row.code_hash,
            row.attempts,
            row.expires_at.as_str(),
        )
        .map(Some)
    }

    async fn set_denied(&self, id: &str) -> R<bool> {
        let done = sqlx::query!(
            "UPDATE oauth_pending SET status = 'denied' WHERE id = ? AND status = 'pending'",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn finish_pending(&self, id: &str, grant: &NewGrant, code: &NewCode) -> R<()> {
        let approved = ts(grant.approved_at);
        let expires = ts(code.expires_at);
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query!(
            "UPDATE oauth_pending SET status = 'consumed' WHERE id = ? AND status = 'pending'",
            id
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() != 1 {
            // Dropping `tx` rolls back.
            return Err(StoreError::Conflict);
        }
        sqlx::query!(
            "INSERT INTO oauth_grant (id, client_id, approved_at) VALUES (?, ?, ?)",
            grant.id,
            grant.client_id,
            approved
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO oauth_code (hash, grant_id, client_id, redirect_uri, challenge,
                 resource, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            code.hash,
            grant.id,
            grant.client_id,
            code.redirect_uri,
            code.challenge,
            code.resource,
            expires
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn expired_unclosed_pending(&self, now: DateTime<Utc>) -> R<Vec<(String, i64)>> {
        let now = ts(now);
        let rows = sqlx::query!(
            r#"SELECT id, message_ref AS "message_ref!" FROM oauth_pending
               WHERE status = 'pending' AND expires_at <= ? AND prompt_closed = 0
                 AND message_ref IS NOT NULL"#,
            now
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| (r.id, r.message_ref)).collect())
    }

    async fn close_prompt(&self, id: &str) -> R<()> {
        sqlx::query!(
            "UPDATE oauth_pending SET prompt_closed = 1 WHERE id = ?",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn take_code(&self, hash: &str) -> R<Option<TakenCode>> {
        // One statement: two concurrent exchanges both increment, and
        // exactly one of them sees `uses = 1`.
        let Some(row) = sqlx::query!(
            r#"UPDATE oauth_code SET uses = uses + 1 WHERE hash = ?
               RETURNING grant_id AS "grant_id!", client_id AS "client_id!",
                   redirect_uri AS "redirect_uri!", challenge AS "challenge!",
                   resource AS "resource!", expires_at AS "expires_at!", uses AS "uses!""#,
            hash
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(TakenCode {
            grant_id: row.grant_id,
            view: CodeView {
                used: row.uses > 1,
                expires_at: parse_ts(&row.expires_at)?,
                client_id: row.client_id,
                redirect_uri: row.redirect_uri,
                resource: row.resource,
                challenge: row.challenge,
            },
        }))
    }

    async fn issue_tokens(
        &self,
        grant_id: &str,
        access_hash: &str,
        refresh_hash: &str,
        now: DateTime<Utc>,
        lifetimes: &Lifetimes,
    ) -> R<()> {
        let mut tx = self.pool.begin().await?;
        insert_pair(&mut tx, grant_id, access_hash, refresh_hash, now, lifetimes).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn access_grant(&self, hash: &str, now: DateTime<Utc>) -> R<Option<GrantInfo>> {
        let now = ts(now);
        let row = sqlx::query!(
            "SELECT g.id, g.client_id FROM oauth_token t
             JOIN oauth_grant g ON g.id = t.grant_id
             WHERE t.hash = ? AND t.kind = 'access' AND t.expires_at > ?
               AND g.revoked_at IS NULL",
            hash,
            now
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| GrantInfo {
            grant_id: r.id,
            client_id: r.client_id,
        }))
    }

    async fn get_refresh(&self, hash: &str) -> R<Option<StoredRefresh>> {
        let Some(row) = sqlx::query!(
            r#"SELECT t.grant_id, t.expires_at, t.used, g.client_id,
                      g.revoked_at IS NOT NULL AS "revoked!: bool"
               FROM oauth_token t JOIN oauth_grant g ON g.id = t.grant_id
               WHERE t.hash = ? AND t.kind = 'refresh'"#,
            hash
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(StoredRefresh {
            grant_id: row.grant_id,
            view: RefreshView {
                used: row.used != 0,
                expires_at: parse_ts(&row.expires_at)?,
                client_id: row.client_id,
                grant_revoked: row.revoked,
            },
        }))
    }

    async fn rotate_refresh(
        &self,
        old_refresh_hash: &str,
        grant_id: &str,
        access_hash: &str,
        refresh_hash: &str,
        now: DateTime<Utc>,
        lifetimes: &Lifetimes,
    ) -> R<()> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query!(
            "UPDATE oauth_token SET used = 1
             WHERE hash = ? AND kind = 'refresh' AND used = 0",
            old_refresh_hash
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() != 1 {
            return Err(StoreError::Conflict);
        }
        insert_pair(&mut tx, grant_id, access_hash, refresh_hash, now, lifetimes).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn revoke_grant(&self, grant_id: &str, now: DateTime<Utc>) -> R<()> {
        let now = ts(now);
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "UPDATE oauth_grant SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
            now,
            grant_id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM oauth_token WHERE grant_id = ?", grant_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query!("DELETE FROM oauth_code WHERE grant_id = ?", grant_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn touch_grant(&self, grant_id: &str, now: DateTime<Utc>) -> R<bool> {
        let cutoff = ts(now - Duration::minutes(1));
        let now = ts(now);
        let done = sqlx::query!(
            "UPDATE oauth_grant SET last_used_at = ?
             WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)",
            now,
            grant_id,
            cutoff
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn list_grants(&self) -> R<Vec<GrantSummary>> {
        let rows = sqlx::query!(
            "SELECT g.id, c.name, g.approved_at, g.last_used_at FROM oauth_grant g
             JOIN oauth_client c ON c.id = g.client_id
             WHERE g.revoked_at IS NULL
             ORDER BY g.approved_at DESC"
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(GrantSummary {
                    id: r.id,
                    client_name: r.name,
                    approved_at: parse_ts(&r.approved_at)?,
                    last_used_at: r.last_used_at.as_deref().map(parse_ts).transpose()?,
                })
            })
            .collect()
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> R<u64> {
        let pending_cutoff = ts(now - PENDING_GRACE);
        let now = ts(now);
        let mut tx = self.pool.begin().await?;
        let mut n = 0;
        n += sqlx::query!("DELETE FROM oauth_token WHERE expires_at <= ?", now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        n += sqlx::query!("DELETE FROM oauth_code WHERE expires_at <= ?", now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        n += sqlx::query!(
            "DELETE FROM oauth_pending WHERE expires_at <= ?",
            pending_cutoff
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        // A grant with nothing left to redeem is dead: revoked, or its
        // refresh token and code both expired.
        n += sqlx::query!(
            "DELETE FROM oauth_grant WHERE revoked_at IS NOT NULL
                OR (NOT EXISTS (SELECT 1 FROM oauth_token t WHERE t.grant_id = oauth_grant.id)
                    AND NOT EXISTS (SELECT 1 FROM oauth_code c WHERE c.grant_id = oauth_grant.id))"
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n)
    }
}

async fn insert_pair(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    grant_id: &str,
    access_hash: &str,
    refresh_hash: &str,
    now: DateTime<Utc>,
    lifetimes: &Lifetimes,
) -> R<()> {
    let access_exp = ts(now + lifetimes.access);
    let refresh_exp = ts(now + lifetimes.refresh);
    sqlx::query!(
        "INSERT INTO oauth_token (hash, grant_id, kind, expires_at)
         VALUES (?, ?, 'access', ?), (?, ?, 'refresh', ?)",
        access_hash,
        grant_id,
        access_exp,
        refresh_hash,
        grant_id,
        refresh_exp
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
