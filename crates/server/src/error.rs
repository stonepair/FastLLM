//! Gateway-generated errors, rendered in the client's own protocol so its
//! SDK can parse them. Errors returned by the upstream are not wrapped:
//! they are forwarded with their original status and body.
//!
//! What the client sees is deliberately generic for anything that happens
//! between the gateway and an upstream: the underlying error can name the
//! upstream's address (an internal host, a path that identifies a tenant,
//! another gateway in a chain), so it goes to the log only. Upstream
//! failures are typed ([`UpstreamError`]) so retry logic can tell a refused
//! connection from a timeout from a malformed body.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_protocol::relay::Protocol;
use serde_json::json;

/// What went wrong talking to an upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpstreamFailure {
    /// No connection: refused, DNS, TLS, or the connect timeout. Nothing
    /// reached the upstream, so trying elsewhere is always safe.
    Connect,
    /// Connected, but no response headers before the deadline.
    Timeout,
    /// The response started but its body could not be read.
    Read,
    /// The upstream answered with something that is not valid for its
    /// protocol.
    InvalidResponse,
    /// The gateway could not authenticate the request: an OAuth token
    /// could not be had, or a key cannot be used the way it is set up.
    /// Nothing reached the upstream.
    Auth,
    /// The upstream is set up in a way the provider cannot serve (a base
    /// URL without the region it needs, a protocol it does not speak).
    /// Nothing was sent.
    Config,
    /// Any other transport error.
    Other,
}

impl UpstreamFailure {
    /// Classifies a transport error. `reqwest` folds DNS and TLS failures
    /// into connect errors.
    pub(crate) fn of(e: &reqwest::Error) -> Self {
        if e.is_connect() {
            Self::Connect
        } else if e.is_timeout() {
            Self::Timeout
        } else if e.is_body() || e.is_decode() {
            Self::Read
        } else {
            Self::Other
        }
    }

    /// Safe to retry on another key or upstream: the request did not get a
    /// response the client could have seen.
    pub(crate) fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::Connect | Self::Timeout | Self::Auth | Self::Config
        )
    }

    fn client_message(self) -> &'static str {
        match self {
            Self::Connect => "could not connect to the upstream",
            Self::Timeout => "the upstream did not respond in time",
            Self::Read => "the upstream response was interrupted",
            Self::InvalidResponse => "the upstream returned an invalid response",
            Self::Auth => "could not authenticate with the upstream",
            Self::Config => "the upstream is misconfigured",
            Self::Other => "the upstream request failed",
        }
    }
}

/// A failed exchange with an upstream: its kind, and the underlying error
/// for the log.
/// `Display` is this layer only; the cause is in [`source`], as the
/// standard error conventions ask, so `Chain` prints each part once.
///
/// [`source`]: std::error::Error::source
#[derive(Debug, thiserror::Error)]
#[error("{}", .kind.client_message())]
pub(crate) struct UpstreamError {
    pub(crate) kind: UpstreamFailure,
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl UpstreamError {
    pub(crate) fn new(
        kind: UpstreamFailure,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self {
            kind,
            source: source.into(),
        }
    }

    /// From a transport error, classified by [`UpstreamFailure::of`].
    pub(crate) fn transport(e: reqwest::Error) -> Self {
        Self::new(UpstreamFailure::of(&e), e)
    }
}

impl From<reqwest::Error> for UpstreamError {
    fn from(e: reqwest::Error) -> Self {
        Self::transport(e)
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum RelayError {
    #[error("invalid or missing API key")]
    Unauthorized,
    #[error("{0}")]
    BadRequest(String),
    #[error("this idempotency key already reached upstream dispatch")]
    DuplicateRequest,
    #[error("{0}")]
    NotFound(String),
    #[error("model `{0}` is not served by this gateway")]
    ModelNotFound(String),
    /// The model is configured, but the upstreams that would serve it no
    /// longer list it (see `fastllm_core::listing`).
    #[error(
        "model `{0}` is no longer listed by its upstream; ask the gateway's administrator to remove or keep it"
    )]
    ModelDelisted(String),
    /// Connecting to or reading from the upstream failed.
    #[error(transparent)]
    Upstream(#[from] UpstreamError),
    /// The request has passed through too many gateways: most likely two
    /// of them forward to each other.
    #[error(
        "request passed through {0} fastllm gateways; check for upstreams that \
         forward back to an earlier gateway"
    )]
    LoopDetected(u32),
    /// The caller may not be billed for this request: out of balance,
    /// over an API key or account limit, disabled, or the model has no price.
    #[error("{0}")]
    PaymentRequired(#[from] crate::billing::Refusal),
    /// A per-minute request or token limit of the caller's API key or
    /// account is reached.
    #[error(transparent)]
    RateLimited(fastllm_core::limits::Refused),
    /// Every upstream that could serve the request is at its concurrency
    /// limit.
    #[error("all upstreams for this model are busy; retry shortly")]
    Busy,
    #[error("service temporarily unavailable; retry shortly")]
    DatabaseBusy(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// A bug or an unexpected state in the gateway itself.
    #[error("internal error")]
    Internal(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl RelayError {
    pub(crate) fn internal(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        let source = e.into();
        let mut error: Option<&(dyn std::error::Error + 'static)> = Some(source.as_ref());
        while let Some(current) = error {
            if current
                .downcast_ref::<fastllm_store::StoreError>()
                .is_some_and(|error| {
                    matches!(error, fastllm_store::StoreError::RequestLogCapacity)
                        || error.is_pool_unavailable()
                })
            {
                return Self::DatabaseBusy(source);
            }
            error = current.source();
        }
        Self::Internal(source)
    }

    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::DuplicateRequest => StatusCode::CONFLICT,
            Self::NotFound(_) | Self::ModelNotFound(_) | Self::ModelDelisted(_) => {
                StatusCode::NOT_FOUND
            }
            Self::Upstream(e) if e.kind == UpstreamFailure::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
            Self::LoopDetected(_) => StatusCode::LOOP_DETECTED,
            Self::Busy | Self::DatabaseBusy(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::PaymentRequired(_) => StatusCode::PAYMENT_REQUIRED,
            Self::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// What the client is told: never the underlying cause of an upstream
    /// or internal failure.
    fn client_message(&self) -> String {
        match self {
            Self::Upstream(e) => e.kind.client_message().to_owned(),
            Self::Internal(_) => "internal error".to_owned(),
            other => other.to_string(),
        }
    }

    /// Renders the error in `protocol`'s error envelope.
    pub(crate) fn into_response_for(self, protocol: Protocol) -> Response {
        let status = self.status();
        match &self {
            // A bug: always worth seeing.
            Self::Internal(_) => tracing::error!(error = %Chain(&self), "relay failed"),
            // Debug level: an unreachable upstream fails every request, and
            // a WARN per request would flood the log. Aggregate failure
            // metrics belong in the metrics layer.
            Self::Upstream(_) | Self::LoopDetected(_) | Self::DatabaseBusy(_) => {
                tracing::debug!(status = status.as_u16(), error = %Chain(&self), "relay failed");
            }
            _ => {}
        }
        let message = self.client_message();
        let retry_after = match &self {
            Self::RateLimited(r) => Some(r.retry_after),
            _ => None,
        };
        let body = match protocol {
            Protocol::OpenAiChat
            | Protocol::OpenAiResponses
            | Protocol::OpenAiEmbeddings
            | Protocol::Rerank => {
                let kind = match self {
                    Self::Unauthorized => "authentication_error",
                    Self::BadRequest(_)
                    | Self::DuplicateRequest
                    | Self::NotFound(_)
                    | Self::ModelNotFound(_)
                    | Self::ModelDelisted(_) => "invalid_request_error",
                    Self::PaymentRequired(_) => "insufficient_quota",
                    Self::RateLimited(_) => "rate_limit_error",
                    Self::Upstream(_)
                    | Self::LoopDetected(_)
                    | Self::Busy
                    | Self::DatabaseBusy(_)
                    | Self::Internal(_) => "server_error",
                };
                json!({ "error": { "message": message, "type": kind, "param": null, "code": null } })
            }
            Protocol::Anthropic => {
                let kind = match self {
                    Self::Unauthorized => "authentication_error",
                    Self::BadRequest(_) | Self::DuplicateRequest => "invalid_request_error",
                    Self::NotFound(_) | Self::ModelNotFound(_) | Self::ModelDelisted(_) => {
                        "not_found_error"
                    }
                    Self::Busy | Self::DatabaseBusy(_) => "overloaded_error",
                    Self::PaymentRequired(_) => "billing_error",
                    Self::RateLimited(_) => "rate_limit_error",
                    Self::Upstream(_) | Self::LoopDetected(_) | Self::Internal(_) => "api_error",
                };
                json!({ "type": "error", "error": { "type": kind, "message": message } })
            }
            Protocol::Gemini => {
                let code = match self {
                    Self::Unauthorized => "UNAUTHENTICATED",
                    Self::BadRequest(_) => "INVALID_ARGUMENT",
                    Self::DuplicateRequest => "ALREADY_EXISTS",
                    Self::PaymentRequired(_) => "PERMISSION_DENIED",
                    Self::RateLimited(_) => "RESOURCE_EXHAUSTED",
                    Self::NotFound(_) | Self::ModelNotFound(_) | Self::ModelDelisted(_) => {
                        "NOT_FOUND"
                    }
                    Self::Upstream(e) if e.kind == UpstreamFailure::Timeout => "DEADLINE_EXCEEDED",
                    Self::Upstream(_) | Self::Busy | Self::DatabaseBusy(_) => "UNAVAILABLE",
                    Self::LoopDetected(_) | Self::Internal(_) => "INTERNAL",
                };
                json!({ "error": { "code": status.as_u16(), "message": message, "status": code } })
            }
        };
        let mut response = (status, Json(body)).into_response();
        if let Some(secs) = retry_after {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, secs.into());
        }
        response
    }
}

/// Displays an error and every source below it: `a: b: c`.
pub(crate) struct Chain<'a>(pub(crate) &'a (dyn std::error::Error + 'static));

impl std::fmt::Display for Chain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)?;
        let mut cur = self.0.source();
        while let Some(e) = cur {
            write!(f, ": {e}")?;
            cur = e.source();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("connect to http://10.0.0.7:9/secret failed")]
    struct Leaky;

    async fn body(e: RelayError, p: Protocol) -> (u16, String) {
        let r = e.into_response_for(p);
        let status = r.status().as_u16();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 16)
            .await
            .unwrap_or_default();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn upstream_details_stay_out_of_responses() {
        for p in Protocol::ALL {
            let e = RelayError::from(UpstreamError::new(UpstreamFailure::Connect, Leaky));
            let (status, text) = body(e, p).await;
            assert_eq!(status, 502);
            assert!(!text.contains("10.0.0.7"), "{text}");
            assert!(text.contains("could not connect to the upstream"), "{text}");

            let (status, text) = body(
                RelayError::from(UpstreamError::new(UpstreamFailure::Timeout, Leaky)),
                p,
            )
            .await;
            assert_eq!(status, 504);
            assert!(!text.contains("secret"), "{text}");

            let (status, text) = body(RelayError::internal(Leaky), p).await;
            assert_eq!(status, 500);
            assert!(!text.contains("secret"), "{text}");
            assert!(text.contains("internal error"), "{text}");
        }
    }

    #[tokio::test]
    async fn database_deadline_returns_service_unavailable_through_error_context() {
        for protocol in Protocol::ALL {
            let err = anyhow::Error::new(fastllm_store::StoreError::RevisionQueryTimedOut)
                .context("refreshing runtime configuration");
            let err = RelayError::internal(err);
            assert!(
                Chain(&err)
                    .to_string()
                    .contains("database revision query timed out")
            );
            let (status, text) = body(err, protocol).await;
            assert_eq!(status, 503);
            assert!(
                text.contains("service temporarily unavailable; retry shortly"),
                "{text}"
            );
            assert!(!text.contains("database"), "{text}");
            assert!(!text.contains("refreshing runtime configuration"), "{text}");
        }
    }

    #[test]
    fn the_log_gets_the_whole_chain() {
        let e = RelayError::from(UpstreamError::new(UpstreamFailure::Connect, Leaky));
        assert_eq!(
            Chain(&e).to_string(),
            "could not connect to the upstream: connect to http://10.0.0.7:9/secret failed"
        );
        let e = RelayError::internal(Leaky);
        assert_eq!(
            Chain(&e).to_string(),
            "internal error: connect to http://10.0.0.7:9/secret failed"
        );
    }

    #[test]
    fn only_requests_that_got_no_response_are_retryable() {
        assert!(UpstreamFailure::Connect.is_retryable());
        assert!(UpstreamFailure::Timeout.is_retryable());
        assert!(!UpstreamFailure::Read.is_retryable());
        assert!(!UpstreamFailure::InvalidResponse.is_retryable());
    }
}
