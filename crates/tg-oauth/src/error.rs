//! Protocol errors, rendered as RFC 6749 §5.2 / RFC 7591 §3.2.2 JSON.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("invalid client")]
    InvalidClient,
    #[error("invalid grant")]
    InvalidGrant,
    #[error("unauthorized client")]
    UnauthorizedClient,
    #[error("unsupported grant type")]
    UnsupportedGrantType,
    #[error("invalid redirect URI")]
    InvalidRedirectUri,
    #[error("access denied")]
    AccessDenied,
    #[error("temporarily unavailable")]
    TemporarilyUnavailable,
    #[error("server error: {0}")]
    Server(String),
}

impl OAuthError {
    /// The `error` value from the RFCs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::InvalidGrant => "invalid_grant",
            Self::UnauthorizedClient => "unauthorized_client",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::InvalidRedirectUri => "invalid_redirect_uri",
            Self::AccessDenied => "access_denied",
            Self::TemporarilyUnavailable => "temporarily_unavailable",
            Self::Server(_) => "server_error",
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::TemporarilyUnavailable => StatusCode::TOO_MANY_REQUESTS,
            Self::Server(_) => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        if let Self::Server(detail) = &self {
            tracing::error!(%detail, "oauth server error");
        }
        // Server details stay in the log, not in the response.
        let description = match &self {
            Self::InvalidRequest(why) => why.clone(),
            Self::Server(_) => "internal error".to_owned(),
            other => other.to_string(),
        };
        let body = serde_json::json!({ "error": self.code(), "error_description": description });
        let mut resp = (self.status(), Json(body)).into_response();
        let headers = resp.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if matches!(self, Self::TemporarilyUnavailable) {
            // The throttles are 10-minute windows; a minute is a fair
            // first wait.
            headers.insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_match_rfc() {
        assert_eq!(
            OAuthError::InvalidRequest("x".into()).code(),
            "invalid_request"
        );
        assert_eq!(OAuthError::InvalidClient.code(), "invalid_client");
        assert_eq!(OAuthError::InvalidGrant.code(), "invalid_grant");
        assert_eq!(OAuthError::UnauthorizedClient.code(), "unauthorized_client");
        assert_eq!(
            OAuthError::UnsupportedGrantType.code(),
            "unsupported_grant_type"
        );
        assert_eq!(
            OAuthError::InvalidRedirectUri.code(),
            "invalid_redirect_uri"
        );
        assert_eq!(OAuthError::AccessDenied.code(), "access_denied");
        assert_eq!(
            OAuthError::TemporarilyUnavailable.code(),
            "temporarily_unavailable"
        );
        assert_eq!(OAuthError::Server("x".into()).code(), "server_error");
    }

    #[test]
    fn error_response_is_json_no_store() {
        let resp = OAuthError::InvalidGrant.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(resp.headers()["cache-control"], "no-store");
        assert_eq!(resp.headers()["content-type"], "application/json");
    }

    #[test]
    fn error_statuses() {
        // Public clients never authenticate, so there is no challenge
        // to send: 400, which RFC 6749 §5.2 allows (a 401 would need
        // WWW-Authenticate).
        assert_eq!(
            OAuthError::InvalidClient.into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            OAuthError::TemporarilyUnavailable.into_response().status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            OAuthError::Server("x".into()).into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn too_many_requests_has_retry_after() {
        let resp = OAuthError::TemporarilyUnavailable.into_response();
        assert_eq!(resp.headers()["retry-after"], "60");
    }
}
