//! The retry loop: try the plan's attempts in order, after each one either
//! answering the client or moving on, and cooling down keys that failed.
//!
//! The policy itself is in [`fastllm_core::schedule`]; this module runs
//! the loop that applies it.

use std::time::{Duration, Instant};

use axum::response::Response;

use super::log::{RouteReason, RouteTrace};
use crate::error::{Chain, RelayError, UpstreamError, UpstreamFailure};
use crate::relay::{Incoming, Prepared, RequestLog, SendError, prepare, respond, send};
use crate::shared_routing::{RoutingOutcome, Slot, lost};
use crate::state::{AppState, Attempt, Plan, Upstream};
use fastllm_core::health::Penalty;
use fastllm_core::schedule::{BodySays, of_status, with_body};

/// Most upstream tries per request, the first included.
const MAX_ATTEMPTS: usize = 4;
/// No new attempt starts once the request has spent this long. Bounds a
/// request that would otherwise walk many slow upstreams.
const BUDGET: Duration = Duration::from_secs(60);
/// Longest wait for a slot on a session's bound upstream when it is at its
/// concurrency limit, before the request is scheduled elsewhere.
const STICKY_WAIT: Duration = Duration::from_secs(10);
/// Wait before retrying the same upstream (another upstream with the same
/// base URL: another key of that account); doubles each time.
const BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

/// Tries the plan's attempts in order until one is answered.
///
/// Only failures that left the client with nothing are retried: once a
/// response is returned (even a streamed one that later breaks), it is the
/// answer. Moving to another upstream is immediate; another upstream to the
/// same upstream (same base URL, another key) waits a short, growing
/// backoff so a struggling upstream is not hammered. The last retryable failure is what the client gets when the
/// plan or the budget runs out: an upstream response is forwarded as it
/// was, a transport error becomes the gateway's own error.
pub(crate) async fn run(
    st: &AppState,
    plan: Plan,
    req: &Incoming<'_>,
    started: Instant,
) -> Result<Response, RelayError> {
    let first_wire = plan.attempts()[0].wire;
    let sticky = plan.sticky();
    let mut last: Option<Last> = None;
    // The request as encoded for the previous attempt.
    let mut prepared: Option<(std::sync::Arc<Upstream>, Prepared)> = None;
    let mut backoff = BACKOFF;
    let mut tries = 0u32;
    let mut busy = false;
    let mut trace = RouteTrace::default();
    let mut skipped = None;
    // Time spent waiting rather than working: on earlier attempts'
    // upstreams, in backoff, for a session upstream's slot. Taken from the
    // time to the last send, it leaves the gateway's own overhead.
    let mut waited = Duration::ZERO;
    let mut in_flight: Option<Instant> = None;
    let mut overhead = Duration::ZERO;

    let planned = plan.attempts().len();
    for (n, attempt) in plan.into_iter().enumerate() {
        if let Some(sent) = in_flight.take() {
            waited += sent.elapsed();
        }
        if tries as usize >= MAX_ATTEMPTS || (tries > 0 && started.elapsed() >= BUDGET) {
            break;
        }
        // The plan put the best key first: if even that one is cooling,
        // every key is, and trying the soonest to recover beats failing.
        // Later keys are skipped, without counting as a try or waiting,
        // while cooling (another request may have cooled them since the
        // plan was made) or while another request holds the single probe
        // a recovered key allows.
        let key_id = attempt.key_id();
        let bound = n == 0 && sticky;
        if !st.claim_upstream_key(key_id, n == 0).await? {
            trace.record(
                req,
                &attempt,
                RouteReason::KeyUnavailable,
                None,
                None,
                bound,
            );
            skipped = Some(attempt);
            continue;
        }
        // An upstream at its concurrency limit is passed over like a cooling
        // one. If it is the last option, the client is told the upstream
        // is busy rather than queued behind other requests. The session's
        // bound upstream is the exception: it is waited for, briefly.
        let (id, limit) = (attempt.upstream.id, attempt.upstream.max_concurrency);
        let slot = if let Some(deadline) = req.claude_review_deadline {
            // Dropping the main stream releases a shared slot asynchronously.
            // Wait in the existing bounded queue without changing reviewer.
            acquire_waiting(
                st,
                id,
                limit,
                deadline.saturating_duration_since(tokio::time::Instant::now()),
            )
            .await?
        } else if bound {
            let since = Instant::now();
            let slot = acquire_waiting(st, id, limit, STICKY_WAIT).await?;
            waited += since.elapsed();
            slot
        } else {
            st.acquire_upstream(id, limit).await?
        };
        let Some(slot) = slot else {
            busy = true;
            trace.record(req, &attempt, RouteReason::Busy, None, None, bound);
            skipped = Some(attempt);
            continue;
        };
        let same_upstream = prepared
            .as_ref()
            .is_some_and(|(ch, _)| ch.base_url == attempt.upstream.base_url);
        if same_upstream {
            let pause = backoff.min(BUDGET.saturating_sub(started.elapsed()));
            tokio::time::sleep(pause).await;
            waited += pause;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        } else {
            backoff = BACKOFF;
        }
        // Each upstream has its own models, mapping and settings, so the
        // request is encoded for it.
        prepared = Some((attempt.upstream.clone(), prepare(req, &attempt)?));
        tries += 1;
        let Some((_, prep)) = prepared.as_ref() else {
            continue;
        };
        let sent = Instant::now();
        overhead = sent.duration_since(started).saturating_sub(waited);
        in_flight = Some(sent);
        let sent_result = tokio::select! {
            biased;
            () = lost(slot.lease()) => return Err(RelayError::internal("upstream concurrency lease lost")),
            result = send(req, &attempt, prep, tries, started) => result,
        };
        match sent_result {
            Ok(resp) => {
                // A stream that fails before any content is retried like a
                // failure to connect, while there is somewhere else to go:
                // nothing has reached the client yet.
                let resp = if resp.status().is_success()
                    && crate::relay::is_sse(resp.headers())
                    && n + 1 < planned
                    && (tries as usize) < MAX_ATTEMPTS
                {
                    let opened = tokio::select! {
                        biased;
                        () = lost(slot.lease()) => return Err(RelayError::internal("upstream concurrency lease lost")),
                        result = crate::relay::stream_gate::open(resp, attempt.wire, attempt.upstream.first_byte_timeout) => result,
                    };
                    match opened {
                        Ok(resp) => resp,
                        Err(why) => {
                            use crate::relay::stream_gate::NotStarted;
                            let reason = match &why {
                                NotStarted::Error(_) => RouteReason::StreamError,
                                NotStarted::Broken => RouteReason::StreamClosed,
                                NotStarted::Timeout => RouteReason::StreamTimeout,
                            };
                            trace.record(req, &attempt, reason, Some(200), Some(sent), bound);
                            tracing::debug!(upstream = %attempt.upstream.name, key = key_id, why = ?why, "stream failed before any content; trying elsewhere");
                            cool(st, &attempt, &req.model, Penalty::Transient, 200).await;
                            last = Some(match why {
                                // Keep the upstream's own error event as the
                                // answer of last resort.
                                crate::relay::stream_gate::NotStarted::Error(body) => {
                                    Last::Response(attempt, stream_error(body), tries, slot)
                                }
                                crate::relay::stream_gate::NotStarted::Broken => Last::Failed(
                                    UpstreamError::new(
                                        UpstreamFailure::Read,
                                        "the upstream stream broke off before any content",
                                    ),
                                    attempt,
                                ),
                                crate::relay::stream_gate::NotStarted::Timeout => Last::Failed(
                                    UpstreamError::new(
                                        UpstreamFailure::Timeout,
                                        "the upstream sent no content in time",
                                    ),
                                    attempt,
                                ),
                            });
                            continue;
                        }
                    }
                } else {
                    resp
                };
                // Keys of an upstream do not always serve the same models:
                // "no such model" from one key is tried on the others.
                let Peeked { resp, says } = tokio::select! {
                    biased;
                    () = lost(slot.lease()) => return Err(RelayError::internal("upstream concurrency lease lost")),
                    result = peek(resp) => result,
                };
                if says == BodySays::LacksModel {
                    trace.record(
                        req,
                        &attempt,
                        RouteReason::MissingModel,
                        Some(resp.status().as_u16()),
                        Some(sent),
                        bound,
                    );
                    st.record_upstream(&attempt, &req.model, RoutingOutcome::Lacks)
                        .await;
                    tracing::debug!(upstream = %attempt.upstream.name, key = key_id, model = %req.model, "key does not serve this model; trying another");
                    last = Some(Last::Response(attempt, resp, tries, slot));
                    continue;
                }
                let headers = resp.headers();
                let verdict = with_body(
                    of_status(resp.status().as_u16(), |n| headers.get(n)?.to_str().ok()),
                    says,
                );
                let reason = if says == BodySays::OutOfCredit {
                    RouteReason::OutOfCredit
                } else if verdict.retry {
                    RouteReason::RetryStatus
                } else {
                    RouteReason::Response
                };
                trace.record(
                    req,
                    &attempt,
                    reason,
                    Some(resp.status().as_u16()),
                    Some(sent),
                    bound,
                );
                if says == BodySays::OutOfCredit {
                    tracing::warn!(upstream = %attempt.upstream.name, key = key_id, status = resp.status().as_u16(), "upstream account is out of credit; passing the key over until it is topped up");
                }
                if let Some(p) = verdict.penalty {
                    cool(st, &attempt, &req.model, p, resp.status().as_u16()).await;
                } else {
                    let outcome = if resp.status().is_success() {
                        RoutingOutcome::Success
                    } else {
                        RoutingOutcome::Reachable
                    };
                    st.record_upstream(&attempt, &req.model, outcome).await;
                }
                // A request-level error (bad request, not found) says
                // nothing about the upstream's health.
                if verdict.retry {
                    last = Some(Last::Response(attempt, resp, tries, slot));
                    continue;
                }
                // The key that answered serves the session from now on.
                if resp.status().is_success()
                    && let Some(session) = &req.session
                {
                    st.bind(session.clone(), attempt.upstream.id, key_id).await;
                }
                let log = RequestLog::new(req, &attempt, tries, started)
                    .overhead(overhead)
                    .route(trace);
                let prep = match prepared.take() {
                    Some((_, p)) => p,
                    None => prepare(req, &attempt)?,
                };
                return respond(req, &attempt, prep, resp, log, Some(slot)).await;
            }
            Err(SendError::Dispatch(error)) => return Err(error),
            Err(SendError::Upstream(e)) => {
                trace.record(req, &attempt, e.kind.into(), None, Some(sent), bound);
                let verdict = crate::relay::upstream_auth::verdict_of(&e);
                if let Some(p) = verdict.penalty {
                    cool(st, &attempt, &req.model, p, 0).await;
                }
                tracing::debug!(upstream = %attempt.upstream.name, key = key_id, error = %Chain(&e), "upstream attempt failed");
                if verdict.retry {
                    last = Some(Last::Failed(e, attempt));
                    continue;
                }
                let err = RelayError::from(e);
                RequestLog::new(req, &attempt, tries, started)
                    .overhead(overhead)
                    .route(trace)
                    .failed(req, err.status().as_u16())
                    .await;
                return Err(err);
            }
        }
    }

    match last {
        // Forward the upstream's own last answer: it is the most specific
        // explanation the client can get (a 429 with its Retry-After, ...).
        Some(Last::Response(attempt, resp, tries, slot)) => {
            let prep = prepare(req, &attempt)?;
            let log = RequestLog::new(req, &attempt, tries, started)
                .overhead(overhead)
                .route(trace);
            respond(req, &attempt, prep, resp, log, Some(slot)).await
        }
        Some(Last::Failed(e, attempt)) => {
            let err = RelayError::from(e);
            RequestLog::new(req, &attempt, tries, started)
                .overhead(overhead)
                .route(trace)
                .failed(req, err.status().as_u16())
                .await;
            Err(err)
        }
        None => {
            let error = if busy {
                RelayError::Busy
            } else {
                RelayError::from(UpstreamError::new(
                    UpstreamFailure::Other,
                    format!(
                        "no upstream attempt could be made for {}",
                        first_wire.as_str()
                    ),
                ))
            };
            if let Some(attempt) = skipped {
                RequestLog::new(req, &attempt, 0, started)
                    .route(trace)
                    .failed(req, error.status().as_u16())
                    .await;
            }
            Err(error)
        }
    }
}

/// A stream that was only an error event, as a response to forward.
fn stream_error(body: bytes::Bytes) -> reqwest::Response {
    let mut r = axum::http::Response::new(body);
    r.headers_mut().insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("text/event-stream"),
    );
    reqwest::Response::from(r)
}

/// Most of an error body read to tell a missing model from other errors.
/// Error bodies are small; one that is not has nothing to say about it.
const ERROR_BODY_LIMIT: usize = 16 * 1024;

/// An error response, its body read if what it says matters (the
/// response is rebuilt from the buffered body, so it can still be
/// forwarded if no other key answers).
struct Peeked {
    resp: reqwest::Response,
    says: BodySays,
}

/// Reads a 400, 403 or 404 answer to see whether it says the key cannot
/// use the model ([`fastllm_core::schedule::lacks_model`]). Any other
/// response is returned untouched, without reading its body.
/// Reads an error body whose words decide what to do: a missing model,
/// or an account out of credit (see `fastllm_core::schedule::body_says`).
async fn peek(resp: reqwest::Response) -> Peeked {
    let status = resp.status();
    if !matches!(status.as_u16(), 400 | 403 | 404 | 429)
        || resp
            .content_length()
            .is_some_and(|n| n > ERROR_BODY_LIMIT as u64)
    {
        return Peeked {
            resp,
            says: BodySays::Nothing,
        };
    }
    let headers = resp.headers().clone();
    let version = resp.version();
    let body = match resp.bytes().await {
        Ok(b) => b,
        // The body broke off: nothing to forward or read either way.
        Err(_) => bytes::Bytes::new(),
    };
    let says = fastllm_core::schedule::body_says(
        status.as_u16(),
        &String::from_utf8_lossy(&body[..body.len().min(ERROR_BODY_LIMIT)]),
    );
    let mut rebuilt = axum::http::Response::new(body);
    *rebuilt.status_mut() = status;
    *rebuilt.version_mut() = version;
    *rebuilt.headers_mut() = headers;
    Peeked {
        resp: reqwest::Response::from(rebuilt),
        says,
    }
}

enum Last {
    /// The response, the tries so far, and the upstream slot it holds (a
    /// retryable response is kept until a better one comes, so its slot
    /// is too).
    Response(Attempt, reqwest::Response, u32, Slot),
    /// A transport failure, and the attempt it happened on.
    Failed(UpstreamError, Attempt),
}

async fn cool(st: &AppState, attempt: &Attempt, model: &str, penalty: Penalty, status: u16) {
    st.record_upstream(attempt, model, RoutingOutcome::Failure(penalty))
        .await;
    if penalty == Penalty::Rejected {
        tracing::warn!(
            upstream = %attempt.upstream.name,
            key = attempt.key_id(),
            status,
            "upstream rejected the key; check its credit and validity"
        );
    }
}

/// Takes a concurrency slot on upstream `id`, waiting up to `wait` for one
/// to free. For a session's bound upstream: moving elsewhere costs its
/// cached prompt, so a short wait is cheaper (sub2api waits for a sticky
/// account the same way).
async fn acquire_waiting(
    st: &AppState,
    id: i64,
    limit: Option<u32>,
    wait: Duration,
) -> Result<Option<Slot>, RelayError> {
    tokio::time::timeout(wait, async {
        if let Some(slot) = st.acquire_upstream(id, limit).await? {
            return Ok(Some(slot));
        }
        let _waiter = if let Some(shared) = st.shared_routing() {
            match shared.claim_waiter(id, wait).await {
                Ok(Some(waiter)) => Some(waiter),
                Ok(None) => return Ok(None),
                Err(error) => {
                    tracing::debug!(%error, upstream = id, "upstream wait queue unavailable");
                    return Ok(None);
                }
            }
        } else {
            None
        };
        let mut pause = Duration::from_millis(10);
        loop {
            tokio::time::sleep(pause).await;
            if let Some(slot) = st.acquire_upstream(id, limit).await? {
                return Ok(Some(slot));
            }
            pause = (pause * 2).min(Duration::from_millis(200));
        }
    })
    .await
    .unwrap_or(Ok(None))
}
