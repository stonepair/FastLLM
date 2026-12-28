//! `/api/admin/logs` and `/api/admin/usage`: what the relay served.
//!
//! Logs are newest first and paged by id: pass the last row's `id` as
//! `before` to get the next page. Rows reach the database within about a
//! second of the request finishing.

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::header;
use axum::response::IntoResponse;
use fastllm_store::{
    DailyUsage, Latency, LogQuery, ModelUsage, Origin, RequestLogRecord, UsageSubject,
};
use serde::Serialize;

use super::error::store_error;
use super::{Admin, AdminError, Customer};
use crate::state::AppState;
use fastllm_core::access::LogScope;

/// One relay request.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RequestLog {
    id: i64,
    /// Unix milliseconds the request arrived.
    created_at: i64,
    api_key_id: Option<i64>,
    upstream_id: Option<i64>,
    upstream_name: Option<String>,
    model: String,
    protocol: String,
    upstream_protocol: Option<String>,
    status: u16,
    /// `complete`, `upstream_error`, `client_gone` or `gateway_error`.
    outcome: &'static str,
    stream: bool,
    attempts: u32,
    hops: u32,
    first_byte_ms: Option<u32>,
    duration_ms: u32,
    /// The gateway's own time before the upstream send, in microseconds;
    /// `null` when no upstream was tried.
    overhead_us: Option<u32>,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    /// The part of `cache_write_tokens` written with long retention.
    cache_write_long_tokens: u64,
    /// Search calls reported by the upstream for this request.
    web_searches: u64,
    /// Server fetches and client WebFetch calls reported for this request.
    web_fetches: u64,
    client_web_fetches: u64,
    /// Legacy client label; `claudeApproval` marks a gateway tool-approval
    /// call. Client classification is in `client`.
    client_agent: Option<String>,
    /// The request's client, classified from its User-Agent when read.
    client: Option<ClientView>,
    /// The account billed. `null` only for the gateway's own probe of a
    /// key, and a request refused before any API key was recognised.
    user_id: Option<i64>,
    /// The customer member who made the API key.
    member_id: Option<i64>,
    /// micro-USD charged; `null` when no account is billed (see
    /// `user_id`).
    cost: Option<i64>,
    /// Estimated upstream cost in micro-USD, visible to platform owners.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    upstream_cost: Option<i64>,
    /// Upstream cost multiplier in parts per million, visible to platform owners.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    upstream_cost_ratio_ppm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    original_charge: Option<RequestOriginalCharge>,
    /// Tier billed: `standard`, `flex`, `priority`, `ultrafast` or `fast`;
    /// `null` when nothing was charged.
    service_tier: Option<String>,
    /// The upstream reported no usage; token counts are estimates.
    usage_estimated: bool,
    /// Sent to the client as `x-fastllm-request-id`, and upstream as
    /// `x-request-id`; `null` for older rows.
    request_id: Option<String>,
    /// Who sent it: `client`, `test` (an admin testing an upstream's model)
    /// or `probe` (the gateway checking a key whose cooldown ended).
    #[cfg_attr(feature = "ts", ts(type = "\"client\" | \"test\" | \"probe\""))]
    origin: &'static str,
    /// Gateway tool approval details, when recorded for this request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    approval: Option<crate::relay::ApprovalSummary>,
    /// Candidate decisions recorded by the gateway, visible on platform logs.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    route: Option<crate::relay::RouteDecision>,
}

/// A client classified from its User-Agent (see `fastllm_core::client`).
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ClientView {
    /// `client`, `sdk`, `raw`, `unknown` or `empty`.
    kind: &'static str,
    name: String,
    version: String,
    entrypoint: String,
}

impl From<fastllm_core::client::ClientInfo> for ClientView {
    fn from(info: fastllm_core::client::ClientInfo) -> Self {
        Self {
            kind: info.kind.as_str(),
            name: info.name,
            version: info.version,
            entrypoint: info.entrypoint,
        }
    }
}

/// The client shown for a stored row: classified from the raw User-Agent
/// when present, else from the legacy label older rows stored. Approval
/// calls, placeholders and rows without a client show none.
fn client_of(r: &RequestLogRecord) -> Option<ClientView> {
    if r.client_agent.as_deref() == Some("claudeApproval") {
        return None;
    }
    let info = match &r.user_agent {
        Some(ua) => fastllm_core::client::classify(Some(ua), r.client_hint.as_deref()),
        None => fastllm_core::client::legacy_client_agent(r.client_agent.as_deref()?)?,
    };
    if info.kind == fastllm_core::client::ClientKind::Empty || info.is_placeholder() {
        return None;
    }
    Some(ClientView::from(info))
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RequestOriginalCharge {
    currency: String,
    amount_micros: i64,
    units_per_usd_micros: u32,
    fx_rate_date: String,
}

impl From<RequestLogRecord> for RequestLog {
    fn from(r: RequestLogRecord) -> Self {
        let client = client_of(&r);
        Self {
            id: r.id,
            created_at: r.created_at,
            api_key_id: r.api_key_id,
            upstream_id: r.upstream_id,
            upstream_name: r.upstream_name,
            model: r.model,
            protocol: r.protocol,
            upstream_protocol: r.upstream_protocol,
            status: r.status,
            outcome: r.outcome.as_str(),
            stream: r.stream,
            attempts: r.attempts,
            hops: r.hops,
            first_byte_ms: r.first_byte_ms,
            duration_ms: r.duration_ms,
            overhead_us: r.overhead_us,
            input_tokens: r.input_tokens,
            cache_read_tokens: r.cache_read_tokens,
            cache_write_tokens: r.cache_write_tokens,
            output_tokens: r.output_tokens,
            reasoning_tokens: r.reasoning_tokens,
            cache_write_long_tokens: r.cache_write_long_tokens,
            web_searches: r.web_searches,
            web_fetches: r.web_fetches,
            client_web_fetches: r.client_web_fetches,
            client_agent: r.client_agent,
            client,
            user_id: r.user_id,
            member_id: r.member_id,
            cost: r.cost,
            upstream_cost: None,
            upstream_cost_ratio_ppm: None,
            original_charge: r
                .original_charge
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok()),
            service_tier: r.service_tier,
            usage_estimated: r.usage_estimated,
            request_id: r.request_id,
            origin: r.origin.as_str(),
            approval: None,
            route: None,
        }
    }
}

/// Usage for one model over the requested period.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelUsageView {
    model: String,
    requests: u64,
    /// Requests that got an error status or did not complete.
    failed: u64,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    /// micro-USD charged.
    cost: i64,
}

impl From<ModelUsage> for ModelUsageView {
    fn from(u: ModelUsage) -> Self {
        Self {
            model: u.model,
            requests: u.requests,
            failed: u.failed,
            input_tokens: u.input_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
            cost: u.cost,
        }
    }
}

/// Parses `a=1&b=x` into pairs. Values are not percent-decoded: every
/// parameter here is a number or a model name, and a model name with
/// reserved characters must be sent encoded and compared encoded.
fn params(q: Option<&str>) -> Vec<(&str, &str)> {
    q.unwrap_or_default()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .collect()
}

fn int(pairs: &[(&str, &str)], name: &str) -> Result<Option<i64>, AdminError> {
    pairs
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| {
            v.parse()
                .map_err(|_| AdminError::BadRequest(format!("`{name}` must be an integer")))
        })
        .transpose()
}

/// The filters both log views take, before the caller's scope.
fn query_of(p: &[(&str, &str)]) -> Result<LogQuery, AdminError> {
    let failed = match p.iter().find(|(k, _)| *k == "outcome").map(|(_, v)| *v) {
        None | Some("") => None,
        Some("failed") => Some(true),
        Some("ok") => Some(false),
        Some(o) => {
            return Err(AdminError::BadRequest(format!(
                "`outcome` must be failed or ok, not `{o}`"
            )));
        }
    };
    let origin = match p.iter().find(|(k, _)| *k == "origin").map(|(_, v)| *v) {
        None | Some("") => None,
        Some("client") => Some(Origin::Client),
        Some("test") => Some(Origin::Test),
        Some("probe") => Some(Origin::Probe),
        Some(_) => {
            return Err(AdminError::BadRequest(
                "`origin` must be client, test or probe".into(),
            ));
        }
    };
    let numbers = |name: &str| {
        p.iter()
            .filter(|(k, _)| *k == name)
            .filter(|(_, v)| !v.is_empty())
            .map(|(_, v)| {
                v.parse()
                    .map_err(|_| AdminError::BadRequest(format!("`{name}` must be an integer")))
            })
            .collect::<Result<Vec<i64>, _>>()
    };
    let status = numbers("status")?
        .into_iter()
        .map(|s| {
            u16::try_from(s)
                .map_err(|_| AdminError::BadRequest("`status` must be an HTTP status".into()))
        })
        .collect::<Result<_, _>>()?;
    Ok(LogQuery {
        before_id: int(p, "before")?,
        api_key_id: int(p, "api_key")?,
        upstream_id: int(p, "upstream")?,
        group_id: int(p, "group")?,
        // Compared encoded, like the name the relay records (see `params`).
        model: p
            .iter()
            .filter(|(k, v)| *k == "model" && !v.is_empty())
            .map(|(_, v)| (*v).to_owned())
            .collect(),
        account_id: numbers("account")?,
        member_id: int(p, "member")?,
        failed,
        origin,
        status,
        since_ms: int(p, "since")?,
        until_ms: int(p, "until")?,
        request_id: p
            .iter()
            .find(|(k, _)| *k == "request_id")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
        limit: int(p, "limit")?.map_or(100, |n| u32::try_from(n).unwrap_or(0)),
    })
}

/// Narrows `q` to `scope`: filters the caller asked for stay, but never
/// reach past what they may see.
fn scoped(mut q: LogQuery, scope: LogScope) -> LogQuery {
    match scope {
        LogScope::All => {}
        LogScope::Account(a) => q.account_id = vec![a],
        LogScope::Member { account, member } => {
            q.account_id = vec![account];
            q.member_id = Some(member);
        }
    }
    q
}

/// `GET /api/admin/logs?before=&api_key=&upstream=&group=&model=&account=&member=&outcome=&origin=&status=&since=&until=&limit=`:
/// every request, for the platform. `model`, `account` and `status` may
/// repeat: any of them.
pub(super) async fn list(
    who: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<impl IntoResponse, AdminError> {
    let p = params(q.as_deref());
    let query = scoped(query_of(&p)?, LogScope::All);
    let rows = st.request_logs().list(&query).await.map_err(store_error)?;
    let ids: Vec<_> = rows
        .iter()
        .filter_map(|row| row.approval_id.as_deref())
        .collect();
    let approvals = match st.spend_logs().approval_summaries(&ids).await {
        Ok(approvals) => approvals,
        Err(error) => {
            tracing::warn!(%error, "loading request log approval details failed");
            Default::default()
        }
    };
    let show_upstream_cost = who.require_owner().is_ok();
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            rows.into_iter()
                .map(|r| {
                    let upstream_cost = r.upstream_cost;
                    let ratio = r.upstream_cost_ratio_ppm;
                    let approval = r
                        .approval_id
                        .as_ref()
                        .and_then(|id| approvals.get(id))
                        .and_then(|payload| serde_json::from_str(payload).ok());
                    let route = r
                        .route_trace
                        .as_deref()
                        .and_then(|trace| serde_json::from_str(trace).ok());
                    let mut row = RequestLog::from(r);
                    row.route = route;
                    row.approval = approval;
                    if show_upstream_cost {
                        row.upstream_cost = upstream_cost;
                        row.upstream_cost_ratio_ppm = ratio;
                    }
                    row
                })
                .collect::<Vec<_>>(),
        ),
    ))
}

/// `GET /api/admin/portal/logs`, with the same filters: a customer
/// member's requests as their role reaches: their own for a member, the
/// account's for owners, admins and viewers.
/// Which upstream served a request is the platform's business
/// and is left out.
pub(super) async fn portal_list(
    me: Customer,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<RequestLog>>, AdminError> {
    let p = params(q.as_deref());
    let mut query = query_of(&p)?;
    query.upstream_id = None;
    query.group_id = None;
    let query = scoped(
        query,
        fastllm_core::access::log_scope(me.role, me.kind, me.account, me.id),
    );
    let rows = st.request_logs().list(&query).await.map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|r| RequestLog {
                upstream_id: None,
                upstream_name: None,
                upstream_protocol: None,
                attempts: 0,
                hops: 0,
                ..RequestLog::from(r)
            })
            .collect(),
    ))
}

/// How many requests in the range had one model and one status.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct LogFacet {
    model: String,
    status: u16,
    count: i64,
}

fn facet_views(rows: Vec<fastllm_store::LogFacet>) -> Json<Vec<LogFacet>> {
    Json(
        rows.into_iter()
            .map(|f| LogFacet {
                model: f.model,
                status: f.status,
                count: f.count,
            })
            .collect(),
    )
}

/// `GET /api/admin/logs/facets?since=&until=&api_key=&upstream=&account=&member=`:
/// what the request log's model and status filters can offer over that
/// range, so the console shows only values that leave something. Its
/// model, status and outcome filters are ignored: the console applies
/// them itself.
pub(super) async fn facets(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<LogFacet>>, AdminError> {
    let query = scoped(query_of(&params(q.as_deref()))?, LogScope::All);
    let rows = st
        .request_logs()
        .facets(&query)
        .await
        .map_err(store_error)?;
    Ok(facet_views(rows))
}

/// `GET /api/admin/portal/logs/facets`: the same, within what the caller
/// may see of their account's requests.
pub(super) async fn portal_facets(
    me: Customer,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<LogFacet>>, AdminError> {
    let mut query = query_of(&params(q.as_deref()))?;
    query.upstream_id = None;
    query.group_id = None;
    let query = scoped(
        query,
        fastllm_core::access::log_scope(me.role, me.kind, me.account, me.id),
    );
    let rows = st
        .request_logs()
        .facets(&query)
        .await
        .map_err(store_error)?;
    Ok(facet_views(rows))
}

/// An account, as the request log's account filter offers it.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct LogAccountView {
    id: i64,
    name: String,
    /// `personal` or `team`.
    kind: String,
    /// Requests it paid for in the range asked about.
    requests: i64,
}

/// `GET /api/admin/logs/accounts?name=&since=&until=&offset=&limit=`:
/// customer accounts whose name contains `name`, the busiest in that
/// range first, a page (20 by default) at a time: the account filter
/// searches and scrolls here rather than loading every account.
pub(super) async fn log_accounts(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<LogAccountView>>, AdminError> {
    let p = params(q.as_deref());
    let rows = st
        .request_logs()
        .accounts(
            &st.spend_logs(),
            int(&p, "since")?,
            int(&p, "until")?,
            decoded(&p, "name").as_deref(),
            int(&p, "offset")?.map_or(0, |n| u32::try_from(n).unwrap_or(0)),
            int(&p, "limit")?.map_or(20, |n| u32::try_from(n).unwrap_or(0)),
        )
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|a| LogAccountView {
                id: a.id,
                name: a.name,
                kind: a.kind,
                requests: a.requests,
            })
            .collect(),
    ))
}

/// `GET /api/admin/usage?hours=24&api_key=`: totals per model over the last
/// `hours` (default 24, at most 31 days).
pub(super) async fn usage(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<ModelUsageView>>, AdminError> {
    let p = params(q.as_deref());
    let hours = int(&p, "hours")?.unwrap_or(24).clamp(1, 31 * 24);
    let since = fastllm_core::clock::unix_millis() - hours * 3_600_000;
    let rows = st
        .request_logs()
        .usage_by_model(since, int(&p, "api_key")?.map(UsageSubject::ApiKey))
        .await
        .map_err(store_error)?;
    Ok(Json(rows.into_iter().map(ModelUsageView::from).collect()))
}

/// Median and 95th percentile milliseconds; `null` with nothing to
/// measure.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct LatencyView {
    first_byte_p50: Option<u32>,
    first_byte_p95: Option<u32>,
    duration_p50: Option<u32>,
    duration_p95: Option<u32>,
}

impl From<Latency> for LatencyView {
    fn from(l: Latency) -> Self {
        Self {
            first_byte_p50: l.first_byte_p50,
            first_byte_p95: l.first_byte_p95,
            duration_p50: l.duration_p50,
            duration_p95: l.duration_p95,
        }
    }
}

/// One model's share of a usage report.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelUsageReport {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    usage: ModelUsageView,
    latency: LatencyView,
}

/// Response of `GET /api/admin/{api-keys,upstreams,users}/{id}/usage`: one
/// API key's, upstream's or account's requests.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UsageReportView {
    /// Hours covered, as asked (at most 31 days).
    hours: i64,
    /// `YYYY-MM-DD` in the gateway's time zone.
    today: String,
    /// Busiest model first.
    models: Vec<ModelUsageReport>,
    /// Per day and model, oldest first.
    days: Vec<DailyUsageView>,
    /// Over every model.
    latency: LatencyView,
    /// Requests the latencies are measured over: the newest, at most
    /// [`LATENCY_SAMPLE`].
    sampled: u64,
    /// Days of request logs kept (the `log_retention_days` setting; 0:
    /// forever): a longer period shows only what is kept.
    retention_days: u32,
}

/// Latencies are measured over at most this many of the newest requests.
pub(crate) const LATENCY_SAMPLE: u32 = 100_000;

/// `GET /api/admin/api-keys/{id}/usage?hours=168`: one API key's usage over
/// the last `hours` (default a week, at most 31 days), from its request
/// logs.
pub(super) async fn api_key_usage(
    _: Admin,
    State(st): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Json<UsageReportView>, AdminError> {
    // Unknown API keys are a 404, not an empty report.
    if !st.api_keys().exists(id).await.map_err(store_error)? {
        return Err(AdminError::NotFound(format!("API key {id}")));
    }
    report(&st, UsageSubject::ApiKey(id), q.as_deref()).await
}

/// `GET /api/admin/upstreams/{id}/usage?hours=168`: the requests one
/// upstream served, as for an API key.
pub(super) async fn upstream_usage(
    _: Admin,
    State(st): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Json<UsageReportView>, AdminError> {
    let known = st.upstreams().load().await.map_err(store_error)?;
    if !known.iter().any(|c| c.id == id) {
        return Err(AdminError::NotFound(format!("upstream {id}")));
    }
    report(&st, UsageSubject::Upstream(id), q.as_deref()).await
}

/// `GET /api/admin/users/{id}/usage?hours=168`: the requests billed to one
/// account, as for an API key.
pub(super) async fn account_usage(
    _: Admin,
    State(st): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Json<UsageReportView>, AdminError> {
    st.accounts().user(id).await.map_err(store_error)?;
    report(&st, UsageSubject::Account(id), q.as_deref()).await
}

/// `subject`'s usage, for other modules' usage endpoints.
pub(super) async fn subject_report(
    st: &AppState,
    subject: UsageSubject,
    q: Option<&str>,
) -> Result<Json<UsageReportView>, AdminError> {
    report(st, subject, q).await
}

/// `subject`'s usage over the last `hours` of the query (default a week,
/// at most 31 days).
async fn report(
    st: &AppState,
    subject: UsageSubject,
    q: Option<&str>,
) -> Result<Json<UsageReportView>, AdminError> {
    let p = params(q);
    let hours = int(&p, "hours")?.unwrap_or(7 * 24).clamp(1, 31 * 24);
    let tz = st.time_zone();
    let since = fastllm_core::clock::unix_millis() - hours * 3_600_000;
    let r = st
        .request_logs()
        .usage_report(subject, since, tz.local_minus_utc(), LATENCY_SAMPLE)
        .await
        .map_err(store_error)?;
    let mut latency = r.latency;
    Ok(Json(UsageReportView {
        hours,
        today: chrono::Utc::now()
            .with_timezone(&tz)
            .date_naive()
            .to_string(),
        models: r
            .models
            .into_iter()
            .map(|m| ModelUsageReport {
                latency: latency.remove(&m.model).unwrap_or_default().into(),
                usage: m.into(),
            })
            .collect(),
        days: r.days.into_iter().map(DailyUsageView::from).collect(),
        latency: r.overall.into(),
        sampled: r.sampled,
        retention_days: st.log_retention_days(),
    }))
}

/// Usage of one model on one day.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct DailyUsageView {
    /// `YYYY-MM-DD` in the gateway's time zone (the `time_zone` setting).
    day: String,
    model: String,
    requests: u64,
    /// Requests that got an error status or did not complete.
    failed: u64,
    /// Every token: input, output, cache reads and writes, reasoning.
    tokens: u64,
    /// micro-USD charged.
    cost: i64,
}

impl From<DailyUsage> for DailyUsageView {
    fn from(u: DailyUsage) -> Self {
        Self {
            day: u.day,
            model: u.model,
            requests: u.requests,
            failed: u.failed,
            tokens: u.tokens,
            cost: u.cost,
        }
    }
}

/// Response of the daily usage routes: rows for each day with any use,
/// oldest first, and today's date, so the chart knows where it ends.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct DailyUsageReport {
    /// `YYYY-MM-DD` in the gateway's time zone.
    today: String,
    days: Vec<DailyUsageView>,
}

/// Days since a usage report starts: a year and a day, so the
/// overview's heatmap fills 53 weeks and a period can be compared with
/// the one before it.
const MAX_DAYS: i64 = 400;

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UsageBucketView {
    bucket: i64,
    model: String,
    key: Option<i64>,
    requests: i64,
    cost: i64,
    cached: i64,
    input: i64,
    output: i64,
}

pub(super) async fn usage_buckets(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<UsageBucketView>>, AdminError> {
    use chrono::TimeZone as _;
    let p = params(q.as_deref());
    let tz = st.time_zone();
    let date = |name| {
        decoded(&p, name)
            .and_then(|v| v.parse::<chrono::NaiveDate>().ok())
            .and_then(|d| tz.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).single())
            .map(|d| d.timestamp_millis())
            .ok_or_else(|| AdminError::BadRequest(format!("invalid {name}")))
    };
    let since = date("from")?;
    let until = date("to")? + 86_400_000;
    if !(1..=90 * 86_400_000_i64).contains(&(until - since)) {
        return Err(AdminError::BadRequest(
            "expected a range of 1 to 90 days".into(),
        ));
    }
    let rows = st
        .request_logs()
        .usage_buckets(fastllm_store::UsageWindow {
            since,
            until,
            hourly: until - since == 86_400_000,
            project: int(&p, "project")?,
            key: int(&p, "api_key")?,
            by_key: decoded(&p, "by").as_deref() == Some("key"),
        })
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(bucket, model, key, requests, cost, cached, input, output)| UsageBucketView {
                    bucket,
                    model,
                    key,
                    requests,
                    cost,
                    cached,
                    input,
                    output,
                },
            )
            .collect(),
    ))
}

async fn daily(
    st: &AppState,
    p: &[(&str, &str)],
    account: Option<i64>,
) -> Result<DailyUsageReport, AdminError> {
    let days = int(p, "days")?.unwrap_or(365).clamp(1, MAX_DAYS);
    let tz = st.time_zone();
    let now = chrono::Utc::now().with_timezone(&tz);
    let start = now.date_naive() - chrono::Days::new(u64::try_from(days - 1).unwrap_or(0));
    // Midnight local time on the first day, as UTC milliseconds.
    let since = start
        .and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(tz).single())
        .map_or(0, |t| t.timestamp_millis());
    let rows = st
        .request_logs()
        .daily_usage(since, tz.local_minus_utc(), account)
        .await
        .map_err(store_error)?;
    Ok(DailyUsageReport {
        today: now.date_naive().to_string(),
        days: rows.into_iter().map(DailyUsageView::from).collect(),
    })
}

/// `GET /api/admin/usage/daily?days=365&account=`: usage per day and
/// model over the last `days` (at most 400), kept after request logs
/// are pruned. Every account's unless `account` names one.
pub(super) async fn usage_daily(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<DailyUsageReport>, AdminError> {
    let p = params(q.as_deref());
    let account = int(&p, "account")?;
    Ok(Json(daily(&st, &p, account).await?))
}

/// `GET /api/admin/portal/usage/daily?days=365`: the same for the
/// account the member acts in. Only those who see the whole account's
/// spend (owners, admins, viewers); a member sees their own requests in
/// the logs instead.
pub(super) async fn portal_usage_daily(
    me: Customer,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<DailyUsageReport>, AdminError> {
    me.require(fastllm_core::access::PortalAction::SeeAllApiKeys)?;
    let p = params(q.as_deref());
    Ok(Json(daily(&st, &p, Some(me.account)).await?))
}

/// One audited administrative action.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AuditEntryView {
    id: i64,
    /// Unix milliseconds.
    created_at: i64,
    /// `session`, `access_token`, `cli` or `anonymous`; `admin_token` in
    /// entries from before the shared admin token was removed.
    actor: &'static str,
    /// For `session`: a prefix of the login id; for `access_token`: its
    /// name.
    actor_detail: Option<String>,
    /// The member signed in, when there was one.
    member: Option<AuditMember>,
    /// The tool: `web`, `cli`, `api` or `unknown`.
    source: &'static str,
    /// The program and machine: a User-Agent, or `user@host` for the CLI.
    client: Option<String>,
    ip: Option<String>,
    /// e.g. `api_key.create`, `group.update`, `session.login_failed`.
    action: String,
    object_type: String,
    object_id: Option<i64>,
    /// What the object was called, from its snapshot (a name, a model or a
    /// username), so a deleted one still reads well; `null` when unknown.
    object_name: Option<String>,
    /// The object before the change; `null` for a create.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    before: Option<serde_json::Value>,
    /// The object after the change; `null` for a delete.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    after: Option<serde_json::Value>,
    /// The fields an update changed, in field order; empty otherwise.
    changes: Vec<AuditChange>,
}

/// A member as named in the audit log.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AuditMember {
    id: i64,
    username: String,
}

/// One field an audited update changed.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AuditChange {
    field: String,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    from: serde_json::Value,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    to: serde_json::Value,
}

impl From<fastllm_store::AuditRecord> for AuditEntryView {
    fn from(r: fastllm_store::AuditRecord) -> Self {
        use fastllm_store::Actor;
        let (actor, actor_detail) = match r.actor {
            Actor::AdminToken => ("admin_token", None),
            Actor::Session(id) => ("session", Some(id)),
            Actor::Cli => ("cli", None),
            Actor::AccessToken(name) => ("access_token", Some(name)),
            Actor::Anonymous => ("anonymous", None),
        };
        Self {
            id: r.id,
            created_at: r.created_at,
            actor,
            actor_detail,
            member: r.member.map(|(id, username)| AuditMember { id, username }),
            source: r.source.as_str(),
            client: r.client,
            ip: r.ip,
            action: r.action,
            object_name: name_of(r.after.as_ref()).or_else(|| name_of(r.before.as_ref())),
            object_type: r.object_type,
            object_id: r.object_id,
            before: r.before,
            after: r.after,
            changes: r
                .changes
                .into_iter()
                .map(|c| AuditChange {
                    field: c.field,
                    from: c.from,
                    to: c.to,
                })
                .collect(),
        }
    }
}

/// An object's name in a snapshot.
fn name_of(v: Option<&serde_json::Value>) -> Option<String> {
    let v = v?;
    ["name", "model", "username"]
        .iter()
        .find_map(|k| v.get(*k).and_then(serde_json::Value::as_str))
        .map(str::to_owned)
}

/// Percent-decodes a query value (`+` is a space), for free text.
fn decoded(pairs: &[(&str, &str)], name: &str) -> Option<String> {
    let raw = pairs.iter().find(|(k, _)| *k == name)?.1;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned()).filter(|s| !s.trim().is_empty())
}

/// Every value of `name` (`?type=a&type=b`), decoded.
fn all_of(pairs: &[(&str, &str)], name: &str) -> Vec<String> {
    pairs
        .iter()
        .filter(|(k, _)| *k == name)
        .filter_map(|&pair| decoded(&[pair], name))
        .collect()
}

/// The audit filters a request names.
fn audit_query(p: &[(&str, &str)]) -> Result<fastllm_store::AuditQuery, AdminError> {
    let members = all_of(p, "member")
        .iter()
        .map(|m| {
            m.parse()
                .map_err(|_| AdminError::BadRequest("`member` must be an integer".into()))
        })
        .collect::<Result<_, _>>()?;
    Ok(fastllm_store::AuditQuery {
        before_id: int(p, "before")?,
        object_type: all_of(p, "type"),
        object_id: int(p, "id")?,
        action: all_of(p, "action"),
        member_id: members,
        source: all_of(p, "source"),
        since_ms: int(p, "since")?,
        until_ms: int(p, "until")?,
        search: decoded(p, "q"),
        limit: int(p, "limit")?.map_or(100, |n| u32::try_from(n).unwrap_or(0)),
    })
}

/// `GET /api/admin/audit?before=&type=&id=&action=&member=&source=&since=&until=&q=&limit=`.
/// `type`, `action`, `member` and `source` may repeat: any of them.
pub(super) async fn audit_list(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<AuditEntryView>>, AdminError> {
    let p = params(q.as_deref());
    let query = audit_query(&p)?;
    let rows = st.audit_log().list(&query).await.map_err(store_error)?;
    Ok(Json(rows.into_iter().map(AuditEntryView::from).collect()))
}

/// Fields of an account's snapshot that are the platform's own notes, not
/// the team's business: kept out of the history the portal shows.
const PLATFORM_FIELDS: [&str; 2] = ["remark", "tags"];

/// An account's audit entries, newest first, a page at a time
/// (`?before=&limit=`). For the portal (`for_team`), without what is the
/// platform's: who on its staff did it and from where, and its own notes
/// on the account.
pub(super) async fn account_history(
    st: &AppState,
    account: i64,
    q: Option<&str>,
    for_team: bool,
) -> Result<Vec<AuditEntryView>, AdminError> {
    let p = params(q);
    let rows = st
        .audit_log()
        .list(&fastllm_store::AuditQuery {
            object_type: vec!["user".into()],
            object_id: Some(account),
            before_id: int(&p, "before")?,
            limit: int(&p, "limit")?.map_or(100, |n| u32::try_from(n).unwrap_or(0)),
            ..Default::default()
        })
        .await
        .map_err(store_error)?;
    if !for_team {
        return Ok(rows.into_iter().map(AuditEntryView::from).collect());
    }
    // A platform member's name and address are the platform's; the
    // team's own people it already knows.
    let staff: std::collections::HashSet<i64> = st
        .members()
        .list(None)
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|m| m.platform)
        .map(|m| m.id)
        .collect();
    let mut out = Vec::new();
    for r in rows {
        let mut v = AuditEntryView::from(r);
        v.changes
            .retain(|c| !PLATFORM_FIELDS.contains(&c.field.as_str()));
        for snap in [v.before.as_mut(), v.after.as_mut()].into_iter().flatten() {
            if let Some(o) = snap.as_object_mut() {
                for k in PLATFORM_FIELDS {
                    o.remove(k);
                }
            }
        }
        // An update of only the platform's notes says nothing to the team.
        if v.action == "user.update" && v.changes.is_empty() {
            continue;
        }
        if v.member.as_ref().is_none_or(|m| staff.contains(&m.id)) {
            v.member = None;
            v.ip = None;
            v.client = None;
        }
        v.actor_detail = None;
        out.push(v);
    }
    Ok(out)
}

/// One combination of object type, action and source in the audit log,
/// with how many entries have it.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AuditFacet {
    object_type: String,
    action: String,
    /// `web`, `cli`, `api` or `unknown`.
    source: &'static str,
    count: i64,
}

/// `GET /api/admin/audit/facets?since=&until=&q=&member=`: what the audit
/// log's filters can offer over that time, search and people, so the
/// console shows only values that leave something. Its type, action and
/// source filters are ignored: the console applies them itself.
pub(super) async fn audit_facets(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<AuditFacet>>, AdminError> {
    let p = params(q.as_deref());
    let query = audit_query(&p)?;
    let rows = st.audit_log().groups(&query).await.map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|g| AuditFacet {
                object_type: g.object_type,
                action: g.action,
                source: g.source.as_str(),
                count: g.count,
            })
            .collect(),
    ))
}

/// Someone with entries in the audit log.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AuditActorView {
    id: i64,
    username: String,
    /// Their entries in the range asked about.
    count: i64,
}

/// `GET /api/admin/audit/actors?name=&since=&until=&offset=&limit=`: people with
/// entries in that range whose name contains `name`, most active first,
/// 20 by default: the operator filter searches here rather than listing
/// everyone.
pub(super) async fn audit_actors(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<AuditActorView>>, AdminError> {
    let p = params(q.as_deref());
    let rows = st
        .audit_log()
        .actors(
            int(&p, "since")?,
            int(&p, "until")?,
            decoded(&p, "name").as_deref(),
            int(&p, "offset")?.map_or(0, |n| u32::try_from(n).unwrap_or(0)),
            int(&p, "limit")?.map_or(20, |n| u32::try_from(n).unwrap_or(0)),
        )
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|a| AuditActorView {
                id: a.member_id,
                username: a.name,
                count: a.count,
            })
            .collect(),
    ))
}
