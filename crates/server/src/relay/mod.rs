//! The request pipeline from client to upstream and back.
//!
//! When the routed upstream speaks the client's protocol, the body is never
//! fully parsed: only the routing fields are read ([`RequestView`]), at
//! most a couple of top-level fields are rewritten (model name,
//! `stream_options`), and the upstream response is streamed back byte for
//! byte while usage is extracted on the side ([`passthrough`]). Otherwise
//! the request goes through [`convert`]. [`retry`] tries the plan's
//! attempts in turn and [`log`] records the one that answers.

mod claude_approval;
mod convert;
mod log;
mod minimax_search;
mod model_name;
pub(crate) mod model_test;
mod moonshot_search;
pub(crate) mod oauth_cache;
mod passthrough;
mod retry;
mod sse;
mod stream_gate;
pub(crate) mod upstream_auth;

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use axum::response::Response;
use bytes::Bytes;
use fastllm_protocol::relay::{Protocol, RequestView};

pub(crate) use self::claude_approval::ApprovalSummary;
#[cfg(feature = "ts")]
pub(crate) use self::claude_approval::{ApprovalTool, ApprovalVerdict};
pub(crate) use self::log::RouteDecision;
pub(crate) use self::log::{Arrival, RequestLog, log_gateway_error};
#[cfg(feature = "ts")]
pub(crate) use self::log::{RouteReason, RouteStep};
use self::passthrough::{passthrough_body, passthrough_response};
use crate::error::{RelayError, UpstreamError, UpstreamFailure};
use crate::state::{AppState, Attempt};

/// `POST /v1/chat/completions`.
pub(crate) async fn openai_chat(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    relay_json(st, Protocol::OpenAiChat, &headers, body).await
}

/// `POST /v1/embeddings`.
pub(crate) async fn embeddings(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    relay_json(st, Protocol::OpenAiEmbeddings, &headers, body).await
}

/// `POST /v1/rerank`.
pub(crate) async fn rerank(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    relay_json(st, Protocol::Rerank, &headers, body).await
}

async fn relay_json(
    st: Arc<AppState>,
    protocol: Protocol,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let id = RequestId::of(headers);
    let result = relay(st, protocol, headers, body, None, &id).await;
    id.stamp(result.unwrap_or_else(|e| e.into_response_for(protocol)))
}

/// `POST /v1/responses`.
pub(crate) async fn openai_responses(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    relay_json(st, Protocol::OpenAiResponses, &headers, body).await
}

/// `POST /v1/messages`.
pub(crate) async fn anthropic(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    relay_json(st, Protocol::Anthropic, &headers, body).await
}

/// `POST /v1beta/models/{model}:{method}`.
pub(crate) async fn gemini(
    State(st): State<Arc<AppState>>,
    Path(target): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let id = RequestId::of(&headers);
    let result = match target.rsplit_once(':') {
        Some((model, method @ ("generateContent" | "streamGenerateContent"))) => {
            let path = GeminiPath {
                model: model.to_owned(),
                stream: method == "streamGenerateContent",
            };
            relay(st, Protocol::Gemini, &headers, body, Some(path), &id).await
        }
        _ => Err(RelayError::NotFound(format!(
            "unsupported Gemini method in `{target}`"
        ))),
    };
    id.stamp(result.unwrap_or_else(|e| e.into_response_for(Protocol::Gemini)))
}

/// Gemini carries the model and the streaming flag in the URL.
struct GeminiPath {
    model: String,
    stream: bool,
}

/// A request's id: the client's `x-request-id` when it sent a usable one
/// (printable ASCII, at most 128 bytes), else a new UUIDv7. Returned as
/// `x-fastllm-request-id`, sent upstream as `x-request-id`, logged with
/// the request.
#[derive(Debug, Clone)]
pub(crate) struct RequestId(Arc<str>);

/// Response header carrying the request id.
pub(crate) const REQUEST_ID_HEADER: &str = "x-fastllm-request-id";

impl RequestId {
    /// A new id, for a request the gateway makes itself.
    pub(crate) fn new() -> Self {
        Self(uuid::Uuid::now_v7().to_string().into())
    }

    fn of(headers: &HeaderMap) -> Self {
        let theirs = headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| b.is_ascii_graphic()));
        Self(match theirs {
            Some(v) => v.into(),
            None => uuid::Uuid::now_v7().to_string().into(),
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    fn stamp(&self, mut r: Response) -> Response {
        if let Ok(v) = HeaderValue::from_str(&self.0) {
            r.headers_mut().insert(REQUEST_ID_HEADER, v);
        }
        r
    }
}

/// The request's User-Agent, normalized for storage and classification.
fn client_user_agent(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::USER_AGENT)
        .map_or(&[][..], |value| value.as_bytes());
    fastllm_core::client::normalize_user_agent(raw)
}

async fn relay(
    st: Arc<AppState>,
    protocol: Protocol,
    headers: &HeaderMap,
    body: Bytes,
    gemini: Option<GeminiPath>,
    id: &RequestId,
) -> Result<Response, RelayError> {
    let started = Instant::now();
    let received_at_ms = fastllm_core::clock::unix_millis();
    let mut api_key_id = None;
    let mut model_seen: Option<String> = None;
    let logged = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let result = relay_inner(
        &st,
        protocol,
        headers,
        body,
        gemini,
        started,
        received_at_ms,
        &mut api_key_id,
        &mut model_seen,
        &logged,
        id,
    )
    .await;
    if let Err(e) = &result {
        st.metrics.refused(protocol.as_str(), e.status().as_u16());
    }
    let already = logged.load(std::sync::atomic::Ordering::Relaxed);
    // A second database checkout could delay an already timed-out request.
    if let (Err(e), false) = (&result, already)
        && !matches!(e, RelayError::DatabaseBusy(_))
    {
        log_gateway_error(
            st.request_log_writer().as_ref(),
            protocol,
            model_seen.as_deref(),
            api_key_id,
            st.ledger.payer(api_key_id),
            e.status().as_u16(),
            Arrival {
                started,
                received_at_ms,
                id,
                user_agent: client_user_agent(headers),
            },
        )
        .await;
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn relay_inner(
    st: &Arc<AppState>,
    protocol: Protocol,
    headers: &HeaderMap,
    body: Bytes,
    gemini: Option<GeminiPath>,
    started: Instant,
    received_at_ms: i64,
    api_key_id: &mut Option<i64>,
    model_seen: &mut Option<String>,
    logged: &Arc<std::sync::atomic::AtomicBool>,
    id: &RequestId,
) -> Result<Response, RelayError> {
    let caller = st.authenticate(protocol, headers).await?;
    *api_key_id = Some(caller.api_key_id());
    let hops = next_hop(headers)?;
    let idempotency_key_hash = if st.has_shared_runtime() {
        headers
            .get("idempotency-key")
            .map(|value| {
                use sha2::{Digest, Sha256};
                let key = value
                    .to_str()
                    .ok()
                    .map(str::trim)
                    .filter(|key| {
                        !key.is_empty()
                            && key.len() <= 128
                            && key.bytes().all(|byte| byte.is_ascii_graphic())
                    })
                    .ok_or_else(|| RelayError::BadRequest("invalid Idempotency-Key".into()))?;
                Ok::<_, RelayError>(hex::encode(Sha256::digest(key.as_bytes())))
            })
            .transpose()?
    } else {
        None
    };
    if let Some(hash) = &idempotency_key_hash
        && st
            .relay_billing()
            .was_dispatched(caller.api_key_id(), hash)
            .await
            .map_err(RelayError::internal)?
    {
        return Err(RelayError::DuplicateRequest);
    }

    let (asked, safeguards) = {
        let view = RequestView::parse(&body).map_err(|e| {
            RelayError::BadRequest(format!("request body is not a JSON object: {e}"))
        })?;
        let (model, stream) = match &gemini {
            Some(g) => (g.model.clone(), g.stream),
            None => (
                view.model
                    .as_deref()
                    .ok_or_else(|| RelayError::BadRequest("missing `model`".into()))?
                    .to_owned(),
                view.is_stream(),
            ),
        };
        if protocol.is_non_conversation() && stream {
            return Err(RelayError::BadRequest(
                "this endpoint does not support streaming".into(),
            ));
        }
        let (paid_tools, max_output, body_session) = if protocol.is_non_conversation() {
            (Default::default(), Some(0), None)
        } else {
            (
                view.paid_tools(),
                view.max_output().filter(|n| *n > 0),
                view.session().map(str::to_owned),
            )
        };
        let claude_metadata = protocol == Protocol::Anthropic
            && view
                .metadata
                .as_ref()
                .and_then(|m| m.user_id.as_deref())
                .is_some_and(fastllm_core::client::is_claude_code_metadata_user_id);
        (
            Asked {
                model,
                stream,
                speed_tier: view.speed_tier(protocol),
                paid_tools,
                max_output,
                body_session,
                claude_metadata,
            },
            view.safeguards,
        )
    };
    let Asked {
        model,
        stream,
        speed_tier,
        paid_tools,
        max_output,
        body_session,
        claude_metadata,
    } = asked;
    *model_seen = Some(model.clone());
    let session = fastllm_core::affinity::SessionKey::of(
        Some(caller.api_key_id()),
        &model,
        |name| headers.get(name)?.to_str().ok(),
        body_session.as_deref(),
    );
    // A model the API key's project does not allow is answered as one
    // that does not exist, as a model outside its groups is: the reply
    // says nothing of the project's settings.
    if !caller.may_use(&model) {
        return Err(RelayError::ModelNotFound(model));
    }
    let (scoped_access, policy) = if protocol == Protocol::Anthropic {
        claude_approval::scope(st, caller.access(), headers, safeguards.is_some()).await?
    } else {
        (None, None)
    };
    let access = scoped_access.as_ref().unwrap_or_else(|| caller.access());
    let (body, headers, review) = claude_approval::prepare(body, headers, policy)?;
    let plan = st
        .route(
            protocol,
            &model,
            access,
            session.as_ref(),
            paid_tools.web_search,
        )
        .await?;
    // Every request is billed, checked before anything is sent upstream.
    // An API key the billing snapshot does not know yet (made a moment
    // ago, the two snapshots reloading) is refused rather than served
    // for free.
    let payer = st
        .ledger
        .payer(Some(caller.api_key_id()))
        .ok_or(RelayError::PaymentRequired(
            crate::billing::Refusal::NoAccount,
        ))?;
    // DeepSeek's official Messages server-side search has no per-search fee.
    // Only waive the search price requirement if every possible retry is on
    // that endpoint; another provider may charge for the same model alias.
    let mut billed_tools = paid_tools;
    if protocol == Protocol::Anthropic
        && !plan.attempts().is_empty()
        && st
            .ledger
            .model_price(&model)
            .is_some_and(|p| p.web_search.is_none())
        && plan
            .attempts()
            .iter()
            .all(|a| a.wire == Protocol::Anthropic && a.upstream.deepseek_native_conversation())
    {
        billed_tools.web_search = false;
    }
    let (pricing, reservation) = st
        .reserve_billing(
            payer,
            crate::billing::Ask {
                model: &model,
                speed_tier,
                tools: billed_tools,
                body_bytes: if protocol == Protocol::Rerank {
                    0
                } else {
                    body.len()
                },
                max_output,
                groups: &crate::state::plan_billing_groups(&plan, access),
            },
        )
        .await?;
    // Last, so a request refused above does not use up the minute (as
    // sub2api orders it).
    let admission = st
        .admit(
            &caller,
            &model,
            fastllm_core::limits::Estimate {
                body_bytes: body.len(),
                max_output,
            },
        )
        .await?;
    let billing_lease = reservation
        .as_ref()
        .and_then(crate::billing::Reservation::lease);
    let req = Incoming {
        protocol,
        headers: &headers,
        body,
        model,
        stream,
        speed_tier,
        model_in_path: gemini.is_some(),
        hops,
        api_key_id: Some(caller.api_key_id()),
        received_at_ms,
        sink: st.request_log_writer(),
        logged: logged.clone(),
        billing: Some((payer, st.clone())),
        pricing: Some(pricing),
        reservation: std::sync::Mutex::new(reservation),
        session,
        idempotency_key_hash,
        oauth_tokens: st.oauth_tokens(),
        api_key_groups: crate::state::api_key_groups(access).map(Into::into),
        admission: std::sync::Mutex::new(admission),
        id: id.clone(),
        metrics: st.metrics.clone(),
        origin: fastllm_store::Origin::Client,
        claude_safeguards: review.is_some(),
        claude_review_deadline: None,
        approval_id: review.as_ref().map(claude_approval::Review::log_id),
        user_agent: client_user_agent(&headers),
        client_hint: claude_metadata.then(|| fastllm_core::client::CLAUDE_METADATA_HINT.to_owned()),
    };
    let response = tokio::select! {
        biased;
        () = crate::shared_routing::lost(billing_lease) => Err(RelayError::internal("billing hold lost")),
        result = crate::relay::retry::run(st, plan, &req, started) => result,
    };
    // Attempts that never produced a response leave their reservation here.
    sse::wait_for_settlement(
        req.take_admission()
            .and_then(|admission| admission.settle(0)),
    )
    .await;
    let response = response?;
    match review {
        Some(review) if response.status().is_success() => {
            review
                .respond(
                    st.clone(),
                    caller,
                    payer,
                    id.clone(),
                    received_at_ms,
                    response,
                )
                .await
        }
        _ => Ok(response),
    }
}

/// What the client sent, prepared once and reused by every attempt.
pub(crate) struct Incoming<'a> {
    pub(crate) protocol: Protocol,
    pub(crate) headers: &'a HeaderMap,
    pub(crate) body: Bytes,
    pub(crate) model: String,
    pub(crate) stream: bool,
    /// Priced processing the client asked for.
    pub(crate) speed_tier: fastllm_protocol::relay::SpeedTier,
    pub(crate) model_in_path: bool,
    pub(crate) hops: u32,
    pub(crate) api_key_id: Option<i64>,
    pub(crate) received_at_ms: i64,
    pub(crate) sink: Option<crate::log_writer::RequestLogWriter>,
    /// Set once a row has been written for this request, so the error
    /// path does not write a second, less detailed one.
    pub(crate) logged: Arc<std::sync::atomic::AtomicBool>,
    /// Who pays for this request, when it is billed.
    pub(crate) billing: Option<(crate::billing::Payer, Arc<AppState>)>,
    pub(crate) pricing: Option<Arc<fastllm_core::ledger::RequestPricing>>,
    /// The billed request's reservation, handed to the log of the attempt
    /// that answers (which releases it when it charges), or released when
    /// the request ends without one.
    pub(crate) reservation: std::sync::Mutex<Option<crate::billing::Reservation>>,
    /// The conversation, for binding it to the key that answers.
    pub(crate) session: Option<fastllm_core::affinity::SessionKey>,
    /// The caller's groups, ascending, for the price ratio; `None` when it
    /// may use every upstream.
    pub(crate) api_key_groups: Option<Arc<[i64]>>,
    /// The request's per-minute token reservation, handed on like the
    /// billing one and settled with the tokens used.
    pub(crate) idempotency_key_hash: Option<String>,
    pub(crate) oauth_tokens: Option<&'a oauth_cache::SharedOAuthTokens>,
    pub(crate) admission: std::sync::Mutex<Option<crate::rate_limit::Admission>>,
    pub(crate) id: RequestId,
    pub(crate) metrics: Arc<crate::metrics::Metrics>,
    /// Who sent it: a client, or the gateway testing an upstream.
    pub(crate) origin: fastllm_store::Origin,
    /// The gateway must inspect the complete Anthropic tool response.
    pub(crate) claude_safeguards: bool,
    /// Total upstream deadline inherited from the approval worker.
    pub(crate) claude_review_deadline: Option<tokio::time::Instant>,
    pub(crate) approval_id: Option<String>,
    /// The request's User-Agent, normalized for storage and classification.
    pub(crate) user_agent: String,
    /// Write-time classification hint (`claude_metadata`), if any.
    pub(crate) client_hint: Option<String>,
}

impl Incoming<'_> {
    async fn record_dispatch(
        &self,
        attempt: &Attempt,
        tries: u32,
        started: Instant,
    ) -> Result<(), RelayError> {
        let checkpoint = match &*self
            .reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Some(crate::billing::Reservation::Shared(hold)) => Some(hold.dispatch_record()),
            _ => None,
        };
        if let Some(checkpoint) = checkpoint {
            let record = RequestLog::new(self, attempt, tries, started).failure_row(499, None);
            checkpoint
                .note(self.idempotency_key_hash.as_deref(), &record)
                .await?;
            // The durable checkpoint covers errors if this task stops before finalization.
            self.logged
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }

    fn take_admission(&self) -> Option<crate::rate_limit::Admission> {
        self.admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn take_reservation(&self) -> Option<crate::billing::Reservation> {
        self.reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// The fields of a request body that routing and billing read.
struct Asked {
    model: String,
    stream: bool,
    speed_tier: fastllm_protocol::relay::SpeedTier,
    paid_tools: fastllm_protocol::relay::PaidTools,
    max_output: Option<u64>,
    body_session: Option<String>,
    /// The request carried Claude Code's `metadata.user_id`.
    claude_metadata: bool,
}

/// An upstream body ready to send to one upstream. Built once per upstream
/// and reused if the same upstream is tried again (cloning `Bytes` copies
/// no data).
pub(crate) enum Prepared {
    Passthrough { body: Bytes },
    Converted(Box<crate::relay::convert::Encoded>),
}

/// Builds what `attempt` sends, without sending it.
pub(crate) fn prepare(req: &Incoming<'_>, attempt: &Attempt) -> Result<Prepared, RelayError> {
    if attempt.wire == req.protocol {
        Ok(Prepared::Passthrough {
            body: passthrough_body(req, &attempt.upstream)?,
        })
    } else {
        Ok(Prepared::Converted(Box::new(
            crate::relay::convert::encode(req, &attempt.upstream, attempt.wire)?,
        )))
    }
}

enum SendError {
    Upstream(UpstreamError),
    Dispatch(RelayError),
}

impl From<UpstreamError> for SendError {
    fn from(error: UpstreamError) -> Self {
        Self::Upstream(error)
    }
}

/// Prepares and authorizes the request before checkpointing its dispatch.
async fn send(
    req: &Incoming<'_>,
    attempt: &Attempt,
    prepared: &Prepared,
    tries: u32,
    started: Instant,
) -> Result<reqwest::Response, SendError> {
    let ch = &attempt.upstream;
    let key = &ch.key;
    let (protocol, model, stream, body, mut headers) = match prepared {
        Prepared::Passthrough { body } => (
            req.protocol,
            ch.upstream_model(&req.model),
            req.stream,
            body,
            forward_request_headers(req.headers),
        ),
        // The client's protocol and beta headers (anthropic-version,
        // openai-beta, …) belong to its vendor and are not forwarded; the
        // upstream gets only its own auth headers.
        Prepared::Converted(enc) => (
            attempt.wire,
            enc.upstream_model.as_str(),
            enc.stream,
            &enc.body,
            reqwest::header::HeaderMap::new(),
        ),
    };
    let url = ch.url(protocol, model, stream, key)?;
    let adapted = ch
        .provider
        .adapt_body(protocol, body)
        .map_err(|e| UpstreamError::new(UpstreamFailure::Config, e))?;
    let body = adapted.map_or_else(|| body.clone(), Bytes::from);
    headers.insert(
        header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    let target = ch.target(protocol, key, req.oauth_tokens);
    let authorization = target.authorize("POST", &url, &body, &mut headers);
    if let Some(deadline) = req.claude_review_deadline {
        tokio::time::timeout_at(deadline, authorization)
            .await
            .map_err(|e| {
                SendError::Dispatch(UpstreamError::new(UpstreamFailure::Timeout, e).into())
            })??;
    } else {
        authorization.await?;
    }
    let mut request = ch
        .client
        .post(url)
        .headers(headers)
        .header(HOPS_HEADER, req.hops)
        .header("x-request-id", req.id.as_str())
        .body(body)
        .build()
        .map_err(|error| UpstreamError::new(UpstreamFailure::Config, error))?;
    req.record_dispatch(attempt, tries, started)
        .await
        .map_err(SendError::Dispatch)?;
    if let Some(deadline) = req.claude_review_deadline {
        // Unlike the first-byte timeout, a reqwest request timeout also
        // covers reading the body and lets the normal failure log run.
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(SendError::Dispatch(
                UpstreamError::new(
                    UpstreamFailure::Timeout,
                    "approval deadline elapsed before dispatch",
                )
                .into(),
            ));
        }
        *request.timeout_mut() = Some(remaining);
    }
    // Bounds only the wait for headers. A response that has started may
    // take as long as it needs; the read timeout covers silence within it.
    match tokio::time::timeout(ch.first_byte_timeout, ch.client.execute(request)).await {
        Ok(result) => Ok(result.map_err(UpstreamError::transport)?),
        Err(elapsed) => Err(UpstreamError::new(UpstreamFailure::Timeout, elapsed).into()),
    }
}

/// Turns the upstream response of the attempt that is being answered with
/// into the client's response.
///
/// `slot` is the upstream's concurrency slot; it is held until the client
/// has the whole body (or goes away), not just until the headers are sent.
pub(crate) async fn respond(
    req: &Incoming<'_>,
    attempt: &Attempt,
    prepared: Prepared,
    answer: reqwest::Response,
    mut log: RequestLog,
    slot: Option<crate::shared_routing::Slot>,
) -> Result<Response, RelayError> {
    // The answering attempt holds the reservation until it is charged,
    // which may be long after this returns (a stream).
    log.reservation = req.take_reservation();
    log.admission = req.take_admission();
    let lease = slot.as_ref().and_then(crate::shared_routing::Slot::lease);
    let billing_lease = log
        .reservation
        .as_ref()
        .and_then(crate::billing::Reservation::lease);
    let response_work = async {
        match prepared {
            Prepared::Passthrough { .. } => {
                passthrough_response(req, &attempt.upstream, answer, log).await
            }
            Prepared::Converted(enc) => {
                crate::relay::convert::respond(
                    req,
                    &attempt.upstream,
                    attempt.wire,
                    *enc,
                    answer,
                    log,
                )
                .await
            }
        }
    };
    let response = tokio::select! {
        biased;
        () = crate::shared_routing::lost(lease) => return Err(RelayError::internal("upstream concurrency lease lost")),
        result = response_work => result?,
    };
    Ok(match (slot, billing_lease) {
        (None, None) => response,
        (slot, billing_lease) => {
            let (parts, body) = response.into_parts();
            let lease = slot.as_ref().and_then(crate::shared_routing::Slot::lease);
            let inner = body.into_data_stream();
            let body = if lease.is_some() || billing_lease.is_some() {
                use futures::StreamExt;
                Body::from_stream(futures::stream::unfold(
                    Some((inner, slot, lease, billing_lease)),
                    |state| async move {
                        let (mut inner, slot, lease, billing_lease) = state?;
                        tokio::select! {
                            biased;
                            () = crate::shared_routing::lost(lease.clone()) => Some((Err(axum::Error::new("upstream concurrency lease lost")), None)),
                            () = crate::shared_routing::lost(billing_lease.clone()) => Some((Err(axum::Error::new("billing hold lost")), None)),
                            item = inner.next() => item.map(|item| (item, Some((inner, slot, lease, billing_lease)))),
                        }
                    },
                ))
            } else {
                Body::from_stream(HoldWhileStreaming { inner, _slot: slot })
            };
            Response::from_parts(parts, body)
        }
    })
}

pin_project_lite::pin_project! {
    /// Passes a body through, holding a value until the body is dropped.
    struct HoldWhileStreaming<S, T> {
        #[pin]
        inner: S,
        _slot: T,
    }
}

impl<S: futures::Stream, T> futures::Stream for HoldWhileStreaming<S, T> {
    type Item = S::Item;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.project().inner.poll_next(cx)
    }
}

pub(crate) fn is_sse(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"))
}

/// Counts the fastllm gateways a request has passed through. Each gateway
/// sends the count it received plus one; a gateway that receives more than
/// [`MAX_HOPS`] refuses the request, so two gateways forwarding to each
/// other fail fast instead of relaying forever. Clients never need to set
/// it.
pub(crate) const HOPS_HEADER: &str = "x-fastllm-hops";

/// Longest legitimate chain of gateways, client to vendor.
const MAX_HOPS: u32 = 5;

/// The hop count to send upstream: one more than the request carries.
/// A malformed count is treated as absent; it cannot lower the count of a
/// real loop, since every gateway in the loop adds to what it received.
fn next_hop(headers: &HeaderMap) -> Result<u32, RelayError> {
    let seen = headers
        .get(HOPS_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if seen >= MAX_HOPS {
        return Err(RelayError::LoopDetected(seen));
    }
    Ok(seen + 1)
}

/// Client headers worth forwarding upstream. Everything else, in
/// particular the client's credentials, hop-by-hop headers and `host`, is
/// dropped. Protocol version and beta-feature headers are kept so clients
/// can opt into upstream features.
pub(crate) fn forward_request_headers(headers: &HeaderMap) -> reqwest::header::HeaderMap {
    const KEEP: &[&str] = &[
        "anthropic-version",
        "anthropic-beta",
        "openai-beta",
        "accept",
        "user-agent",
    ];
    let mut out = reqwest::header::HeaderMap::new();
    for name in KEEP {
        if let Some(v) = headers.get(*name)
            && let (Ok(n), Ok(v)) = (
                reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                reqwest::header::HeaderValue::from_bytes(v.as_bytes()),
            )
        {
            out.insert(n, v);
        }
    }
    out
}

/// Upstream response headers forwarded to the client: content type, rate
/// limit and request-id headers. Hop-by-hop headers and `content-length`
/// (the body may be re-chunked) are dropped.
pub(crate) fn forward_response_headers(headers: &reqwest::header::HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let n = name.as_str();
        let keep = n == "content-type"
            || n == "cache-control"
            || n == "retry-after"
            || n.starts_with("x-ratelimit-")
            || n.starts_with("anthropic-ratelimit-")
            || n == "request-id"
            || n == "x-request-id"
            || n == "openai-processing-ms";
        if keep
            && let (Ok(n), Ok(v)) = (
                HeaderName::from_bytes(n.as_bytes()),
                HeaderValue::from_bytes(value.as_bytes()),
            )
        {
            out.append(n, v);
        }
    }
    out
}
