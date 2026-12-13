//! The admin API's error type and the JSON body it is sent as.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// An admin API error. `Display` is what the client is told; an internal
/// error's cause is its [`source`](std::error::Error::source) and goes to
/// the log only.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AdminError {
    /// The admin API is disabled, or the path does not exist.
    #[error("{0}")]
    NotFound(String),
    /// No valid credential. `code` tells the UI what to do next:
    /// `unauthorized` (refresh, then retry) or `session_expired` (log in).
    #[error("invalid or missing admin credentials")]
    Unauthorized(&'static str),
    #[error("{0}")]
    Forbidden(String),
    /// The change conflicts with current state, e.g. deleting a group
    /// that API keys still use.
    #[error("{0}")]
    Conflict(String),
    /// A refresh lost a race with another tab of the same browser, which
    /// already rotated the token. The browser now holds the new cookies,
    /// so the client should simply retry its request.
    #[error("the session was refreshed concurrently; retry the request")]
    RefreshConflict,
    #[error("{0}")]
    BadRequest(String),
    #[error("this redemption code is invalid, expired, or unavailable")]
    InvalidRedeemCode,
    #[error("this top-up package has changed or is unavailable")]
    TopUpPackageChanged,
    /// Another site this one called (a supplier) failed or refused.
    #[error("{0}")]
    BadGateway(String),
    /// Too many sign-in attempts; try again in this many seconds.
    #[error("too many attempts; try again in {0} seconds")]
    RateLimited(u64),
    #[error("internal error")]
    Internal(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl AdminError {
    /// Wraps an unexpected failure. Accepts any error, including
    /// `anyhow::Error`.
    pub(crate) fn internal(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Internal(e.into())
    }
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        let message = self.to_string();
        let (status, code) = match &self {
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Unauthorized(code) => (StatusCode::UNAUTHORIZED, *code),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::RefreshConflict => (StatusCode::CONFLICT, "refresh_conflict"),
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::InvalidRedeemCode => (StatusCode::BAD_REQUEST, "invalid_redeem_code"),
            Self::TopUpPackageChanged => (StatusCode::CONFLICT, "top_up_package_changed"),
            Self::BadGateway(_) => (StatusCode::BAD_GATEWAY, "bad_gateway"),
            Self::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            Self::Internal(_) => {
                // Details stay in the log.
                tracing::error!(error = %crate::error::Chain(&self), "admin API failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        let body = ErrorBody {
            error: ErrorDetail { code, message },
        };
        let mut res = (status, Json(body)).into_response();
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Self::RateLimited(secs) = self {
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        res
    }
}

impl From<super::login::Limited> for AdminError {
    fn from(l: super::login::Limited) -> Self {
        Self::RateLimited(l.0)
    }
}

pub(super) const UNAUTHORIZED: AdminError = AdminError::Unauthorized("unauthorized");
/// A personal access token that is unknown, expired or whose owner can no
/// longer sign in. Not `unauthorized`: refreshing a session cannot help.
pub(super) const BAD_TOKEN: AdminError = AdminError::Unauthorized("bad_token");
pub(super) const SESSION_EXPIRED: AdminError = AdminError::Unauthorized("session_expired");

/// Body of every admin API error response.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ErrorDetail {
    /// Machine-readable reason, e.g. `unauthorized`.
    code: &'static str,
    message: String,
}

/// A store error as the admin API reports it: missing and invalid input
/// are the client's to fix, anything else is internal.
pub(crate) fn store_error(e: fastllm_store::StoreError) -> AdminError {
    use fastllm_store::StoreError;
    match e {
        StoreError::NotFound(m) => AdminError::NotFound(format!("{m} not found")),
        StoreError::Invalid(m) => AdminError::BadRequest(m),
        StoreError::InvalidRedeemCode => AdminError::InvalidRedeemCode,
        StoreError::TopUpPackageChanged => AdminError::TopUpPackageChanged,
        other => AdminError::internal(other),
    }
}
