//! Settings the host builds (reading-list: from environment variables).

use chrono::Duration;
use url::Url;

/// Claude's connector callbacks; the default redirect allow-list.
pub const DEFAULT_REDIRECTS: &[&str] = &[
    "https://claude.ai/api/mcp/auth_callback",
    "https://claude.com/api/mcp/auth_callback",
];

/// How long each kind of grant artifact stays valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetimes {
    pub access: Duration,
    pub refresh: Duration,
    pub pending: Duration,
    pub code: Duration,
}

impl Default for Lifetimes {
    fn default() -> Self {
        Self {
            access: Duration::hours(1),
            refresh: Duration::days(30),
            pending: Duration::minutes(5),
            code: Duration::seconds(60),
        }
    }
}

/// Throttles and attempt limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Live (unexpired, undecided) approval requests at once.
    pub max_pending: u32,
    /// Telegram prompts in any 10-minute window.
    pub prompts_per_10min: u32,
    /// Dynamic client registrations in any hour.
    pub registrations_per_hour: u32,
    /// Wrong one-time codes before a request fails.
    pub code_attempts: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pending: 3,
            prompts_per_10min: 10,
            registrations_per_hour: 10,
            code_attempts: 5,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("the public URL must use https")]
    NotHttps,
    #[error("the public URL must not have a path")]
    HasPath,
    #[error("the public URL must not have a query or fragment")]
    HasQuery,
    #[error("the public URL must not contain a user name or password")]
    HasUserinfo,
    #[error("the resource path must start with '/' and have no query or fragment")]
    BadResourcePath,
}

/// Everything the authorization server needs to know about its host.
#[derive(Debug, Clone)]
pub struct OAuthConfig {
    issuer: String,
    /// Path of the protected MCP endpoint, `/mcp` by default.
    resource_path: String,
    /// Exact redirect URIs a client may use.
    pub allowed_redirects: Vec<String>,
    /// Shown on the code-entry page and in the Telegram prompt.
    pub app_name: String,
    pub lifetimes: Lifetimes,
    pub limits: Limits,
}

impl OAuthConfig {
    /// Validates the public base URL and fills in the spec defaults.
    pub fn new(issuer: Url, app_name: &str) -> Result<Self, ConfigError> {
        if issuer.scheme() != "https" {
            return Err(ConfigError::NotHttps);
        }
        if !issuer.username().is_empty() || issuer.password().is_some() {
            return Err(ConfigError::HasUserinfo);
        }
        if issuer.query().is_some() || issuer.fragment().is_some() {
            return Err(ConfigError::HasQuery);
        }
        // `Url` always serializes a bare host with a trailing `/`.
        if issuer.path() != "/" {
            return Err(ConfigError::HasPath);
        }
        Ok(Self {
            issuer: issuer.as_str().trim_end_matches('/').to_owned(),
            resource_path: "/mcp".to_owned(),
            allowed_redirects: DEFAULT_REDIRECTS.iter().map(|s| s.to_string()).collect(),
            app_name: app_name.to_owned(),
            lifetimes: Lifetimes::default(),
            limits: Limits::default(),
        })
    }

    /// Issuer identifier: the base URL without a trailing slash.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Use another path for the protected endpoint than `/mcp`.
    pub fn with_resource_path(mut self, path: &str) -> Result<Self, ConfigError> {
        if !path.starts_with('/') || path.contains(['?', '#']) {
            return Err(ConfigError::BadResourcePath);
        }
        self.resource_path = path.to_owned();
        Ok(self)
    }

    pub fn resource_path(&self) -> &str {
        &self.resource_path
    }

    /// The protected resource (RFC 8707 / RFC 9728), e.g. `https://x.net/mcp`.
    pub fn resource(&self) -> String {
        format!("{}{}", self.issuer, self.resource_path)
    }

    /// Hosts of the allowed redirects: the only hosts whose client
    /// metadata documents may be fetched.
    pub fn redirect_hosts(&self) -> Vec<String> {
        let mut hosts: Vec<String> = self
            .allowed_redirects
            .iter()
            .filter_map(|r| Url::parse(r).ok()?.host_str().map(str::to_owned))
            .collect();
        // `dedup` drops only adjacent repeats; sort first.
        hosts.sort();
        hosts.dedup();
        hosts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn config_rejects_http() {
        let err = OAuthConfig::new(url("http://x.net"), "app").unwrap_err();
        assert!(matches!(err, ConfigError::NotHttps));
    }

    #[test]
    fn config_rejects_path() {
        let err = OAuthConfig::new(url("https://x.net/base"), "app").unwrap_err();
        assert!(matches!(err, ConfigError::HasPath));
    }

    #[test]
    fn config_rejects_query() {
        let err = OAuthConfig::new(url("https://x.net/?a=1"), "app").unwrap_err();
        assert!(matches!(err, ConfigError::HasQuery));
    }

    #[test]
    fn config_strips_trailing_slash() {
        let cfg = OAuthConfig::new(url("https://x.net/"), "app").unwrap();
        assert_eq!(cfg.issuer(), "https://x.net");
        assert_eq!(cfg.resource(), "https://x.net/mcp");
    }

    #[test]
    fn config_defaults_match_spec() {
        let cfg = OAuthConfig::new(url("https://x.net"), "app").unwrap();
        assert_eq!(cfg.lifetimes.access, Duration::hours(1));
        assert_eq!(cfg.lifetimes.refresh, Duration::days(30));
        assert_eq!(cfg.lifetimes.pending, Duration::minutes(5));
        assert_eq!(cfg.lifetimes.code, Duration::seconds(60));
        assert_eq!(cfg.limits.max_pending, 3);
        assert_eq!(cfg.limits.prompts_per_10min, 10);
        assert_eq!(cfg.limits.registrations_per_hour, 10);
        assert_eq!(cfg.limits.code_attempts, 5);
        assert_eq!(
            cfg.allowed_redirects,
            [
                "https://claude.ai/api/mcp/auth_callback",
                "https://claude.com/api/mcp/auth_callback"
            ]
        );
    }

    #[test]
    fn config_rejects_userinfo() {
        let err = OAuthConfig::new(url("https://user:pw@x.net"), "app").unwrap_err();
        assert!(matches!(err, ConfigError::HasUserinfo));
    }

    #[test]
    fn resource_path_needs_leading_slash() {
        let cfg = OAuthConfig::new(url("https://x.net"), "app").unwrap();
        let err = cfg.clone().with_resource_path("api/mcp").unwrap_err();
        assert!(matches!(err, ConfigError::BadResourcePath));
        let cfg = cfg.with_resource_path("/api/mcp").unwrap();
        assert_eq!(cfg.resource_path(), "/api/mcp");
        assert_eq!(cfg.resource(), "https://x.net/api/mcp");
    }

    #[test]
    fn resource_path_rejects_fragment_and_query() {
        let cfg = OAuthConfig::new(url("https://x.net"), "app").unwrap();
        for bad in ["/mcp#section", "/mcp?x=1"] {
            let err = cfg.clone().with_resource_path(bad).unwrap_err();
            assert!(matches!(err, ConfigError::BadResourcePath), "{bad}");
        }
        let cfg = cfg.with_resource_path("/a%23b").unwrap();
        assert_eq!(cfg.resource(), "https://x.net/a%23b");
    }

    #[test]
    fn redirect_hosts_dedup_non_adjacent() {
        let mut cfg = OAuthConfig::new(url("https://x.net"), "app").unwrap();
        cfg.allowed_redirects = vec![
            "https://claude.ai/a".into(),
            "https://claude.com/b".into(),
            "https://claude.ai/c".into(),
        ];
        assert_eq!(cfg.redirect_hosts(), ["claude.ai", "claude.com"]);
    }

    #[test]
    fn redirect_hosts_from_allow_list() {
        let cfg = OAuthConfig::new(url("https://x.net"), "app").unwrap();
        assert_eq!(cfg.redirect_hosts(), ["claude.ai", "claude.com"]);
    }
}
