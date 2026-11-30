# Cargo workspaces

## Package vs workspace

A *package* is one `Cargo.toml` with a `[package]` table: one library
and/or binaries. A *workspace* groups several packages that share one
`Cargo.lock` and one `target/` directory. This repo is both: the root
`Cargo.toml` has `[package]` (reading-list itself) and `[workspace]`
(listing `crates/tg-oauth`).

Why split out `tg-oauth`: a crate can only use what its own `Cargo.toml`
declares. It cannot `use crate::config` from reading-list, so the
compiler enforces that the OAuth code stays reusable.

## `[workspace.dependencies]`

Shared crates are declared once at the root with their version and
features; members write `axum.workspace = true`. Both packages then
compile against the same axum, so types like `axum::Router` are
compatible across the crate boundary. Two different versions would be
two different, incompatible `Router` types.

Cargo 1.100 sometimes warns about a dependency the code never uses: it
flagged `axum`, `base64` and others while `tg-oauth` was still empty.
It is not reliable, though. `serde` stayed unflagged while only
`serde_json` was in use, and a reviewer caught it. Treat the warning as
a bonus, not a check; `cargo machete` (fast, text-based) or `cargo
udeps` (exact, needs nightly) are the tools that look for real. Add a
dependency in the change that first needs it.

## `--workspace`

In a workspace with a root package, plain `cargo test` and `cargo
clippy` act on the **root package only**. Use `--workspace` (CI does), or
`-p tg-oauth` for just the crate.

The trap is a clean result. Before Task 6 the root package didn't depend
on `tg-oauth`, so plain `cargo clippy` never compiled the crate and
reported nothing. With `--workspace`, the same code showed every error.
"No warnings" can mean "nothing was checked".

Features work the same way. Code behind `#[cfg(feature = "sqlite")]` is
compiled only when something turns that feature on, so `--workspace`
alone skipped `SqliteStore`. CI therefore runs clippy and the tests with
`--workspace --all-features`.

Even after Task 6, when the root package depends on the crate, plain
`cargo clippy` checks the crate's library as a dependency but not its
tests (`--all-targets` applies to the selected packages only).

## Checking independence

`cargo tree -p tg-oauth -e normal --prefix none | grep '^reading-list '`
must print nothing: the crate may not depend on the app.
