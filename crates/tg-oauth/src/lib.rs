//! Single-user OAuth 2.1 authorization server for MCP servers, where the
//! owner approves each new client by typing a one-time code that a
//! Telegram bot sends them.
//!
//! The crate knows nothing about the host application: storage, the
//! Telegram side and client-metadata fetching are traits the host
//! implements (or takes from the `sqlite` / `teloxide` features).

#[cfg(test)]
mod tests {
    #[test]
    fn crate_builds() {}
}
