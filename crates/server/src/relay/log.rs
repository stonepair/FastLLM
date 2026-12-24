//! The per-request access log: a tracing line, a database row (through
//! [`crate::log_writer`]), metrics and the billing charge, written once
//! when a response is done. Also logs requests the gateway answered itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fastllm_protocol::relay::{Protocol, Usage};

use super::sse::StreamEnd;
use super::{Incoming, RequestId};
use crate::state::{AppState, Attempt};

const CLAUDE_REVIEW_AGENT: &str = "claudeApproval";

/// One candidate considered by the retry loop. No upstream error bodies or credentials.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RouteStep {
    upstream_id: Option<i64>,
    upstream_name: String,
    reason: RouteReason,
    status: Option<u16>,
    elapsed_ms: Option<u32>,
    sticky: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) enum RouteReason {
    KeyUnavailable,
    Busy,
    MissingModel,
    OutOfCredit,
    RetryStatus,
    Response,
    StreamError,
    StreamClosed,
    StreamTimeout,
    Connect,
    Timeout,
    Read,
    InvalidResponse,
    Auth,
    Config,
    Other,
}

impl From<crate::error::UpstreamFailure> for RouteReason {
    fn from(kind: crate::error::UpstreamFailure) -> Self {
        use crate::error::UpstreamFailure as Failure;
        match kind {
            Failure::Connect => Self::Connect,
            Failure::Timeout => Self::Timeout,
            Failure::Read => Self::Read,
            Failure::InvalidResponse => Self::InvalidResponse,
            Failure::Auth => Self::Auth,
            Failure::Config => Self::Config,
            Failure::Other => Self::Other,
        }
    }
}

#[derive(Default)]
pub(super) struct RouteTrace {
    groups: std::collections::BTreeSet<i64>,
    steps: Vec<RouteStep>,
    omitted: u32,
}

impl RouteTrace {
    pub(super) fn record(
        &mut self,
        req: &Incoming<'_>,
        attempt: &Attempt,
        reason: RouteReason,
        status: Option<u16>,
        sent: Option<Instant>,
        sticky: bool,
    ) {
        if req.origin != fastllm_store::Origin::Client || req.claude_review_deadline.is_some() {
            return;
        }
        self.groups.extend(fastllm_core::ledger::billing_groups(
            req.api_key_groups.as_deref(),
            attempt.upstream.groups(),
        ));
        // Keep the first decisions and room for every actual try even if
        // the plan is large and most candidates are skipped.
        if self.steps.len() >= 24 && sent.is_none() {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.steps.push(RouteStep {
            upstream_id: attempt.upstream.stored_id(),
            upstream_name: attempt.upstream.name.to_string(),
            reason,
            status,
            elapsed_ms: sent.map(|at| u32::try_from(millis(at.elapsed())).unwrap_or(u32::MAX)),
            sticky,
        });
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RouteDecision {
    steps: Vec<RouteStep>,
    omitted: u32,
}

/// Per-request access log: one line in the tracing log and one row in
/// the database (through [`crate::log_writer`]). Billing will hook in
/// here. Finished exactly once, when the response is done.
pub(crate) struct RequestLog {
    upstream_id: Option<i64>,
    upstream_cost_ratio_ppm: i64,
    upstream: Arc<str>,
    /// Client protocol.
    protocol: Protocol,
    /// Upstream protocol; differs from `protocol` when converted.
    upstream_protocol: Protocol,
    model: String,
    /// The gateway's own approval-call marker; `None` for client requests.
    client_agent: Option<String>,
    user_agent: String,
    client_hint: Option<String>,
    api_key_id: Option<i64>,
    stream: bool,
    /// Hop count sent upstream (see [`super::HOPS_HEADER`]).
    pub(crate) hops: u32,
    pub(crate) status: u16,
    /// Upstream tries this request made, the answering one included.
    pub(crate) attempts: u32,
    started: Instant,
    /// When the response headers arrived.
    first_byte: Instant,
    /// The gateway's own time before the upstream send (see
    /// [`crate::relay::retry::run`]).
    overhead: Option<Duration>,
    received_at_ms: i64,
    sink: Option<crate::log_writer::RequestLogWriter>,
    /// The request's durable or completed logging flag, shared with the error path.
    logged: Arc<std::sync::atomic::AtomicBool>,
    /// Who pays, and where to record the charge; `None` only for a
    /// probe, which nobody asked for.
    billing: Option<(crate::billing::Payer, Arc<AppState>)>,
    /// The groups the request is billed under: the caller's groups that
    /// hold the serving upstream. Empty for a caller without groups.
    groups: Box<[i64]>,
    /// Released when this attempt is charged, or when the log is dropped.
    pub(super) reservation: Option<crate::billing::Reservation>,
    pricing: Option<Arc<fastllm_core::ledger::RequestPricing>>,
    /// Priced processing the client asked for.
    speed_tier: fastllm_protocol::relay::SpeedTier,
    /// Size of the client's request body, for estimating usage when the
    /// upstream reports none.
    request_bytes: usize,
    /// Output relayed, for the same estimate: the whole body of a
    /// response, but only the generated content of a stream (see
    /// `stream_event_content_bytes`), since its event envelopes are many
    /// times the size of the tokens they carry.
    pub(crate) response_bytes: u64,
    /// Settled with the tokens used when this attempt is the answer;
    /// dropped unsettled (given back) otherwise.
    pub(super) admission: Option<crate::rate_limit::Admission>,
    request_id: RequestId,
    approval_id: Option<String>,
    route_groups: Option<String>,
    route_trace: Option<String>,
    metrics: Arc<crate::metrics::Metrics>,
    /// The model as a metrics label: the client's name when some upstream
    /// serves it (it was routed, so one does), bounded either way.
    metric_model: Arc<str>,
    origin: fastllm_store::Origin,
}

impl RequestLog {
    /// Records an attempt that ended in a transport failure (unreachable,
    /// timed out): no response was relayed, but the row still names the
    /// upstream and counts the tries, so a dead upstream shows up as such.
    pub(crate) async fn failed(mut self, req: &Incoming<'_>, status: u16) {
        self.return_admission().await;
        self.metrics.finished(&crate::metrics::Finished {
            upstream: &self.upstream,
            protocol: self.protocol.as_str(),
            upstream_protocol: self.upstream_protocol.as_str(),
            model: &self.metric_model,
            status,
            outcome: fastllm_store::Outcome::GatewayError.as_str(),
            stream: self.stream,
            attempts: self.attempts,
            duration: self.started.elapsed(),
            first_byte: None,
            overhead: self.overhead,
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cost_micro_usd: None,
            usage_estimated: false,
        });
        let cost = self
            .billing
            .as_ref()
            .filter(|_| req.claude_review_deadline.is_none())
            .map(|_| 0);
        let row = self.failure_row(status, cost);
        let reservation = self.reservation.take().or_else(|| req.take_reservation());
        let task = if let Some(crate::billing::Reservation::Shared(hold)) = reservation {
            self.mark_logged();
            super::sse::finalize(None, Some((*hold, row)), None)
        } else {
            let Some(sink) = &self.sink else { return };
            self.mark_logged();
            super::sse::finalize(None, None, sink.record(row))
        };
        let _ = super::sse::wait_for_finalization(task).await;
    }

    pub(super) fn failure_row(
        &self,
        status: u16,
        cost: Option<i64>,
    ) -> fastllm_store::RequestLogRecord {
        let tried = self.attempts > 0;
        fastllm_store::RequestLogRecord {
            id: 0,
            created_at: self.received_at_ms,
            api_key_id: self.api_key_id,
            upstream_id: self.upstream_id.filter(|_| tried),
            upstream_name: tried.then(|| self.upstream.to_string()),
            model: self.model.clone(),
            protocol: self.protocol.as_str().to_owned(),
            upstream_protocol: tried.then(|| self.upstream_protocol.as_str().to_owned()),
            status,
            outcome: fastllm_store::Outcome::GatewayError,
            stream: self.stream,
            attempts: self.attempts,
            hops: self.hops,
            first_byte_ms: None,
            duration_ms: u32::try_from(millis(self.started.elapsed())).unwrap_or(u32::MAX),
            overhead_us: self.overhead_us(),
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_long_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            audio_input_tokens: 0,
            audio_output_tokens: 0,
            web_searches: 0,
            web_fetches: 0,
            client_web_fetches: 0,
            client_agent: self.client_agent.clone(),
            user_agent: Some(self.user_agent.clone()),
            client_hint: self.client_hint.clone(),
            user_id: self.billing.as_ref().map(|(p, _)| p.user),
            member_id: self.billing.as_ref().and_then(|(p, _)| p.member),
            project_id: self.billing.as_ref().and_then(|(p, _)| p.project),
            org_id: self.billing.as_ref().and_then(|(p, _)| p.org),
            cost,
            upstream_cost: None,
            upstream_cost_ratio_ppm: None,
            original_charge: None,
            service_tier: None,
            usage_estimated: false,
            request_id: Some(self.request_id.as_str().to_owned()),
            approval_id: self.approval_id.clone(),
            route_groups: self.route_groups.clone(),
            route_trace: self.route_trace.clone(),
            origin: self.origin,
        }
    }

    pub(super) fn has_durable_log(&self) -> bool {
        self.sink
            .as_ref()
            .is_some_and(crate::log_writer::RequestLogWriter::is_durable)
    }

    fn mark_logged(&self) {
        self.logged
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn new(
        req: &Incoming<'_>,
        attempt: &Attempt,
        attempts: u32,
        started: Instant,
    ) -> Self {
        Self {
            upstream_id: attempt.upstream.stored_id(),
            upstream_cost_ratio_ppm: attempt.upstream.cost_ratio_ppm,
            upstream: attempt.upstream.name.clone(),
            protocol: req.protocol,
            upstream_protocol: attempt.wire,
            model: req.model.clone(),
            client_agent: req
                .claude_review_deadline
                .map(|_| CLAUDE_REVIEW_AGENT.to_owned()),
            user_agent: req.user_agent.clone(),
            client_hint: req.client_hint.clone(),
            api_key_id: req.api_key_id,
            stream: req.stream,
            hops: req.hops,
            status: 0,
            attempts,
            started,
            first_byte: Instant::now(),
            overhead: None,
            received_at_ms: req.received_at_ms,
            sink: req.sink.clone(),
            logged: req.logged.clone(),
            billing: req.billing.clone(),
            pricing: req.pricing.clone(),
            groups: fastllm_core::ledger::billing_groups(
                req.api_key_groups.as_deref(),
                attempt.upstream.groups(),
            )
            .into(),
            reservation: None,
            // Conversion does not carry the tier to the other vendor: the
            // upstream serves the request at its default.
            speed_tier: if attempt.wire == req.protocol {
                req.speed_tier
            } else {
                fastllm_protocol::relay::SpeedTier::default()
            },
            request_bytes: req.body.len(),
            response_bytes: 0,
            admission: None,
            request_id: req.id.clone(),
            approval_id: req.approval_id.clone(),
            route_groups: None,
            route_trace: None,
            metrics: req.metrics.clone(),
            metric_model: req.model.as_str().into(),
            origin: req.origin,
        }
    }

    pub(super) fn route(mut self, trace: RouteTrace) -> Self {
        if !trace.steps.is_empty() {
            let mut groups = String::from(",");
            for group in trace.groups {
                use std::fmt::Write;
                let _ = write!(groups, "{group},");
            }
            self.route_groups = Some(groups);
            self.route_trace = serde_json::to_string(&RouteDecision {
                steps: trace.steps,
                omitted: trace.omitted,
            })
            .ok();
        }
        self
    }

    /// Sets the gateway's own time before the upstream send.
    pub(crate) fn overhead(mut self, d: Duration) -> Self {
        self.overhead = Some(d);
        self
    }

    fn overhead_us(&self) -> Option<u32> {
        self.overhead
            .map(|d| u32::try_from(d.as_micros()).unwrap_or(u32::MAX))
    }

    async fn return_admission(&mut self) {
        super::sse::wait_for_settlement(self.admission.take().and_then(|a| a.settle(0))).await;
    }

    pub(super) async fn read_body(
        self,
        req: &Incoming<'_>,
        response: reqwest::Response,
    ) -> Result<(Self, bytes::Bytes), crate::error::RelayError> {
        match response.bytes().await {
            Ok(bytes) => Ok((self, bytes)),
            Err(error) => {
                let error: crate::error::RelayError =
                    crate::error::UpstreamError::transport(error).into();
                self.failed(req, error.status().as_u16()).await;
                Err(error)
            }
        }
    }

    pub(crate) fn finish(
        mut self,
        usage: Usage,
        end: StreamEnd,
    ) -> Option<super::sse::Finalization> {
        let elapsed_ms = millis(self.started.elapsed());
        let succeeded = (200..300).contains(&self.status);
        let approval = self.client_agent.as_deref() == Some(CLAUDE_REVIEW_AGENT);
        let approval_usage_missing = approval && succeeded && !usage.has_tokens();
        let counted =
            !approval && succeeded && (self.billing.is_some() || self.admission.is_some());
        let output_bytes = if self.protocol.is_non_conversation() {
            0
        } else {
            self.response_bytes
        };
        let (usage, estimated) =
            estimate_missing(usage, end, self.request_bytes, output_bytes, counted);
        // Rerank bills per request. Estimated input still counts toward TPM.
        let priced_usage = if self.protocol == Protocol::Rerank {
            Usage::default()
        } else {
            usage
        };
        let settlement = self.admission.take().and_then(|a| {
            // Cache reads are cheap and do not count, as in LiteLLM and
            // Anthropic's own input limits; cache writes do.
            a.settle(usage.total_input() - usage.cache_read + usage.total_output())
        });
        let (cost, billed, upstream_cost) = match &self.billing {
            Some((payer, st)) if succeeded && !approval_usage_missing => {
                let pricing = self.pricing.as_ref().and_then(|pricing| {
                    pricing.settle(
                        payer.user,
                        &self.groups,
                        &priced_usage,
                        self.speed_tier,
                        self.upstream_cost_ratio_ppm,
                    )
                });
                let (cost, billed, upstream_cost) = pricing
                    .map_or((0, None, None), |(c, b, upstream)| {
                        (c, Some(b), self.upstream_id.map(|_| upstream))
                    });
                if !matches!(
                    self.reservation,
                    Some(crate::billing::Reservation::Shared(_))
                ) {
                    let reservation = match self.reservation.take() {
                        Some(crate::billing::Reservation::Local(reservation)) => Some(reservation),
                        _ => None,
                    };
                    st.ledger.charge(*payer, cost, reservation);
                }
                (Some(cost), billed, upstream_cost)
            }
            // Billed caller, but the upstream answered with an error:
            // nothing is charged, and the row says so.
            Some(_) if !approval_usage_missing => (Some(0), None, None),
            Some(_) => (None, None, None),
            None => (None, None, None),
        };
        if approval_usage_missing {
            tracing::warn!(
                request_id = self.request_id.as_str(),
                model = self.model,
                "approval upstream omitted token usage"
            );
        }
        let original_charge = billed.and_then(|tier| {
            let (payer, _) = self.billing.as_ref()?;
            let (amount, cny_per_usd_micros, fx_rate_date) =
                self.pricing
                    .as_ref()?
                    .cny_charge(payer.user, &self.groups, &priced_usage, tier)?;
            Some(
                serde_json::json!({ "currency": "CNY", "amount_micros": amount, "units_per_usd_micros": cny_per_usd_micros, "fx_rate_date": fx_rate_date })
                    .to_string(),
            )
        });
        tracing::info!(
            request_id = self.request_id.as_str(),
            upstream = %self.upstream,
            protocol = self.protocol.as_str(),
            upstream_protocol = self.upstream_protocol.as_str(),
            model = %self.model,
            hops = self.hops,
            attempts = self.attempts,
            status = self.status,
            elapsed_ms,
            input = usage.input,
            cache_read = usage.cache_read,
            cache_write = usage.cache_write,
            cache_write_long = usage.cache_write_long,
            output = usage.output,
            reasoning = usage.reasoning,
            audio_input = usage.audio_input + usage.audio_cache_read,
            audio_output = usage.audio_output,
            image_input = usage.image_input,
            image_cache_read = usage.image_cache_read,
            image_output = usage.image_output,
            web_searches = usage.web_searches,
            service_tier = billed.map(crate::billing::Billed::as_str),
            end = ?end,
            "relay"
        );
        let outcome = match end {
            StreamEnd::Complete => fastllm_store::Outcome::Complete,
            StreamEnd::UpstreamError => fastllm_store::Outcome::UpstreamError,
            StreamEnd::ClientGone => fastllm_store::Outcome::ClientGone,
        };
        self.metrics.finished(&crate::metrics::Finished {
            upstream: &self.upstream,
            protocol: self.protocol.as_str(),
            upstream_protocol: self.upstream_protocol.as_str(),
            model: &self.metric_model,
            status: self.status,
            outcome: outcome.as_str(),
            stream: self.stream,
            attempts: self.attempts,
            duration: self.started.elapsed(),
            first_byte: Some(self.first_byte.saturating_duration_since(self.started)),
            overhead: self.overhead,
            input_tokens: usage.total_input(),
            cache_read_tokens: usage.cache_read,
            cache_write_tokens: usage.cache_write,
            output_tokens: usage.total_output(),
            reasoning_tokens: usage.reasoning,
            cost_micro_usd: cost,
            usage_estimated: estimated,
        });
        if self.sink.is_none()
            && !matches!(
                self.reservation,
                Some(crate::billing::Reservation::Shared(_))
            )
        {
            return super::sse::finalize(settlement, None, None);
        }
        self.mark_logged();
        let row = fastllm_store::RequestLogRecord {
            id: 0,
            created_at: self.received_at_ms,
            api_key_id: self.api_key_id,
            upstream_id: self.upstream_id,
            upstream_name: Some(self.upstream.to_string()),
            model: self.model.clone(),
            protocol: self.protocol.as_str().to_owned(),
            upstream_protocol: Some(self.upstream_protocol.as_str().to_owned()),
            status: self.status,
            outcome,
            stream: self.stream,
            attempts: self.attempts,
            hops: self.hops,
            first_byte_ms: Some(
                u32::try_from(millis(
                    self.first_byte.saturating_duration_since(self.started),
                ))
                .unwrap_or(u32::MAX),
            ),
            duration_ms: u32::try_from(elapsed_ms).unwrap_or(u32::MAX),
            overhead_us: self.overhead_us(),
            input_tokens: usage.input,
            cache_read_tokens: usage.cache_read,
            cache_write_tokens: usage.cache_write,
            cache_write_long_tokens: usage.cache_write_long,
            output_tokens: usage.output,
            reasoning_tokens: usage.reasoning,
            audio_input_tokens: usage.audio_input + usage.audio_cache_read,
            audio_output_tokens: usage.audio_output,
            web_searches: usage.web_searches,
            web_fetches: usage.web_fetches,
            client_web_fetches: usage.client_web_fetches,
            client_agent: self.client_agent.clone(),
            user_agent: Some(self.user_agent.clone()),
            client_hint: self.client_hint.clone(),
            user_id: self.billing.as_ref().map(|(p, _)| p.user),
            member_id: self.billing.as_ref().and_then(|(p, _)| p.member),
            project_id: self.billing.as_ref().and_then(|(p, _)| p.project),
            org_id: self.billing.as_ref().and_then(|(p, _)| p.org),
            cost,
            upstream_cost,
            upstream_cost_ratio_ppm: upstream_cost.map(|_| self.upstream_cost_ratio_ppm),
            original_charge,
            service_tier: billed.map(|b| b.as_str().to_owned()),
            usage_estimated: estimated,
            request_id: Some(self.request_id.as_str().to_owned()),
            approval_id: self.approval_id.clone(),
            route_groups: self.route_groups,
            route_trace: self.route_trace,
            origin: self.origin,
        };
        if let Some(crate::billing::Reservation::Shared(hold)) = self.reservation.take() {
            return super::sse::finalize(settlement, Some((*hold, row)), None);
        }
        let diagnostic = self.sink.as_ref().and_then(|sink| sink.record(row));
        super::sse::finalize(settlement, None, diagnostic)
    }
}

/// Fills in usage the upstream did not report, so a billed or rate
/// limited caller is not served for free. Says whether anything was
/// estimated.
///
/// - No usage at all (an upstream that never reports it, or an OpenAI
///   stream that broke before its final chunk): input from the request
///   size, output from what was relayed.
/// - A stream that did not complete (the client left, or the upstream
///   broke off) may have reported only part: Anthropic sends input in
///   `message_start` and output only in the final `message_delta`. Its
///   output is then at least what was relayed. The upstream bills what it
///   generated either way; new-api and LiteLLM estimate it the same way.
fn estimate_missing(
    usage: Usage,
    end: StreamEnd,
    request_bytes: usize,
    output_bytes: u64,
    counted: bool,
) -> (Usage, bool) {
    if !counted {
        return (usage, false);
    }
    let guess = crate::billing::estimate(request_bytes, output_bytes);
    if !usage.has_tokens() {
        return (
            Usage {
                speed_tier: usage.speed_tier,
                web_searches: usage.web_searches,
                web_fetches: usage.web_fetches,
                client_web_fetches: usage.client_web_fetches,
                ..guess
            },
            true,
        );
    }
    if end != StreamEnd::Complete && guess.output > usage.total_output() {
        return (
            Usage {
                output: guess.output - usage.reasoning,
                ..usage
            },
            true,
        );
    }
    (usage, false)
}

/// Logs a request the gateway answered itself (bad request, no route,
/// upstream unreachable, busy, ...): the database row is the only record
/// of it, since no upstream response exists to time or count.
/// When and as what a request arrived.
#[derive(Clone)]
pub(crate) struct Arrival<'a> {
    pub(crate) started: Instant,
    pub(crate) received_at_ms: i64,
    pub(crate) id: &'a RequestId,
    pub(crate) user_agent: String,
}

pub(crate) async fn log_gateway_error(
    sink: Option<&crate::log_writer::RequestLogWriter>,
    protocol: Protocol,
    model: Option<&str>,
    api_key_id: Option<i64>,
    // The account the API key bills, so a refused request is listed
    // under it; `None` only when no API key was recognised.
    payer: Option<crate::billing::Payer>,
    status: u16,
    at: Arrival<'_>,
) {
    let Arrival {
        started,
        received_at_ms,
        id,
        user_agent,
    } = at;
    let Some(sink) = sink else { return };
    let task = sink.record(fastllm_store::RequestLogRecord {
        id: 0,
        created_at: received_at_ms,
        api_key_id,
        upstream_id: None,
        upstream_name: None,
        model: model.unwrap_or_default().to_owned(),
        protocol: protocol.as_str().to_owned(),
        upstream_protocol: None,
        status,
        outcome: fastllm_store::Outcome::GatewayError,
        stream: false,
        attempts: 0,
        hops: 0,
        first_byte_ms: None,
        duration_ms: u32::try_from(millis(started.elapsed())).unwrap_or(u32::MAX),
        overhead_us: None,
        input_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cache_write_long_tokens: 0,
        output_tokens: 0,
        reasoning_tokens: 0,
        audio_input_tokens: 0,
        audio_output_tokens: 0,
        web_searches: 0,
        web_fetches: 0,
        client_web_fetches: 0,
        client_agent: None,
        user_agent: Some(user_agent),
        client_hint: None,
        user_id: payer.map(|p| p.user),
        member_id: payer.and_then(|p| p.member),
        project_id: payer.and_then(|p| p.project),
        org_id: payer.and_then(|p| p.org),
        cost: payer.map(|_| 0),
        upstream_cost: None,
        upstream_cost_ratio_ppm: None,
        original_charge: None,
        service_tier: None,
        usage_estimated: false,
        request_id: Some(id.as_str().to_owned()),
        approval_id: None,
        route_groups: None,
        route_trace: None,
        origin: fastllm_store::Origin::Client,
    });
    let _ = super::sse::wait_for_finalization(task).await;
}

fn millis(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reported(input: u64, output: u64) -> Usage {
        Usage {
            input,
            output,
            ..Usage::default()
        }
    }

    #[test]
    fn missing_usage_is_estimated_from_request_and_content() {
        let (u, est) = estimate_missing(Usage::default(), StreamEnd::Complete, 400, 800, true);
        assert!(est);
        assert_eq!((u.input, u.output), (100, 200));
    }

    #[test]
    fn estimating_missing_tokens_preserves_observed_tool_counts() {
        let usage = Usage {
            web_searches: 1,
            web_fetches: 2,
            client_web_fetches: 3,
            ..Usage::default()
        };
        let (result, estimated) = estimate_missing(usage, StreamEnd::ClientGone, 400, 800, true);
        assert!(estimated);
        assert_eq!(
            (
                result.web_searches,
                result.web_fetches,
                result.client_web_fetches
            ),
            (1, 2, 3)
        );
    }

    #[test]
    fn a_stream_that_did_not_complete_bills_at_least_what_it_relayed() {
        // Anthropic: input from message_start, output still at its 1.
        for end in [StreamEnd::ClientGone, StreamEnd::UpstreamError] {
            let (u, est) = estimate_missing(reported(1000, 1), end, 400, 4000, true);
            assert!(est);
            assert_eq!((u.input, u.output), (1000, 1000), "{end:?}");
        }
        // Reasoning counts towards what was relayed.
        let thinking = Usage {
            reasoning: 300,
            ..reported(1000, 1)
        };
        let (u, _) = estimate_missing(thinking, StreamEnd::ClientGone, 400, 4000, true);
        assert_eq!((u.output, u.reasoning), (700, 300));
    }

    #[test]
    fn reported_usage_stands_when_complete_or_already_larger() {
        let (u, est) = estimate_missing(reported(1000, 5), StreamEnd::Complete, 400, 4000, true);
        assert!(!est);
        assert_eq!(u.output, 5, "a complete stream's report is the truth");
        let (u, est) =
            estimate_missing(reported(1000, 2000), StreamEnd::ClientGone, 400, 4000, true);
        assert!(!est);
        assert_eq!(u.output, 2000);
    }

    #[test]
    fn nothing_is_estimated_for_callers_nobody_counts() {
        let (u, est) = estimate_missing(Usage::default(), StreamEnd::Complete, 400, 800, false);
        assert!(!est);
        assert!(!u.has_tokens());
    }
}
