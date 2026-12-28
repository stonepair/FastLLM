//! Request logs: one row per relay request (SQLite migration 0007).
//!
//! Rows are written in batches by the caller ([`RequestLogs::insert`]
//! takes many at once, in one transaction); reads serve the admin API.
//! The usage reports over them are in [`usage`].

mod approvals;
mod backfill;
pub(crate) mod capacity;
mod clickhouse;
mod delivery;
mod destination;
mod history_import;
mod hourly;
pub(crate) mod outbox;
mod outbox_operations;
pub(crate) mod retention;
pub(crate) mod routing;
mod segments;
pub(crate) mod spend;
mod usage;

pub use capacity::LogOutboxCapacity;
pub use clickhouse::ClickHouseLogs;
pub use delivery::{LogDeliveryBatch, LogDeliveryObservation, RequestLogDeliveryWorker};
pub use destination::LogDestination;
pub use history_import::RequestLogHistoryCopy;
pub(crate) use hourly::{reverse_local_placeholder, write_hourly_deltas};
pub use outbox::{ClaimedLogEvent, LogEventVersion, RequestLogOutbox};
pub use outbox_operations::{FailedLogEvent, LogOutboxStatus, LogRetry};
pub(crate) use spend::{remove_spend_placeholder, write_spend_deltas};

pub use usage::{
    ApiKeyUsage, DailyUsage, GroupUsage, Latency, ModelUsage, SpendBy, SpendRow, SpendScope,
    UpstreamModelUsage, UpstreamUsage, UpstreamUsageReport, UsageBucket, UsageReport, UsageSubject,
    UsageWindow,
};

use sqlx::Connection;
use sqlx::{ColumnIndex, Database, Decode, Encode, QueryBuilder, Row, Sqlite, Type};

use crate::error::StoreError;
use crate::query::{Dialect, contains_pattern, push_contains};
use crate::repository::{RepositoryPool, with_db};
use retention::with_log_read;
use routing::log_source;

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Outcome {
    /// The upstream's response was delivered in full.
    Complete,
    /// The upstream broke off mid-response.
    UpstreamError,
    /// The client disconnected before the end.
    ClientGone,
    /// The gateway answered itself (no route, upstream unreachable, ...).
    GatewayError,
}

impl Outcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::UpstreamError => "upstream_error",
            Self::ClientGone => "client_gone",
            Self::GatewayError => "gateway_error",
        }
    }

    fn from_name(s: &str) -> Self {
        match s {
            "complete" => Self::Complete,
            "upstream_error" => Self::UpstreamError,
            "client_gone" => Self::ClientGone,
            _ => Self::GatewayError,
        }
    }
}

/// Who sent a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Origin {
    /// A client, through the relay.
    #[default]
    Client,
    /// An admin testing an upstream's model.
    Test,
    /// The gateway, checking a key whose cooldown ended.
    Probe,
}

impl Origin {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Test => "test",
            Self::Probe => "probe",
        }
    }

    fn from_name(s: &str) -> Self {
        match s {
            "test" => Self::Test,
            "probe" => Self::Probe,
            _ => Self::Client,
        }
    }
}

/// One request, as logged.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestLogRecord {
    /// Assigned by the database; ignored on insert.
    pub id: i64,
    /// Unix milliseconds the request arrived.
    pub created_at: i64,
    pub api_key_id: Option<i64>,
    pub upstream_id: Option<i64>,
    pub upstream_name: Option<String>,
    pub model: String,
    pub protocol: String,
    pub upstream_protocol: Option<String>,
    pub status: u16,
    pub outcome: Outcome,
    pub stream: bool,
    pub attempts: u32,
    pub hops: u32,
    pub first_byte_ms: Option<u32>,
    pub duration_ms: u32,
    /// The gateway's own time before the last upstream send, in
    /// microseconds: upstream waits and backoff excluded.
    pub overhead_us: Option<u32>,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// The part of `cache_write_tokens` written with long retention.
    pub cache_write_long_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// The audio parts of `input_tokens` (cached included) and
    /// `output_tokens`.
    pub audio_input_tokens: u64,
    pub audio_output_tokens: u64,
    /// Web searches the upstream ran.
    pub web_searches: u64,
    /// Server-hosted and client-issued WebFetch calls.
    #[serde(default)]
    pub web_fetches: u64,
    #[serde(default)]
    pub client_web_fetches: u64,
    /// Legacy client label from rows written before `user_agent` was
    /// stored; later rows only carry the `claudeApproval` system marker.
    /// Client classification is derived from `user_agent` at read time.
    #[serde(default)]
    pub client_agent: Option<String>,
    /// Raw User-Agent as persisted (normalized, at most 512 bytes); `None`
    /// for rows written before it was stored.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Write-time classification hint (`claude_metadata` when the request
    /// carried Claude Code's `metadata.user_id`), used at read time.
    #[serde(default)]
    pub client_hint: Option<String>,
    /// Owner of the API key, when the request was billed.
    pub user_id: Option<i64>,
    /// The membership that made the API key, at the time of the request.
    pub member_id: Option<i64>,
    /// The project the request counted against.
    pub project_id: Option<i64>,
    pub org_id: Option<i64>,
    /// micro-USD charged; `None` when not billed.
    pub cost: Option<i64>,
    #[serde(default)]
    pub original_charge: Option<String>,
    /// Estimated upstream cost in micro-USD.
    pub upstream_cost: Option<i64>,
    /// The upstream cost multiplier, in parts per million, used for the estimate.
    pub upstream_cost_ratio_ppm: Option<i64>,
    /// Tier the request was billed at (`standard`, `flex`, `priority`,
    /// `ultrafast`, `fast`); `None` when not billed.
    pub service_tier: Option<String>,
    /// The upstream reported no usage; token counts are estimates.
    pub usage_estimated: bool,
    /// The request's id (see migration 0027); `None` for older rows and
    /// requests refused before one was given.
    pub request_id: Option<String>,
    pub origin: Origin,
    /// Gateway-generated correlation id for local tool approval.
    #[serde(default)]
    pub approval_id: Option<String>,
    /// Comma-delimited group IDs matched at routing time.
    #[serde(default)]
    pub route_groups: Option<String>,
    /// Serialized, bounded sequence of routing decisions.
    #[serde(default)]
    pub route_trace: Option<String>,
}

/// Which rows [`RequestLogs::list`] returns: newest first, optionally
/// before an id (for paging) and narrowed by API key, upstream or model.
#[derive(Debug, Clone, Default)]
pub struct LogQuery {
    pub before_id: Option<i64>,
    pub api_key_id: Option<i64>,
    pub upstream_id: Option<i64>,
    pub group_id: Option<i64>,
    /// Any of these models; empty for all.
    pub model: Vec<String>,
    /// Any of these paying accounts; empty for all.
    pub account_id: Vec<i64>,
    /// The member recorded with the request.
    pub member_id: Option<i64>,
    /// `Some(true)`: only failed requests; `Some(false)`: only complete.
    pub failed: Option<bool>,
    /// Any of these HTTP statuses; empty for all.
    pub status: Vec<u16>,
    /// Only the request with this id.
    pub request_id: Option<String>,
    /// Only requests from this source.
    pub origin: Option<Origin>,
    /// Unix milliseconds, `[since, until)`.
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    /// At most this many rows; clamped to 1..=1000.
    pub limit: u32,
}

/// How many requests in a range had one model and one status: what the
/// request log's filters can offer, and how much each would leave.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct LogFacet {
    pub model: String,
    pub status: u16,
    pub count: i64,
}

/// An account, with how many requests it paid for in a range: what the
/// request log's account filter offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogAccount {
    pub id: i64,
    pub name: String,
    /// `personal` or `team`.
    pub kind: String,
    pub requests: i64,
}

/// A list filter as SQL takes it: a JSON array, or `NULL` for "any".
pub(crate) fn any_of<T: serde::Serialize>(values: &[T]) -> Option<String> {
    (!values.is_empty()).then(|| serde_json::to_string(values).unwrap_or_default())
}

/// Request logs, hourly counters and usage reports shared by the database backends.
#[derive(Debug, Clone)]
pub struct RequestLogs {
    pool: RepositoryPool,
}

/// Keep batched log writes below SQLite's parameter limit.
pub(crate) const ROWS_PER_STATEMENT: usize = 500;

// Also used by offline backfill so the copy names every column explicitly.
pub(crate) const LOG_COLUMNS: &str = "created_at, api_key_id, upstream_id, upstream_name, \
    model, protocol, upstream_protocol, status, outcome, stream, attempts, hops, \
    first_byte_ms, duration_ms, overhead_us, input_tokens, cache_read_tokens, \
    cache_write_tokens, cache_write_long_tokens, output_tokens, reasoning_tokens, \
    audio_input_tokens, audio_output_tokens, web_searches, web_fetches, client_web_fetches, client_agent, \
    user_agent, client_hint, user_id, member_id, cost, service_tier, usage_estimated, request_id, origin, \
    project_id, org_id, upstream_cost, upstream_cost_ratio_ppm, original_charge, approval_id, route_groups, route_trace";

// Keep the column sequence and unit conversions shared across drivers.
macro_rules! write_log_rows {
    ($db:ty, $tx:expr, $rows:expr, $operation:expr) => {{
        $crate::request_logs::write_log_rows!($db, $tx, $rows, $operation, "request_logs", None);
    }};
    ($db:ty, $tx:expr, $rows:expr, $operation:expr, $table:expr, $first_id:expr) => {{
        let operation: Option<(&str, Option<i64>)> = $operation;
        let mut next_id: Option<i64> = $first_id;
        let explicit_id = next_id.is_some() || operation.is_some_and(|(_, id)| id.is_some());
        $crate::request_logs::write_log_rows!(
            $db,
            $tx,
            $rows,
            $table,
            operation.is_some(),
            explicit_id,
            |row| {
                let id = next_id.or(operation.and_then(|(_, id)| id));
                next_id = next_id.and_then(|id| id.checked_add(1));
                (row, operation.map(|(name, _)| name), id)
            }
        );
    }};
    ($db:ty, $tx:expr, $rows:expr, $table:expr, $has_operation:expr, $explicit_id:expr,
     |$item:ident| $fields:block) => {{
        for chunk in $rows.chunks($crate::request_logs::ROWS_PER_STATEMENT) {
            let mut q = sqlx::QueryBuilder::<$db>::new("INSERT INTO ");
            q.push($table)
                .push(" (")
                .push($crate::request_logs::LOG_COLUMNS);
            if $has_operation {
                q.push(", operation_id");
            }
            if $explicit_id {
                q.push(", id");
            }
            q.push(") ");
            q.push_values(chunk, |mut b, $item| {
                let (r, operation, id) = $fields;
                b.push_bind(r.created_at)
                    .push_bind(r.api_key_id)
                    .push_bind(r.upstream_id)
                    .push_bind(&r.upstream_name)
                    .push_bind(&r.model)
                    .push_bind(&r.protocol)
                    .push_bind(&r.upstream_protocol)
                    .push_bind(i64::from(r.status))
                    .push_bind(r.outcome.as_str())
                    .push_bind(r.stream)
                    .push_bind(i64::from(r.attempts))
                    .push_bind(i64::from(r.hops))
                    .push_bind(r.first_byte_ms.map(i64::from))
                    .push_bind(i64::from(r.duration_ms))
                    .push_bind(r.overhead_us.map(i64::from))
                    .push_bind($crate::request_logs::clamp(r.input_tokens))
                    .push_bind($crate::request_logs::clamp(r.cache_read_tokens))
                    .push_bind($crate::request_logs::clamp(r.cache_write_tokens))
                    .push_bind($crate::request_logs::clamp(r.cache_write_long_tokens))
                    .push_bind($crate::request_logs::clamp(r.output_tokens))
                    .push_bind($crate::request_logs::clamp(r.reasoning_tokens))
                    .push_bind($crate::request_logs::clamp(r.audio_input_tokens))
                    .push_bind($crate::request_logs::clamp(r.audio_output_tokens))
                    .push_bind($crate::request_logs::clamp(r.web_searches))
                    .push_bind($crate::request_logs::clamp(r.web_fetches))
                    .push_bind($crate::request_logs::clamp(r.client_web_fetches))
                    .push_bind(&r.client_agent)
                    .push_bind(&r.user_agent)
                    .push_bind(&r.client_hint)
                    .push_bind(r.user_id)
                    .push_bind(r.member_id)
                    .push_bind(r.cost)
                    .push_bind(&r.service_tier)
                    .push_bind(r.usage_estimated)
                    .push_bind(&r.request_id)
                    .push_bind(r.origin.as_str())
                    .push_bind(r.project_id)
                    .push_bind(r.org_id)
                    .push_bind(r.upstream_cost)
                    .push_bind(r.upstream_cost_ratio_ppm)
                    .push_bind(&r.original_charge)
                    .push_bind(&r.approval_id)
                    .push_bind(&r.route_groups)
                    .push_bind(&r.route_trace);
                if $has_operation {
                    b.push_bind(operation);
                }
                if $explicit_id {
                    b.push_bind(id);
                }
            });
            q.build()
                .persistent($table == "request_logs")
                .execute($tx)
                .await?;
        }
    }};
}
pub(crate) use write_log_rows;

// List and facet queries share these filters. Facets intentionally omit
// pagination and the dimensions that they count.
fn push_log_scope<Db: Database>(query: &mut QueryBuilder<Db>, filters: &LogQuery, dialect: Dialect)
where
    for<'a> i64: Encode<'a, Db> + Type<Db>,
    for<'a> String: Encode<'a, Db> + Type<Db>,
{
    for (condition, value) in [
        (" AND api_key_id = ", filters.api_key_id),
        (" AND upstream_id = ", filters.upstream_id),
        (" AND member_id = ", filters.member_id),
        (" AND created_at >= ", filters.since_ms),
        (" AND created_at < ", filters.until_ms),
    ] {
        if let Some(value) = value {
            query.push(condition).push_bind(value);
        }
    }
    if let Some(group) = filters.group_id {
        query
            .push(" AND route_groups LIKE ")
            .push_bind(format!("%,{group},%"));
    }
    if let Some(accounts) = any_of(&filters.account_id) {
        query.push(" AND user_id IN (");
        dialect.push_json_list(query, accounts, true);
        query.push(")");
    }
    if let Some(origin) = filters.origin {
        query
            .push(" AND origin = ")
            .push_bind(origin.as_str().to_owned());
    }
}

impl RequestLogs {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Writes the logs and updates their hourly counters in one transaction.
    ///
    /// # Errors
    /// Rolls back the batch if a database operation fails.
    pub async fn insert(&self, rows: &[RequestLogRecord]) -> Result<(), StoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        let ids = self.prepare_log_writes(rows.iter()).await?;
        match &self.pool {
            RepositoryPool::Sqlite(pool, monitor) => {
                let mut conn = monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                Self::insert_rows_in(&mut tx, rows, None, ids, None).await?;
                tx.commit().await?;
            }
            RepositoryPool::Postgres(pool, monitor) => {
                let mut conn = monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                crate::network::logs::insert_postgres(&mut tx, rows, None, ids, None).await?;
                tx.commit().await?;
            }
            RepositoryPool::Mysql(pool, monitor) => {
                let mut conn = monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                crate::network::logs::insert_mysql(&mut tx, rows, None, ids, None).await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }

    /// Writes best-effort diagnostics with IDs and billing counters owned by the business database.
    ///
    /// # Errors
    /// Returns an error on failure. A caller must not retry the whole call after a partial write.
    pub async fn insert_diagnostics_to(
        &self,
        target: &Self,
        rows: &[RequestLogRecord],
    ) -> Result<(), StoreError> {
        let Some(first) = self.reserve_delivery_ids(rows.len()).await? else {
            return Ok(());
        };
        let weekly = target.weekly_enabled().await?;
        if weekly {
            let starts = rows
                .iter()
                .map(|row| segments::Week::start_at(row.created_at))
                .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
            target.prepare_log_starts(starts).await?;
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = crate::repository::write_tx!(conn, dialect);
            write_spend_deltas!(Db, &mut *tx, rows, dialect);
            spend::write_spend_edges!(Db, &mut *tx, rows, None::<&str>);
            tx.commit().await?;
        });
        with_db!(&target.pool, |Db, conn, dialect| {
            let mut tx = crate::repository::write_tx!(conn, dialect);
            routing::write_routed_log_rows!(Db, &mut *tx, dialect, rows, None, Some(first), weekly);
            hourly::write_hourly_deltas!(Db, &mut *tx, dialect, rows);
            tx.commit().await?;
            Ok(())
        })
    }

    pub(crate) async fn insert_operation_in(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        row: &RequestLogRecord,
        operation: &str,
        log_id: Option<i64>,
        reserved: Option<i64>,
        event: Option<LogEventVersion>,
    ) -> Result<(), StoreError> {
        Self::insert_rows_in(
            tx,
            std::slice::from_ref(row),
            Some((operation, log_id)),
            reserved,
            event,
        )
        .await
    }

    async fn insert_rows_in(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        rows: &[RequestLogRecord],
        operation: Option<(&str, Option<i64>)>,
        reserved: Option<i64>,
        event: Option<LogEventVersion>,
    ) -> Result<(), StoreError> {
        outbox::write_delivery_rows!(
            Sqlite,
            &mut **tx,
            Dialect::Sqlite,
            rows,
            operation,
            reserved,
            event
        );
        if event.is_some() {
            spend::write_spend_edges!(Sqlite, &mut **tx, rows, operation.map(|(id, _)| id));
        } else {
            hourly::write_hourly_deltas!(Sqlite, &mut **tx, Dialect::Sqlite, rows);
        }
        write_spend_deltas!(Sqlite, &mut **tx, rows, Dialect::Sqlite);
        Ok(())
    }

    /// Rows matching `q`, newest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, q: &LogQuery) -> Result<Vec<RequestLogRecord>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = log_source!(Db, &mut *conn, dialect, q.since_ms, q.until_ms);
            let mut query = QueryBuilder::<Db>::new("SELECT * FROM ");
            query.push(source).push(" logs WHERE 1 = 1");
            push_log_scope(&mut query, q, dialect);
            if let Some(before) = q.before_id {
                query.push(" AND id < ").push_bind(before);
            }
            if let Some(failed) = q.failed {
                query
                    .push(" AND (status >= 400 OR outcome <> 'complete') = ")
                    .push_bind(failed);
            }
            if let Some(id) = &q.request_id {
                query.push(" AND request_id = ").push_bind(id);
            }
            for (column, values, numeric) in [
                ("model", any_of(&q.model), false),
                ("status", any_of(&q.status), true),
            ] {
                if let Some(values) = values {
                    query.push(" AND ").push(column).push(" IN (");
                    dialect.push_json_list(&mut query, values, numeric);
                    query.push(")");
                }
            }
            query
                .push(" ORDER BY id DESC LIMIT ")
                .push_bind(i64::from(q.limit.clamp(1, 1000)));
            let rows = query
                .build()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            rows.iter().map(record).collect()
        })
    }

    /// Customer accounts sorted by requests in the given interval, then by name.
    /// Accounts without requests are included.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn accounts(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<LogAccount>, StoreError> {
        self.accounts_with_counts(since_ms, until_ms, name, offset, limit, None)
            .await
    }

    async fn accounts_with_counts(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        name: Option<&str>,
        offset: u32,
        limit: u32,
        counts: Option<String>,
    ) -> Result<Vec<LogAccount>, StoreError> {
        let pattern = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(contains_pattern);
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT u.id, u.name, u.kind, coalesce(r.n, 0) AS n FROM users u LEFT JOIN (",
            );
            if let Some(counts) = counts {
                match dialect {
                    Dialect::Sqlite => {
                        query.push("SELECT json_extract(value, '$[0]') AS user_id, json_extract(value, '$[1]') AS n FROM json_each(")
                            .push_bind(counts).push(")");
                    }
                    Dialect::Postgres => {
                        query.push("SELECT (value->>0)::bigint AS user_id, (value->>1)::bigint AS n FROM jsonb_array_elements(")
                            .push_bind(counts).push("::jsonb) AS counts(value)");
                    }
                    Dialect::Mysql => {
                        query.push("SELECT user_id, n FROM JSON_TABLE(").push_bind(counts)
                            .push(", '$[*]' COLUMNS (user_id BIGINT PATH '$[0]', n BIGINT PATH '$[1]')) counts");
                    }
                }
            } else {
                let source = log_source!(Db, &mut *conn, dialect, since_ms, until_ms);
                query
                    .push("SELECT user_id, count(*) AS n FROM ")
                    .push(source)
                    .push(" logs WHERE user_id IS NOT NULL");
                if let Some(since) = since_ms {
                    query.push(" AND created_at >= ").push_bind(since);
                }
                if let Some(until) = until_ms {
                    query.push(" AND created_at < ").push_bind(until);
                }
                query.push(" GROUP BY user_id");
            }
            query.push(") r ON r.user_id = u.id WHERE NOT u.platform");
            if let Some(pattern) = &pattern {
                query.push(" AND ");
                push_contains(&mut query, "u.name", pattern);
            }
            query
                .push(" ORDER BY n DESC, u.name, u.id LIMIT ")
                .push_bind(i64::from(limit.clamp(1, 100)))
                .push(" OFFSET ")
                .push_bind(i64::from(offset));
            let rows: Vec<(i64, String, String, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(|(id, name, kind, requests)| LogAccount {
                    id,
                    name,
                    kind,
                    requests,
                })
                .collect())
        })
    }

    /// Counts rows by model and status for the time range and caller filters.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn facets(&self, q: &LogQuery) -> Result<Vec<LogFacet>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = log_source!(Db, &mut *conn, dialect, q.since_ms, q.until_ms);
            let mut query = QueryBuilder::<Db>::new("SELECT model, status, count(*) FROM ");
            query.push(source).push(" logs WHERE 1 = 1");
            push_log_scope(&mut query, q, dialect);
            query.push(" GROUP BY model, status");
            let rows: Vec<(String, i64, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(|(model, status, count)| LogFacet {
                    model,
                    status: u16::try_from(status).unwrap_or(0),
                    count,
                })
                .collect())
        })
    }

    /// Deletes up to `batch` logs older than the supplied millisecond cutoff.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune(&self, cutoff_ms: i64, batch: u32) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = conn.begin().await?;
            let deleted = routing::prune_request_log_rows!(Db, &mut *tx, dialect, cutoff_ms, batch);
            tx.commit().await?;
            Ok(deleted)
        })
    }
}

#[derive(Default)]
pub(crate) struct HourlyDelta {
    pub(crate) requests: i64,
    pub(crate) failed: i64,
    pub(crate) input: i64,
    pub(crate) output: i64,
    pub(crate) other: i64,
    pub(crate) cost: i64,
}
pub(crate) fn hourly_deltas(
    rows: &[RequestLogRecord],
) -> std::collections::BTreeMap<(i64, &str, i64), HourlyDelta> {
    let mut sums: std::collections::BTreeMap<_, HourlyDelta> = std::collections::BTreeMap::new();
    for r in rows {
        let hour = r.created_at.div_euclid(3_600_000) * 3600;
        let s = sums
            .entry((hour, r.model.as_str(), r.user_id.unwrap_or(0)))
            .or_default();
        s.requests += 1;
        s.failed += i64::from(r.status >= 400 || r.outcome != Outcome::Complete);
        s.input = s.input.saturating_add(clamp(r.input_tokens));
        s.output = s.output.saturating_add(clamp(r.output_tokens));
        s.other = s.other.saturating_add(clamp(
            r.cache_read_tokens
                .saturating_add(r.cache_write_tokens)
                .saturating_add(r.reasoning_tokens),
        ));
        s.cost = s.cost.saturating_add(r.cost.unwrap_or(0));
    }
    sums
}

pub(crate) fn clamp(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub(crate) fn record<R: Row>(r: &R) -> Result<RequestLogRecord, StoreError>
where
    for<'a> &'a str: ColumnIndex<R>,
    for<'a> &'a str: Decode<'a, R::Database> + Type<R::Database>,
    for<'a> i64: Decode<'a, R::Database> + Type<R::Database>,
    for<'a> Option<i64>: Decode<'a, R::Database> + Type<R::Database>,
    for<'a> bool: Decode<'a, R::Database> + Type<R::Database>,
    for<'a> String: Decode<'a, R::Database> + Type<R::Database>,
    for<'a> Option<String>: Decode<'a, R::Database> + Type<R::Database>,
{
    let u = |c: &str| {
        r.try_get::<i64, _>(c)
            .map(|n| u64::try_from(n).unwrap_or(0))
    };
    let u32_of = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
    Ok(RequestLogRecord {
        id: r.try_get("id")?,
        created_at: r.try_get("created_at")?,
        api_key_id: r.try_get("api_key_id")?,
        upstream_id: r.try_get("upstream_id")?,
        upstream_name: r.try_get("upstream_name")?,
        model: r.try_get("model")?,
        protocol: r.try_get("protocol")?,
        upstream_protocol: r.try_get("upstream_protocol")?,
        status: u16::try_from(r.try_get::<i64, _>("status")?).unwrap_or(0),
        outcome: Outcome::from_name(r.try_get("outcome")?),
        stream: r.try_get("stream")?,
        attempts: u32_of(r.try_get("attempts")?),
        hops: u32_of(r.try_get("hops")?),
        first_byte_ms: r.try_get::<Option<i64>, _>("first_byte_ms")?.map(u32_of),
        duration_ms: u32_of(r.try_get("duration_ms")?),
        overhead_us: r.try_get::<Option<i64>, _>("overhead_us")?.map(u32_of),
        input_tokens: u("input_tokens")?,
        cache_read_tokens: u("cache_read_tokens")?,
        cache_write_tokens: u("cache_write_tokens")?,
        cache_write_long_tokens: u("cache_write_long_tokens")?,
        output_tokens: u("output_tokens")?,
        reasoning_tokens: u("reasoning_tokens")?,
        audio_input_tokens: u("audio_input_tokens")?,
        audio_output_tokens: u("audio_output_tokens")?,
        web_searches: u("web_searches")?,
        web_fetches: u("web_fetches")?,
        client_web_fetches: u("client_web_fetches")?,
        client_agent: r.try_get("client_agent")?,
        user_agent: r.try_get("user_agent")?,
        client_hint: r.try_get("client_hint")?,
        user_id: r.try_get("user_id")?,
        member_id: r.try_get("member_id")?,
        project_id: r.try_get("project_id")?,
        org_id: r.try_get("org_id")?,
        cost: r.try_get("cost")?,
        original_charge: r.try_get("original_charge")?,
        upstream_cost: r.try_get("upstream_cost")?,
        upstream_cost_ratio_ppm: r.try_get("upstream_cost_ratio_ppm")?,
        service_tier: r.try_get("service_tier")?,
        usage_estimated: r.try_get("usage_estimated")?,
        request_id: r.try_get("request_id")?,
        approval_id: r.try_get("approval_id")?,
        route_groups: r.try_get("route_groups")?,
        route_trace: r.try_get("route_trace")?,
        origin: Origin::from_name(r.try_get("origin")?),
    })
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{SecretKey, Store};

    pub(super) async fn logs() -> RequestLogs {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .request_logs()
    }

    pub(crate) fn row(at: i64, api_key: Option<i64>, model: &str) -> RequestLogRecord {
        RequestLogRecord {
            id: 0,
            created_at: at,
            api_key_id: api_key,
            upstream_id: Some(1),
            upstream_name: Some("c".into()),
            model: model.into(),
            protocol: "openai_chat".into(),
            upstream_protocol: Some("anthropic".into()),
            status: 200,
            outcome: Outcome::Complete,
            stream: true,
            attempts: 2,
            hops: 1,
            first_byte_ms: Some(120),
            duration_ms: 900,
            overhead_us: None,
            input_tokens: 10,
            cache_read_tokens: 3,
            cache_write_tokens: 1,
            cache_write_long_tokens: 0,
            output_tokens: 7,
            reasoning_tokens: 2,
            audio_input_tokens: 0,
            audio_output_tokens: 0,
            web_searches: 1,
            web_fetches: 0,
            client_web_fetches: 0,
            client_agent: None,
            user_agent: None,
            client_hint: None,
            user_id: None,
            member_id: None,
            project_id: None,
            org_id: None,
            cost: Some(42),
            upstream_cost: None,
            upstream_cost_ratio_ppm: None,
            original_charge: None,
            approval_id: None,
            route_groups: None,
            route_trace: None,
            service_tier: Some("priority".into()),
            usage_estimated: false,
            request_id: None,
            origin: Origin::Client,
        }
    }

    #[tokio::test]
    async fn client_fields_round_trip() {
        let logs = logs().await;
        logs.insert(&[RequestLogRecord {
            user_agent: Some("curl/8.5.0".into()),
            client_hint: Some("claude_metadata".into()),
            ..row(1, None, "m")
        }])
        .await
        .unwrap();
        let rows = logs
            .list(&LogQuery {
                limit: 1,
                ..LogQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(rows[0].user_agent.as_deref(), Some("curl/8.5.0"));
        assert_eq!(rows[0].client_hint.as_deref(), Some("claude_metadata"));
    }

    #[tokio::test]
    async fn approval_summary_is_correlated_and_pruned_by_request_age() {
        let logs = logs().await;
        logs.record_approval("first", 10, "old").await.unwrap();
        logs.record_approval("second", 20, "current").await.unwrap();
        logs.insert(&[RequestLogRecord {
            approval_id: Some("second".into()),
            ..row(20, None, "tool-model")
        }])
        .await
        .unwrap();
        let rows = logs
            .list(&LogQuery {
                limit: 1,
                ..LogQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(rows[0].approval_id.as_deref(), Some("second"));
        assert_eq!(logs.prune_approval_summaries(20, 10).await.unwrap(), 1);
        assert_eq!(
            logs.approval_summaries(&["first", "second"]).await.unwrap(),
            [("second".to_owned(), "current".to_owned())].into()
        );
    }

    #[tokio::test]
    async fn original_charge_round_trips_with_the_usd_charge() {
        let logs = logs().await;
        let charge = r#"{"currency":"CNY","amount_micros":7000000,"units_per_usd_micros":7000000,"fx_rate_date":"2026-12-23"}"#;
        logs.insert(&[RequestLogRecord {
            cost: Some(1_000_000),
            original_charge: Some(charge.into()),
            ..row(1, None, "billing-model")
        }])
        .await
        .unwrap();
        let rows = logs
            .list(&LogQuery {
                limit: 1,
                ..LogQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(rows[0].cost, Some(1_000_000));
        assert_eq!(rows[0].original_charge.as_deref(), Some(charge));
    }

    #[tokio::test]
    async fn spend_uses_exact_edges_and_keeps_completed_hours_after_pruning() {
        let logs = logs().await;
        let hour = spend::HOUR_MS;
        let log = |at, cost| RequestLogRecord {
            user_id: Some(17),
            org_id: Some(23),
            project_id: Some(9),
            cost: Some(cost),
            ..row(at, Some(31), "billing-model")
        };
        logs.insert(&[
            log(1, 1),
            log(2, 20),
            log(hour, 30),
            log(2 * hour, 40),
            log(2 * hour + 1, 5),
        ])
        .await
        .unwrap();
        let report = logs
            .spend(
                2,
                2 * hour + 1,
                SpendBy::Project,
                SpendScope::Organization(23),
            )
            .await
            .unwrap();
        assert_eq!(report[0].id, Some(9));
        assert_eq!((report[0].totals.requests, report[0].totals.cost), (3, 90));
        assert_eq!(logs.prune(3 * hour, 100).await.unwrap(), 5);
        let report = logs
            .spend(0, 3 * hour, SpendBy::Project, SpendScope::Organization(23))
            .await
            .unwrap();
        assert_eq!((report[0].totals.requests, report[0].totals.cost), (5, 96));
    }

    #[tokio::test]
    async fn spend_migration_backfills_detailed_and_pruned_history_once() -> Result<(), StoreError>
    {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let mut before = crate::migrations::MigrationSet::Sqlite.migrator().unwrap();
        before.migrations = before
            .migrations
            .iter()
            .filter(|migration| migration.version < 63)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        before.run(&pool).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        // This database intentionally predates today's log columns.
        sqlx::query("INSERT INTO request_logs (created_at, api_key_id, model, protocol, status, outcome, stream, duration_ms, user_id, project_id, cost) VALUES (1, 31, 'billing-model', 'openai_chat', 200, 'complete', 1, 900, 17, 9, 30)")
            .execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO hourly_usage
              (hour, model, user_id, requests, failed, input_tokens, output_tokens, cost)
             VALUES (0, 'billing-model', 17, 2, 0, 20, 14, 50)",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        crate::migrations::MigrationSet::Sqlite
            .migrator()
            .unwrap()
            .run(&pool)
            .await
            .unwrap();

        let buckets: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT project_id, requests, cost FROM request_spend_hourly ORDER BY project_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(buckets, [(0, 1, 20), (9, 1, 30)]);
        Ok(())
    }

    #[tokio::test]
    async fn automatic_pruning_reads_the_committed_retention_policy() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let now = fastllm_core::clock::unix_millis();
        store
            .request_logs()
            .insert(&[row(now - 40 * 86_400_000, None, "old")])
            .await
            .unwrap();
        store
            .settings()
            .set(
                crate::SettingsScope::Platform,
                &[("log_retention_days".to_owned(), Some(serde_json::json!(0)))],
            )
            .await
            .unwrap();
        assert_eq!(store.prune_retained_logs(100).await.unwrap(), (0, 0));
        store
            .settings()
            .set(
                crate::SettingsScope::Platform,
                &[("log_retention_days".to_owned(), Some(serde_json::json!(7)))],
            )
            .await
            .unwrap();
        assert_eq!(store.prune_retained_logs(100).await.unwrap(), (1, 0));
    }

    #[tokio::test]
    async fn settlement_batch_deduplicates_and_rolls_back_on_log_failure() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let billing = store.billing();
        let account = billing
            .create_user("batch-account", crate::Role::User)
            .await
            .unwrap();
        let charge = |id: &str, amount| crate::Settlement {
            id: id.to_owned(),
            by_account: [(account, amount)].into(),
            by_member: Default::default(),
            by_api_key: Default::default(),
            by_project: Default::default(),
            at: fastllm_core::clock::unix_secs(),
            tz: fastllm_core::ledger::utc(),
        };
        let log = row(fastllm_core::clock::unix_millis(), None, "batched");
        let first = charge("first", 10);
        let second = charge("second", 20);
        billing
            .settle_requests(&[(&first, &log), (&second, &log), (&first, &log)])
            .await
            .unwrap();
        assert_eq!(billing.user(account).await.unwrap().spent, 30);

        // An existing operation log without a receipt makes the second insert fail.
        sqlx::query(
            "UPDATE request_logs SET operation_id = 'conflict' WHERE operation_id = 'second'",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        let next = charge("next", 5);
        let conflict = charge("conflict", 40);
        assert!(
            billing
                .settle_requests(&[(&next, &log), (&conflict, &log)])
                .await
                .is_err()
        );
        assert_eq!(billing.user(account).await.unwrap().spent, 30);
        billing.settle_request(&next, &log).await.unwrap();
        assert_eq!(billing.user(account).await.unwrap().spent, 35);
        assert_eq!(
            store
                .request_logs()
                .list(&LogQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .unwrap()
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn expired_holds_record_dispatched_work_for_reconciliation_once() {
        check_recovery_spend(false, false).await;
    }

    #[tokio::test]
    async fn late_settlement_corrects_spend_after_recovery_log_is_pruned() {
        check_recovery_spend(true, false).await;
    }

    #[tokio::test]
    async fn weekly_settlement_replaces_recovered_log_across_weeks() {
        check_recovery_spend(false, true).await;
    }

    #[tokio::test]
    async fn weekly_settlement_corrects_spend_after_the_week_is_dropped() {
        check_recovery_spend(true, true).await;
    }

    async fn check_recovery_spend(prune_placeholder: bool, weekly: bool) {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let billing = store.billing();
        let account = billing
            .create_user("held-account", crate::Role::User)
            .await
            .unwrap();
        let payer = fastllm_core::reservation::Payer {
            user: account,
            org: None,
            member: None,
            api_key: None,
            project: None,
        };
        let ask = fastllm_core::ledger::Ask {
            model: "test",
            speed_tier: Default::default(),
            tools: Default::default(),
            body_bytes: 0,
            max_output: None,
            groups: &[],
        };
        assert!(
            billing
                .admit_request("held-dispatched", payer, ask, |_, _| Ok(Some(10)))
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            billing
                .admit_request("held-not-dispatched", payer, ask, |_, _| Ok(Some(10)))
                .await
                .unwrap()
                .is_ok()
        );
        let created_at = if weekly {
            1
        } else {
            fastllm_core::clock::unix_millis()
        };
        let mut interrupted = row(created_at, None, "test");
        interrupted.status = 499;
        interrupted.outcome = Outcome::GatewayError;
        interrupted.cost = None;
        interrupted.request_id = Some("trace-for-reconciliation".to_owned());
        interrupted.user_id = Some(account);
        interrupted.input_tokens = 0;
        interrupted.output_tokens = 0;
        interrupted.cache_read_tokens = 0;
        interrupted.cache_write_tokens = 0;
        interrupted.reasoning_tokens = 0;
        assert!(
            billing
                .note_upstream_attempt("held-dispatched", None, &interrupted)
                .await
                .unwrap()
        );
        billing.release_request("held-dispatched").await.unwrap();
        sqlx::query("UPDATE billing_holds SET expires_at = 0")
            .execute(&store.pool)
            .await
            .unwrap();
        if weekly {
            store
                .request_logs()
                .activate_weekly_segments()
                .await
                .unwrap();
        }
        assert_eq!(billing.recover_request_holds().await.unwrap(), 1);
        assert_eq!(billing.recover_request_holds().await.unwrap(), 0);
        let written = store
            .request_logs()
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!((written[0].status, written[0].cost), (499, None));
        assert_eq!(written[0].request_id, interrupted.request_id);
        assert_eq!(billing.user(account).await.unwrap().spent, 0);
        if weekly && prune_placeholder {
            store.prune_retained_logs(100).await.unwrap();
            assert_eq!(
                store.request_logs().drop_retired_segments().await.unwrap(),
                1
            );
        } else if prune_placeholder {
            assert_eq!(
                store
                    .request_logs()
                    .prune(interrupted.created_at + 1, 100)
                    .await
                    .unwrap(),
                1
            );
        }

        let settlement = crate::Settlement {
            id: "held-dispatched".to_owned(),
            by_account: [(account, 10)].into(),
            by_member: Default::default(),
            by_api_key: Default::default(),
            by_project: Default::default(),
            at: fastllm_core::clock::unix_secs(),
            tz: fastllm_core::ledger::utc(),
        };
        let completed = RequestLogRecord {
            created_at: if weekly {
                created_at + 604_800_000
            } else {
                created_at
            },
            status: 200,
            outcome: Outcome::Complete,
            input_tokens: 5,
            output_tokens: 2,
            cost: Some(10),
            ..interrupted
        };
        for _ in 0..2 {
            billing
                .settle_request(&settlement, &completed)
                .await
                .unwrap();
        }
        let logs = store
            .request_logs()
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        let hour_end = (completed.created_at.div_euclid(spend::HOUR_MS) + 1) * spend::HOUR_MS;
        if weekly && prune_placeholder {
            assert!(logs.is_empty());
        } else {
            assert_eq!(logs.len(), 1);
            if !prune_placeholder {
                assert_eq!(logs[0].id, written[0].id);
            }
            assert_eq!(
                logs[0],
                RequestLogRecord {
                    id: logs[0].id,
                    ..completed
                }
            );
        }
        assert_eq!(billing.user(account).await.unwrap().spent, 10);
        let hourly: (i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT SUM(requests), SUM(failed), SUM(input_tokens), SUM(output_tokens), SUM(cost) FROM hourly_usage",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(hourly, (1, 0, 5, 2, 10));
        let report = store
            .request_logs()
            .spend(0, hour_end, SpendBy::Account, SpendScope::Account(account))
            .await
            .unwrap();
        assert_eq!((report[0].totals.requests, report[0].totals.failed), (1, 0));
        assert_eq!(report[0].totals.cost, 10);
    }

    #[tokio::test]
    async fn successful_client_requests_exclude_tests_probes_and_failures() {
        let logs = logs().await;
        let success = row(1, Some(1), "m");
        let mut failure = row(2, Some(1), "m");
        failure.outcome = Outcome::ClientGone;
        let mut test = row(3, None, "m");
        test.origin = Origin::Test;
        let mut probe = row(4, None, "m");
        probe.origin = Origin::Probe;
        let query = LogQuery {
            origin: Some(Origin::Client),
            failed: Some(false),
            limit: 1,
            ..Default::default()
        };

        logs.insert(&[failure, test, probe]).await.unwrap();
        assert!(logs.list(&query).await.unwrap().is_empty());
        logs.insert(&[success]).await.unwrap();
        assert_eq!(logs.list(&query).await.unwrap()[0].created_at, 1);
    }

    #[tokio::test]
    async fn round_trip_filters_and_paging() {
        let l = logs().await;
        let rows: Vec<_> = (0..1200)
            .map(|i| row(i, Some(i % 3), if i % 2 == 0 { "a" } else { "b" }))
            .collect();
        l.insert(&rows).await.unwrap();

        let page = l
            .list(&LogQuery {
                limit: 5,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(page.len(), 5);
        assert_eq!(page[0].created_at, 1199, "newest first");
        assert_eq!(page[0].outcome, Outcome::Complete);
        assert_eq!(page[0].first_byte_ms, Some(120));
        assert_eq!(
            (
                page[0].input_tokens,
                page[0].reasoning_tokens,
                page[0].attempts
            ),
            (10, 2, 2)
        );

        let next = l
            .list(&LogQuery {
                before_id: Some(page[4].id),
                limit: 5,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(next[0].created_at, 1194);

        let a_for_token_1 = l
            .list(&LogQuery {
                api_key_id: Some(1),
                model: vec!["a".into()],
                limit: 1000,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            a_for_token_1
                .iter()
                .all(|r| r.api_key_id == Some(1) && r.model == "a")
        );
        assert_eq!(a_for_token_1.len(), 200);
        assert_eq!(
            l.list(&LogQuery {
                limit: 0,
                ..Default::default()
            })
            .await
            .unwrap()
            .len(),
            1
        );
    }

    #[tokio::test]
    async fn prune_in_batches() {
        let l = logs().await;
        let rows: Vec<_> = (0..10).map(|i| row(i, None, "m")).collect();
        l.insert(&rows).await.unwrap();
        assert_eq!(l.prune(7, 4).await.unwrap(), 4);
        assert_eq!(l.prune(7, 4).await.unwrap(), 3);
        assert_eq!(l.prune(7, 4).await.unwrap(), 0);
        let left = l
            .list(&LogQuery {
                limit: 100,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(left.len(), 3);
        assert!(left.iter().all(|r| r.created_at >= 7));
    }
}
