# Security checks

Lessons from the pure decision code in `crates/tg-oauth`: `checks.rs`
and `decide.rs`.

## Compare secrets in constant time

Example: `verify_pkce`, `check_one_time_code`.

`==` on strings stops at the first byte that differs, so the response
time leaks how much of a guess was right. `subtle::ConstantTimeEq`
compares every byte:

```rust
let eq: Choice = ours.as_bytes().ct_eq(theirs.as_bytes());
bool::from(eq)
```

`Choice` is not a `bool` on purpose: it keeps the compiler from adding
a branch inside the comparison. Convert it only at the end.

## Length is public

`ct_eq` on slices of different lengths returns false right away. The
crate treats length as public. That is fine here: everyone knows a
challenge has 43 characters and the code has 6 digits. Hashing before
comparing (`hash_secret(code)` against the stored `code_hash`) fixes
the length at 64 hex bytes anyway, and it keeps the plain code out of
the database.

A wrong length must still cost an attempt. An early "too short, try
again" that skips the counter gives an attacker free guesses.

## Name the live state, not the dead ones

Example: `decide_deny`.

Listing finished states (`Denied | Consumed`) forgot `Failed`, so a
Deny tap after a lockout would have flipped the request. Only one state
can still change, so check for that one: `Pending => Denied, _ =>
AlreadyDecided`. A state added later then lands on the safe side.

## Order checks by which outcome must win

Example: `decide_code_use`, `decide_refresh`.

"Fail fast" or "happy path first" is a style question. Here the order
is part of the protocol:

1. Checks whose outcome must beat everything else come first. A used
   code is `Replay`, and a used refresh token is `Reuse`, even when the
   client ID or the verifier is also wrong. That outcome revokes the
   grant, and a thief's sloppy request is exactly when you want it.
2. Exception: a revoked grant goes before `used`, because there is
   nothing left to revoke.
3. Only after all the guards does the function return `Issue`,
   `Rotate` or `Accept`. Returning success early in an authorization
   check is how bypasses happen.
