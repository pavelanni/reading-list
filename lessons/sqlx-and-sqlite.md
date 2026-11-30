# sqlx and SQLite

## Compile-time checked queries

`sqlx::query!` connects to the database in `DATABASE_URL` *while compiling*
and asks SQLite what the query returns, so a typo in a column name is a
compile error. Without `DATABASE_URL`, the macro reads cached answers from
`.sqlx/*.json`. That cache is committed, so CI builds without a database.

After changing a query or migration, refresh the cache. The steps are in
`CLAUDE.md` under "Database and sqlx".

## Transactions: `&mut *tx` and `&mut **tx`

Queries run on anything implementing sqlx's `Executor`. A `Transaction` is
not one itself, but dereferences to a connection that is.

| You have | Write | Why |
| -------- | ----- | --- |
| `tx: Transaction` | `&mut *tx` | One deref reaches the connection |
| `tx: &mut Transaction` (in a helper) | `&mut **tx` | One deref through the reference, one to the connection |

Passing `&mut Transaction` into helpers (`append_note`, `attach_tags` in
`src/db/articles.rs`) keeps everything in `save_article` in one transaction:
all of it commits, or none.

## Feature flags

With `default-features = false`, a crate builds only the parts you list.
The `sqlite` feature compiles SQLite from source (`bundled`), so the
container needs no system library and FTS5 is always available. Check
feature names in the crate's `Cargo.toml` after a major upgrade; they
change (sqlx 0.9 made `offline` part of `macros`).

## Triggers that fire only when needed

```sql
CREATE TRIGGER article_fts_update AFTER UPDATE OF title, extracted_text ON article
```

`UPDATE OF <columns>` limits the trigger to changes in those columns. Without
it, every status change would delete and re-insert the article in the
full-text index. Seen in: `migrations/0001_init.sql`.

## Default features can hide helpers

reqwest with `default-features = false` has no `RequestBuilder::json`: the
compiler says `no method named json found`. Methods behind a feature flag
simply do not exist until you enable the feature (`features = ["json"]`).
When a documented method is "missing", check the crate's feature list first.

## `SET` sees the old row

Example: `record_failed_attempt` in `crates/tg-oauth/src/store/sqlite.rs`.

All the assignments in one `UPDATE … SET a = …, b = …` read the row as
it was **before** the statement; they don't run in order like Rust
lines. So a `CASE` next to `attempts = attempts + 1` still sees the old
count, and has to say `attempts + 1` itself. `RETURNING` gives the new
values. Put the guard ("only a pending row") in `WHERE`: the check and
the write are then one atomic statement, and a row that no longer
qualifies comes back as no row, which `fetch_optional` turns into
`None` (`fetch_one` would return `Err(RowNotFound)`).

## `TEXT PRIMARY KEY` allows NULL

Only `INTEGER PRIMARY KEY` is implicitly `NOT NULL` in SQLite (a
historical bug kept for compatibility). sqlx reads the schema and types
a `TEXT PRIMARY KEY` column as `Option<String>`. Fix the schema with
`TEXT PRIMARY KEY NOT NULL`, not the Rust code.

## Two migrators, one table

reading-list and `tg-oauth` each have a `sqlx::migrate!` directory, but
both record what they applied in the same `_sqlx_migrations` table. By
default a migrator fails when that table lists a version it doesn't
know, so each one would reject the other's rows. Two rules fix it:

- Versions that can't collide: the app uses `0001…`, the crate uses
  timestamps (`20261127000000…`).
- `migrator.set_ignore_missing(true)` on both.

The test `migrations_coexist` runs both twice, as on every restart.

## Offline cache for an optional dependency

`cargo sqlx prepare --workspace` skips `tg-oauth`, whose `sqlx` is an
optional dependency behind the `sqlite` feature, and deletes its cache
entries. Compiling the crate with `SQLX_OFFLINE_DIR=$PWD/.sqlx` makes
the macros write them.

That was only true while nothing in the workspace turned the feature
on. Once reading-list depended on `tg-oauth` with `features =
["sqlite"]`, Cargo's feature unification enabled it for the whole
build, and plain `prepare --workspace` covered both packages. Prepare
sees what a normal build compiles, not what `--all-features` would.
