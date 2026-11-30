-- tg-oauth schema. The timestamp version cannot collide with a host
-- app's own 0001_… migrations in the shared _sqlx_migrations table.
-- Timestamps are UTC text ('YYYY-MM-DD HH:MM:SS'), written by the crate
-- from an injected clock, so they compare correctly as strings.
-- Secrets (one-time codes, authorization codes, tokens) are stored only
-- as SHA-256 hex.

CREATE TABLE oauth_client (
    id            TEXT PRIMARY KEY NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('cimd', 'dcr')),
    name          TEXT NOT NULL,
    redirect_uris TEXT NOT NULL, -- JSON array of strings
    created_at    TEXT NOT NULL
);

CREATE TABLE oauth_pending (
    id            TEXT PRIMARY KEY NOT NULL,
    client_id     TEXT NOT NULL REFERENCES oauth_client (id) ON DELETE CASCADE,
    redirect_uri  TEXT NOT NULL,
    state         TEXT,
    challenge     TEXT NOT NULL,
    resource      TEXT NOT NULL,
    requester_ip  TEXT,
    code_hash     TEXT NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0,
    status        TEXT NOT NULL DEFAULT 'pending'
                  CHECK (status IN ('pending', 'denied', 'failed', 'consumed')),
    message_ref   INTEGER, -- the Telegram message carrying the code
    prompt_closed INTEGER NOT NULL DEFAULT 0, -- code removed from the chat
    created_at    TEXT NOT NULL,
    expires_at    TEXT NOT NULL
);

CREATE TABLE oauth_grant (
    id           TEXT PRIMARY KEY NOT NULL,
    client_id    TEXT NOT NULL REFERENCES oauth_client (id) ON DELETE CASCADE,
    approved_at  TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at   TEXT
);

CREATE TABLE oauth_code (
    hash         TEXT PRIMARY KEY NOT NULL,
    grant_id     TEXT NOT NULL REFERENCES oauth_grant (id) ON DELETE CASCADE,
    client_id    TEXT NOT NULL,
    redirect_uri TEXT NOT NULL,
    challenge    TEXT NOT NULL,
    resource     TEXT NOT NULL,
    expires_at   TEXT NOT NULL,
    uses         INTEGER NOT NULL DEFAULT 0 -- > 1 means replayed
);

CREATE TABLE oauth_token (
    hash       TEXT PRIMARY KEY NOT NULL,
    grant_id   TEXT NOT NULL REFERENCES oauth_grant (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('access', 'refresh')),
    expires_at TEXT NOT NULL,
    used       INTEGER NOT NULL DEFAULT 0 -- refresh tokens only
);

CREATE INDEX oauth_token_grant_id ON oauth_token (grant_id);
CREATE INDEX oauth_code_grant_id ON oauth_code (grant_id);
