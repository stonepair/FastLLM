//! Usage reports over the request logs: totals by model, day, upstream,
//! API key and group, one subject's latency, and spend.

use std::collections::BTreeMap;

use sqlx::{Connection, Database, Encode, QueryBuilder, Type};

use super::retention::with_log_read;
use super::{Outcome, RequestLogs};
use crate::error::StoreError;
use crate::query::Dialect;
use crate::repository::{read_tx, with_db};

/// Time bucket (zero based), model, optional key, requests, micro-USD,
/// cache reads, uncached input including cache writes, output including reasoning.
pub type UsageBucket = (i64, String, Option<i64>, i64, i64, i64, i64, i64);

/// Window and dimensions for the platform usage charts.
#[derive(Debug, Clone, Copy)]
pub struct UsageWindow {
    pub since: i64,
    pub until: i64,
    pub hourly: bool,
    pub project: Option<i64>,
    pub key: Option<i64>,
    pub by_key: bool,
}

impl UsageWindow {
    pub(super) fn step(self) -> i64 {
        if self.hourly { 3_600_000 } else { 86_400_000 }
    }
}

/// Totals for one model over a period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelUsage {
    pub model: String,
    pub requests: u64,
    /// Requests that got an error status or did not complete.
    pub failed: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// micro-USD charged.
    pub cost: i64,
}

/// Usage of one model on one day, in the time zone asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyUsage {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub model: String,
    pub requests: u64,
    /// Requests that got an error status or did not complete.
    pub failed: u64,
    /// Every token counted: input, output, cache reads and writes, and
    /// reasoning.
    pub tokens: u64,
    /// micro-USD charged.
    pub cost: i64,
}

/// Median and 95th percentile milliseconds to the first byte and to
/// the end; `None` with no request to measure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latency {
    pub first_byte_p50: Option<u32>,
    pub first_byte_p95: Option<u32>,
    pub duration_p50: Option<u32>,
    pub duration_p95: Option<u32>,
}

impl Latency {
    fn of(first_byte: &mut [u32], duration: &mut [u32]) -> Self {
        first_byte.sort_unstable();
        duration.sort_unstable();
        Self {
            first_byte_p50: nearest_rank(first_byte, 50),
            first_byte_p95: nearest_rank(first_byte, 95),
            duration_p50: nearest_rank(duration, 50),
            duration_p95: nearest_rank(duration, 95),
        }
    }
}

/// The `p`th percentile of sorted `v`, by nearest rank.
fn nearest_rank(v: &[u32], p: usize) -> Option<u32> {
    if v.is_empty() {
        return None;
    }
    let rank = (p * v.len()).div_ceil(100).max(1);
    v.get(rank - 1).copied()
}

/// Whose requests a [`RequestLogs::usage_report`] covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSubject {
    ApiKey(i64),
    Upstream(i64),
    Account(i64),
    /// The requests that counted against a project.
    Project(i64),
}

impl UsageSubject {
    pub(super) fn id(self) -> i64 {
        match self {
            Self::ApiKey(id) | Self::Upstream(id) | Self::Account(id) | Self::Project(id) => id,
        }
    }

    pub(super) fn column(self) -> &'static str {
        match self {
            Self::ApiKey(_) => "api_key_id",
            Self::Upstream(_) => "upstream_id",
            Self::Account(_) => "user_id",
            Self::Project(_) => "project_id",
        }
    }
}

/// What [`RequestLogs::usage_report`] finds for one subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReport {
    /// Busiest model first.
    pub models: Vec<ModelUsage>,
    /// Oldest day first.
    pub days: Vec<DailyUsage>,
    /// Per model, from the sampled requests.
    pub latency: std::collections::HashMap<String, Latency>,
    pub overall: Latency,
    /// Requests the latencies are measured over: the newest ones.
    pub sampled: u64,
}

/// Totals for one upstream over a period.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct UpstreamUsage {
    pub upstream_id: i64,
    pub requests: u64,
    /// Requests that got an error status or did not complete.
    pub failed: u64,
    /// Mean milliseconds to the first byte, over requests that got one.
    pub avg_first_byte_ms: Option<u32>,
    /// Unix milliseconds of the newest request.
    pub last_used_at: i64,
}

/// How one model has done on one upstream over a period.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct UpstreamModelUsage {
    pub upstream_id: i64,
    /// Model as clients named it.
    pub model: String,
    pub requests: u64,
    pub failed: u64,
    /// The newest request: when, its status, and whether it got a full
    /// answer (or was only cut short by the client).
    pub last_at: i64,
    pub last_status: u16,
    pub last_ok: bool,
}

/// Upstream totals and model health derived from the same log snapshot.
#[derive(Debug, PartialEq, Eq)]
pub struct UpstreamUsageReport {
    pub upstreams: Vec<UpstreamUsage>,
    pub models: Vec<UpstreamModelUsage>,
}

#[derive(serde::Deserialize)]
pub(super) struct UpstreamModelMetrics {
    #[serde(flatten)]
    pub model: UpstreamModelUsage,
    pub first_byte_sum: u64,
    pub first_byte_count: u64,
    pub last_used_at: i64,
}

impl UpstreamUsageReport {
    pub(super) fn from_models(rows: Vec<UpstreamModelMetrics>) -> Self {
        let mut totals = BTreeMap::new();
        let mut models = Vec::with_capacity(rows.len());
        for row in rows {
            let model = row.model;
            let (usage, first_sum, first_count) = totals.entry(model.upstream_id).or_insert((
                UpstreamUsage {
                    upstream_id: model.upstream_id,
                    requests: 0,
                    failed: 0,
                    avg_first_byte_ms: None,
                    last_used_at: row.last_used_at,
                },
                0_u128,
                0_u128,
            ));
            usage.requests = usage.requests.saturating_add(model.requests);
            usage.failed = usage.failed.saturating_add(model.failed);
            usage.last_used_at = usage.last_used_at.max(row.last_used_at);
            *first_sum += u128::from(row.first_byte_sum);
            *first_count += u128::from(row.first_byte_count);
            models.push(model);
        }
        let upstreams = totals
            .into_values()
            .map(|(mut usage, sum, count)| {
                usage.avg_first_byte_ms = (sum + count / 2)
                    .checked_div(count)
                    .map(|mean| u32::try_from(mean).unwrap_or(u32::MAX));
                usage
            })
            .collect();
        Self { upstreams, models }
    }
}

type UpstreamModelRow = (i64, String, i64, String, i64, i64, i64, i64, i64, i64);

/// Totals for one API key over a period.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ApiKeyUsage {
    pub api_key_id: i64,
    pub requests: u64,
    pub failed: u64,
    /// micro-USD charged.
    pub cost: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// What a spend report groups by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendBy {
    Account,
    Member,
    Model,
    Project,
}

/// Which historical charges are visible in a spend report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendScope {
    All,
    Account(i64),
    Organization(i64),
}

/// One row of a spend report: the group's key and its totals. `id` is
/// the account or member (`None`: requests with none, e.g. an API key
/// the platform made); `model` is set when grouping by model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendRow {
    pub id: Option<i64>,
    pub model: Option<String>,
    pub totals: fastllm_core::tags::Totals,
}

/// Totals for one upstream group over a period: requests served by its
/// upstreams, as they are members now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupUsage {
    pub group_id: i64,
    pub requests: u64,
    pub failed: u64,
    /// micro-USD charged.
    pub cost: i64,
}

const FAILED: &str = "CASE WHEN status >= 400 OR outcome <> 'complete' THEN 1 ELSE 0 END";
const REPORT_TOKENS: &str =
    "input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens";

fn integer_type(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Sqlite => "INTEGER",
        Dialect::Postgres => "BIGINT",
        Dialect::Mysql => "SIGNED",
    }
}

/// The network drivers return a decimal for SUM of integer values.
fn sums<Db: Database>(query: &mut QueryBuilder<Db>, dialect: Dialect, expressions: &[&str]) {
    for expression in expressions {
        query
            .push(", CAST(SUM(")
            .push(*expression)
            .push(") AS ")
            .push(integer_type(dialect))
            .push(")");
    }
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

pub(super) type ModelRow = (String, i64, i64, i64, i64, i64, i64, i64, i64);
pub(super) type DayRow = (String, String, i64, i64, i64, i64);
pub(super) type LatencyRow = (String, Option<i64>, i64);

pub(super) fn model_usage(row: ModelRow) -> ModelUsage {
    let (model, requests, failed, input, cache_read, cache_write, output, reasoning, cost) = row;
    ModelUsage {
        model,
        requests: unsigned(requests),
        failed: unsigned(failed),
        input_tokens: unsigned(input),
        cache_read_tokens: unsigned(cache_read),
        cache_write_tokens: unsigned(cache_write),
        output_tokens: unsigned(output),
        reasoning_tokens: unsigned(reasoning),
        cost,
    }
}

pub(super) fn daily_usage(row: DayRow) -> DailyUsage {
    let (day, model, requests, failed, tokens, cost) = row;
    DailyUsage {
        day,
        model,
        requests: unsigned(requests),
        failed: unsigned(failed),
        tokens: unsigned(tokens),
        cost,
    }
}

fn models_query<Db: Database>(
    dialect: Dialect,
    source: &str,
    since_ms: i64,
    subject: Option<UsageSubject>,
) -> QueryBuilder<Db>
where
    for<'a> i64: Encode<'a, Db> + Type<Db>,
{
    let mut query = QueryBuilder::new("SELECT model, count(*) AS requests");
    sums(
        &mut query,
        dialect,
        &[
            FAILED,
            "input_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "output_tokens",
            "reasoning_tokens",
            "coalesce(cost, 0)",
        ],
    );
    query
        .push(" FROM ")
        .push(source)
        .push(" logs WHERE created_at >= ")
        .push_bind(since_ms);
    if let Some(subject) = subject {
        query
            .push(" AND ")
            .push(subject.column())
            .push(" = ")
            .push_bind(subject.id());
    }
    query.push(" GROUP BY model ORDER BY requests DESC, model");
    query
}

fn select_day<Db: Database>(
    dialect: Dialect,
    milliseconds: bool,
    offset_secs: i32,
) -> QueryBuilder<Db>
where
    for<'a> i32: Encode<'a, Db> + Type<Db>,
{
    // Offset UTC explicitly. MySQL's FROM_UNIXTIME and PostgreSQL's
    // timestamptz formatting would use the database session's time zone.
    let (prefix, suffix) = match dialect {
        Dialect::Sqlite => ("SELECT date(", ", 'unixepoch')"),
        Dialect::Postgres => (
            "SELECT to_char(timestamp 'epoch' + (",
            ") * interval '1 second', 'YYYY-MM-DD')",
        ),
        Dialect::Mysql => (
            "SELECT DATE_FORMAT(TIMESTAMPADD(SECOND, ",
            ", CAST('1970-01-01 00:00:00' AS DATETIME)), '%Y-%m-%d')",
        ),
    };
    let seconds = match (milliseconds, dialect) {
        (true, Dialect::Mysql) => "(created_at DIV 1000)",
        (true, _) => "(created_at / 1000)",
        (false, _) => "hour",
    };
    let mut query = QueryBuilder::new(prefix);
    query
        .push(seconds)
        .push(" + ")
        .push_bind(offset_secs)
        .push(suffix)
        .push(" AS day, model");
    query
}

pub(super) fn report(
    models: Vec<ModelRow>,
    days: Vec<DayRow>,
    samples: Vec<LatencyRow>,
) -> UsageReport {
    let sampled = samples.len() as u64;
    let mut by_model: std::collections::HashMap<String, (Vec<u32>, Vec<u32>)> =
        std::collections::HashMap::new();
    let mut all = (Vec::new(), Vec::new());
    for (model, first, total) in samples {
        let entry = by_model.entry(model).or_default();
        if let Some(first) = first.and_then(|first| u32::try_from(first).ok()) {
            entry.0.push(first);
            all.0.push(first);
        }
        let total = u32::try_from(total).unwrap_or(u32::MAX);
        entry.1.push(total);
        all.1.push(total);
    }
    UsageReport {
        models: models.into_iter().map(model_usage).collect(),
        days: days.into_iter().map(daily_usage).collect(),
        latency: by_model
            .into_iter()
            .map(|(model, (mut first, mut total))| (model, Latency::of(&mut first, &mut total)))
            .collect(),
        overall: Latency::of(&mut all.0, &mut all.1),
        sampled,
    }
}

impl RequestLogs {
    /// Aggregate retained requests in gateway-local time buckets.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_buckets(&self, w: UsageWindow) -> Result<Vec<UsageBucket>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(w.since), Some(w.until));
            let mut q = QueryBuilder::<Db>::new("SELECT (created_at - ");
            q.push_bind(w.since)
                .push(if matches!(dialect, Dialect::Mysql) {
                    ") DIV "
                } else {
                    ") / "
                })
                .push_bind(w.step())
                .push(" AS bucket, model, ")
                .push(if w.by_key { "api_key_id" } else { "NULL" })
                .push(", count(*)");
            sums(
                &mut q,
                dialect,
                &[
                    "coalesce(cost, 0)",
                    "cache_read_tokens",
                    "input_tokens + cache_write_tokens",
                    "output_tokens + reasoning_tokens",
                ],
            );
            q.push(" FROM ")
                .push(source)
                .push(" logs WHERE created_at >= ")
                .push_bind(w.since)
                .push(" AND created_at < ")
                .push_bind(w.until);
            if let Some(id) = w.project {
                q.push(" AND project_id = ").push_bind(id);
            }
            if let Some(id) = w.key {
                q.push(" AND api_key_id = ").push_bind(id);
            }
            q.push(" GROUP BY bucket, model");
            if w.by_key {
                q.push(", api_key_id");
            }
            Ok(q.build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Daily totals from hourly counters, including dates whose raw logs have been pruned.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn daily_usage(
        &self,
        since_ms: i64,
        offset_secs: i32,
        account: Option<i64>,
    ) -> Result<Vec<DailyUsage>, StoreError> {
        let since_hour = since_ms / 1000 / 3600 * 3600;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = select_day::<Db>(dialect, false, offset_secs);
            sums(
                &mut query,
                dialect,
                &[
                    "requests",
                    "failed",
                    "input_tokens + output_tokens + other_tokens",
                    "cost",
                ],
            );
            query
                .push(" FROM hourly_usage WHERE hour >= ")
                .push_bind(since_hour);
            if let Some(account) = account {
                query.push(" AND user_id = ").push_bind(account);
            }
            query.push(" GROUP BY day, model ORDER BY day, model");
            let rows = query.build_query_as().fetch_all(&mut *conn).await?;
            Ok(rows.into_iter().map(daily_usage).collect())
        })
    }

    /// Request counts, failures and tokens by model, busiest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_by_model(
        &self,
        since_ms: i64,
        subject: Option<UsageSubject>,
    ) -> Result<Vec<ModelUsage>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            let rows = models_query::<Db>(dialect, &source, since_ms, subject)
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows.into_iter().map(model_usage).collect())
        })
    }

    /// A subject's usage by model and day, with percentiles from the newest requests.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_report(
        &self,
        subject: UsageSubject,
        since_ms: i64,
        offset_secs: i32,
        sample: u32,
    ) -> Result<UsageReport, StoreError> {
        let read = || async {
            with_db!(&self.pool, |Db, conn, dialect| {
                let weekly: bool = sqlx::query_scalar(super::routing::WEEKLY_ENABLED)
                    .fetch_one(&mut *conn)
                    .await?;
                let mut tx = if weekly {
                    if matches!(dialect, Dialect::Mysql) {
                        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                            .execute(&mut *conn)
                            .await?;
                    }
                    let begin = match dialect {
                        Dialect::Postgres => "BEGIN ISOLATION LEVEL REPEATABLE READ",
                        Dialect::Sqlite | Dialect::Mysql => "BEGIN",
                    };
                    conn.begin_with(begin).await?
                } else {
                    read_tx!(conn, dialect)
                };
                let source = super::log_source!(Db, &mut *tx, dialect, Some(since_ms), None);
                let models = models_query::<Db>(dialect, &source, since_ms, Some(subject))
                    .build_query_as()
                    .persistent(false)
                    .fetch_all(&mut *tx)
                    .await?;

                let mut days = select_day::<Db>(dialect, true, offset_secs);
                days.push(", count(*)");
                sums(
                    &mut days,
                    dialect,
                    &[FAILED, REPORT_TOKENS, "coalesce(cost, 0)"],
                );
                days.push(" FROM ")
                    .push(&source)
                    .push(" logs WHERE ")
                    .push(subject.column())
                    .push(" = ")
                    .push_bind(subject.id())
                    .push(" AND created_at >= ")
                    .push_bind(since_ms)
                    .push(" GROUP BY day, model ORDER BY day, model");
                let days = days
                    .build_query_as()
                    .persistent(false)
                    .fetch_all(&mut *tx)
                    .await?;

                let mut sample_query =
                    QueryBuilder::<Db>::new("SELECT model, first_byte_ms, duration_ms FROM ");
                sample_query
                    .push(&source)
                    .push(" logs WHERE ")
                    .push(subject.column())
                    .push(" = ")
                    .push_bind(subject.id())
                    .push(" AND created_at >= ")
                    .push_bind(since_ms)
                    .push(" ORDER BY created_at DESC, id DESC LIMIT ")
                    .push_bind(i64::from(sample.max(1)));
                let samples = sample_query
                    .build_query_as()
                    .persistent(false)
                    .fetch_all(&mut *tx)
                    .await?;
                tx.commit().await?;
                Ok(report(models, days, samples))
            })
        };
        let report = Box::pin(read()).await;
        if matches!(&report, Err(StoreError::Database(sqlx::Error::Database(error)))
            if error.code().as_deref() == Some("40001"))
        {
            // A retirement can advance the fence just as a repeatable-read
            // snapshot opens. Retry with a snapshot taken after that commit.
            return Box::pin(read()).await;
        }
        report
    }

    /// Request totals and mean first-byte latency by upstream.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_by_upstream(&self, since_ms: i64) -> Result<Vec<UpstreamUsage>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT upstream_id, count(*)");
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            sums(&mut query, dialect, &[FAILED]);
            let float = match dialect {
                Dialect::Sqlite => "REAL",
                Dialect::Postgres => "DOUBLE PRECISION",
                Dialect::Mysql => "DOUBLE",
            };
            query
                .push(", CAST(avg(first_byte_ms) AS ")
                .push(float)
                .push("), max(created_at) FROM ")
                .push(source)
                .push(" logs WHERE upstream_id IS NOT NULL AND created_at >= ")
                .push_bind(since_ms)
                .push(" GROUP BY upstream_id");
            let rows: Vec<(i64, i64, i64, Option<f64>, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(
                    |(upstream_id, requests, failed, first, last_used_at)| UpstreamUsage {
                        upstream_id,
                        requests: unsigned(requests),
                        failed: unsigned(failed),
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        avg_first_byte_ms: first
                            .map(|value| value.round().clamp(0.0, f64::from(u32::MAX)) as u32),
                        last_used_at,
                    },
                )
                .collect())
        })
    }

    /// Request totals and the most recent result per upstream and model.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_by_upstream_model(
        &self,
        since_ms: i64,
    ) -> Result<Vec<UpstreamModelUsage>, StoreError> {
        Ok(Box::pin(self.upstream_model_metrics(since_ms))
            .await?
            .into_iter()
            .map(|row| row.model)
            .collect())
    }

    /// Counts requests by upstream and UTC hour. The first bucket can be partial.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn upstream_hourly_requests(
        &self,
        since_ms: i64,
    ) -> Result<Vec<(i64, i64, u64)>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            let mut query = QueryBuilder::<Db>::new(
                "SELECT upstream_id, created_at - (created_at % 3600000) AS bucket, count(*) FROM ",
            );
            query
                .push(source)
                .push(" logs WHERE upstream_id IS NOT NULL AND created_at >= ")
                .push_bind(since_ms)
                .push(" GROUP BY upstream_id, bucket");
            let rows: Vec<(i64, i64, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(|(id, bucket, count)| (id, bucket, unsigned(count)))
                .collect())
        })
    }

    /// Reads one snapshot for the upstream list and its per-model health.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn upstream_usage_report(
        &self,
        since_ms: i64,
    ) -> Result<UpstreamUsageReport, StoreError> {
        Ok(UpstreamUsageReport::from_models(
            Box::pin(self.upstream_model_metrics(since_ms)).await?,
        ))
    }

    async fn upstream_model_metrics(
        &self,
        since_ms: i64,
    ) -> Result<Vec<UpstreamModelMetrics>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            let integer = integer_type(dialect);
            let mut query = QueryBuilder::<Db>::new(
                "WITH latest AS (
                    SELECT upstream_id, model, status, outcome, created_at,
                           row_number() OVER (PARTITION BY upstream_id, model ORDER BY id DESC) AS rn,
                           count(*) OVER per_model AS requests,
                           CAST(sum(",
            );
            query
                .push(FAILED)
                .push(") OVER per_model AS ")
                .push(integer)
                .push(") AS failed, CAST(sum(coalesce(first_byte_ms, 0)) OVER per_model AS ")
                .push(integer)
                .push(
                    ") AS first_sum, count(first_byte_ms) OVER per_model AS first_count,
                       max(created_at) OVER per_model AS last_used_at FROM ",
                )
                .push(source)
                .push(" logs WHERE upstream_id IS NOT NULL AND created_at >= ")
                .push_bind(since_ms)
                .push(
                    " WINDOW per_model AS (PARTITION BY upstream_id, model))
                 SELECT upstream_id, model, status, outcome, created_at, requests, failed,
                        first_sum, first_count, last_used_at
                 FROM latest WHERE rn = 1",
                );
            let rows: Vec<UpstreamModelRow> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(
                    |(
                        upstream_id,
                        model,
                        status,
                        outcome,
                        last_at,
                        requests,
                        failed,
                        first_sum,
                        first_count,
                        last_used_at,
                    )| {
                        UpstreamModelMetrics {
                            model: UpstreamModelUsage {
                                upstream_id,
                                model,
                                requests: unsigned(requests),
                                failed: unsigned(failed),
                                last_at,
                                last_status: u16::try_from(status).unwrap_or(0),
                                last_ok: status < 400
                                    && (outcome == Outcome::Complete.as_str()
                                        || outcome == Outcome::ClientGone.as_str()),
                            },
                            first_byte_sum: unsigned(first_sum),
                            first_byte_count: unsigned(first_count),
                            last_used_at,
                        }
                    },
                )
                .collect())
        })
    }

    /// Request counts, failures and usage totals per API key.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_by_api_key(&self, since_ms: i64) -> Result<Vec<ApiKeyUsage>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            let mut query = QueryBuilder::<Db>::new("SELECT api_key_id, count(*)");
            sums(
                &mut query,
                dialect,
                &[FAILED, "coalesce(cost, 0)", "input_tokens", "output_tokens"],
            );
            query
                .push(" FROM ")
                .push(source)
                .push(" logs WHERE api_key_id IS NOT NULL AND created_at >= ")
                .push_bind(since_ms)
                .push(" GROUP BY api_key_id");
            let rows: Vec<(i64, i64, i64, i64, i64, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(
                    |(api_key_id, requests, failed, cost, input, output)| ApiKeyUsage {
                        api_key_id,
                        requests: unsigned(requests),
                        failed: unsigned(failed),
                        cost,
                        input_tokens: unsigned(input),
                        output_tokens: unsigned(output),
                    },
                )
                .collect())
        })
    }

    /// Spend in `[from_ms, to_ms)`, grouped within the requested billing scope.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn spend(
        &self,
        from_ms: i64,
        to_ms: i64,
        by: SpendBy,
        scope: SpendScope,
    ) -> Result<Vec<SpendRow>, StoreError> {
        if from_ms >= to_ms {
            return Ok(Vec::new());
        }
        use super::spend::HOUR_MS;

        let first_full_hour =
            from_ms.div_euclid(HOUR_MS) + i64::from(from_ms.rem_euclid(HOUR_MS) != 0);
        let after_last_full_hour = to_ms.div_euclid(HOUR_MS);
        let mut edges = [(from_ms, to_ms), (to_ms, to_ms)];
        if first_full_hour < after_last_full_hour {
            edges = [
                (from_ms, first_full_hour * HOUR_MS),
                (after_last_full_hour * HOUR_MS, to_ms),
            ];
        }
        let column = match by {
            SpendBy::Account => "user_id",
            SpendBy::Member => "member_id",
            SpendBy::Model => "model",
            SpendBy::Project => "project_id",
        };
        with_log_read!(&self.pool, |Db, conn, dialect| {
            const SOURCE_COLUMNS: &str = "user_id, member_id, model, project_id, org_id, requests, failed, cost, input_tokens, output_tokens";
            let mut query = QueryBuilder::<Db>::new("WITH spend AS (SELECT ");
            query
                .push(SOURCE_COLUMNS)
                .push(" FROM request_spend_hourly WHERE hour >= ")
                .push_bind(first_full_hour * 3600)
                .push(" AND hour < ")
                .push_bind(after_last_full_hour * 3600);
            // The first and last partial hours must use exact timestamps.
            for (start, end) in edges {
                if start < end {
                    let source =
                        super::log_source!(Db, &mut *conn, dialect, Some(start), Some(end));
                    query
                        .push(" UNION ALL SELECT user_id, COALESCE(member_id, 0), model, ")
                        .push("COALESCE(project_id, 0), COALESCE(org_id, 0), 1, ")
                        .push(FAILED)
                        .push(", COALESCE(cost, 0), input_tokens, output_tokens")
                        .push(" FROM ")
                        .push(source)
                        .push(" logs WHERE user_id IS NOT NULL AND created_at >= ")
                        .push_bind(start)
                        .push(" AND created_at < ")
                        .push_bind(end)
                        .push(
                            " UNION ALL SELECT user_id, member_id, model, project_id, org_id, 1,
                               failed, cost, input_tokens, output_tokens FROM request_spend_edges
                               WHERE created_at >= ",
                        )
                        .push_bind(start)
                        .push(" AND created_at < ")
                        .push_bind(end);
                }
            }
            query.push(") SELECT ");
            if by == SpendBy::Model {
                query
                    .push("CAST(NULL AS ")
                    .push(integer_type(dialect))
                    .push("), model");
            } else {
                query
                    .push("NULLIF(")
                    .push(column)
                    .push(", 0)")
                    .push(", CAST(NULL AS ")
                    .push(dialect.text_type())
                    .push(")");
            }
            sums(
                &mut query,
                dialect,
                &[
                    "requests",
                    "failed",
                    "cost",
                    "input_tokens",
                    "output_tokens",
                ],
            );
            query.push(" FROM spend WHERE 1 = 1");
            match scope {
                SpendScope::All => {}
                SpendScope::Account(id) => {
                    query.push(" AND user_id = ").push_bind(id);
                }
                SpendScope::Organization(id) => {
                    query.push(" AND org_id = ").push_bind(id);
                }
            }
            query
                .push(" GROUP BY ")
                .push(column)
                .push(" HAVING SUM(requests) > 0")
                .push(" ORDER BY 5 DESC, ")
                .push(column);
            type SpendTotals = (Option<i64>, Option<String>, i64, i64, i64, i64, i64);
            let rows: Vec<SpendTotals> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(
                    |(id, model, requests, failed, cost, input, output)| SpendRow {
                        id,
                        model,
                        totals: fastllm_core::tags::Totals {
                            requests: unsigned(requests),
                            failed: unsigned(failed),
                            cost,
                            input_tokens: unsigned(input),
                            output_tokens: unsigned(output),
                        },
                    },
                )
                .collect())
        })
    }

    /// Historical usage through the upstreams currently in each group.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn usage_by_group(&self, since_ms: i64) -> Result<Vec<GroupUsage>, StoreError> {
        with_log_read!(&self.pool, |Db, conn, dialect| {
            let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
            let mut query = QueryBuilder::<Db>::new("SELECT m.group_id, count(*)");
            sums(&mut query, dialect, &[FAILED, "coalesce(cost, 0)"]);
            query
                .push(" FROM ").push(source)
                .push(" l JOIN group_members m ON m.upstream_id = l.upstream_id WHERE l.created_at >= ")
                .push_bind(since_ms)
                .push(" GROUP BY m.group_id");
            let rows: Vec<(i64, i64, i64, i64)> = query
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows
                .into_iter()
                .map(|(group_id, requests, failed, cost)| GroupUsage {
                    group_id,
                    requests: unsigned(requests),
                    failed: unsigned(failed),
                    cost,
                })
                .collect())
        })
    }

    /// Usage by current group membership, supplied by a separate business database.
    ///
    /// # Errors
    /// Returns a database error if the log totals cannot be read.
    pub async fn usage_by_current_groups(
        &self,
        since_ms: i64,
        groups_for_upstream: std::collections::HashMap<i64, Vec<i64>>,
    ) -> Result<Vec<GroupUsage>, StoreError> {
        let rows: Result<Vec<(i64, i64, i64, i64)>, StoreError> =
            with_log_read!(&self.pool, |Db, conn, dialect| {
                let source = super::log_source!(Db, &mut *conn, dialect, Some(since_ms), None);
                let mut query = QueryBuilder::<Db>::new("SELECT upstream_id, COUNT(*)");
                sums(&mut query, dialect, &[FAILED, "coalesce(cost, 0)"]);
                query
                    .push(" FROM ")
                    .push(source)
                    .push(" l WHERE upstream_id IS NOT NULL AND created_at >= ")
                    .push_bind(since_ms)
                    .push(" GROUP BY upstream_id");
                Ok(query
                    .build_query_as()
                    .persistent(false)
                    .fetch_all(&mut *conn)
                    .await?)
            });
        Ok(group_totals(rows?, groups_for_upstream))
    }
}

pub(super) fn group_totals(
    rows: Vec<(i64, i64, i64, i64)>,
    mut groups_for_upstream: std::collections::HashMap<i64, Vec<i64>>,
) -> Vec<GroupUsage> {
    let mut totals = std::collections::BTreeMap::new();
    for (upstream, requests, failed, cost) in rows {
        for group_id in groups_for_upstream.remove(&upstream).into_iter().flatten() {
            let group = totals.entry(group_id).or_insert(GroupUsage {
                group_id,
                requests: 0,
                failed: 0,
                cost: 0,
            });
            group.requests = group.requests.saturating_add(unsigned(requests));
            group.failed = group.failed.saturating_add(unsigned(failed));
            group.cost = group.cost.saturating_add(cost);
        }
    }
    totals.into_values().collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::request_logs::tests::{logs, row};

    #[tokio::test]
    async fn hourly_requests_keep_partial_hours_and_separate_channels() {
        let logs = logs().await;
        let mut other = row(3_600_001, None, "a");
        other.upstream_id = Some(2);
        logs.insert(&[
            row(1_000, None, "a"),
            row(2_000, None, "b"),
            row(3_600_000, None, "a"),
            other,
        ])
        .await
        .unwrap();
        let mut activity = logs.upstream_hourly_requests(1_001).await.unwrap();
        activity.sort_unstable();
        assert_eq!(activity, [(1, 0, 1), (1, 3_600_000, 1), (2, 3_600_000, 1)]);
    }

    #[tokio::test]
    async fn usage_per_upstream_and_model_keeps_the_newest_result() {
        let logs = logs().await;
        let mut failed = row(2_000, None, "a");
        failed.status = 404;
        failed.outcome = Outcome::GatewayError;
        failed.created_at = 500;
        failed.first_byte_ms = Some(50);
        let mut first = row(1_000, None, "a");
        first.first_byte_ms = Some(10);
        let mut unmatched = row(1_500, None, "b");
        unmatched.first_byte_ms = None;
        let mut fast = row(2_500, None, "b");
        fast.first_byte_ms = Some(20);
        let mut other = row(3_000, None, "a");
        other.upstream_id = Some(2);
        other.first_byte_ms = None;
        logs.insert(&[first, failed, unmatched, fast, other])
            .await
            .unwrap();
        let report = logs.upstream_usage_report(0).await.unwrap();
        let mut previous = logs.usage_by_upstream(0).await.unwrap();
        previous.sort_by_key(|row| row.upstream_id);
        assert_eq!(report.upstreams, previous);
        assert_eq!(report.upstreams[0].avg_first_byte_ms, Some(27));
        assert_eq!(report.upstreams[0].last_used_at, 2_500);
        assert_eq!(report.upstreams[1].avg_first_byte_ms, None);
        let mut got: Vec<_> = report
            .models
            .into_iter()
            .filter(|row| row.upstream_id == 1)
            .collect();
        got.sort_by(|x, y| x.model.cmp(&y.model));
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].requests, got[0].failed), (2, 1));
        assert_eq!(
            (got[0].last_at, got[0].last_status, got[0].last_ok),
            (500, 404, false)
        );
        assert_eq!((got[1].model.as_str(), got[1].last_ok), ("b", true));
    }

    #[tokio::test]
    async fn usage_totals() {
        let l = logs().await;
        let mut failed = row(5, Some(1), "a");
        failed.status = 502;
        let mut gone = row(6, Some(2), "a");
        gone.outcome = Outcome::ClientGone;
        l.insert(&[
            row(1, Some(1), "a"),
            row(2, Some(1), "b"),
            failed,
            gone,
            row(0, Some(1), "old"),
        ])
        .await
        .unwrap();
        let all = l.usage_by_model(1, None).await.unwrap();
        assert_eq!(all.len(), 2, "rows before `since` are left out");
        assert_eq!(all[0].model, "a");
        assert_eq!((all[0].requests, all[0].failed), (3, 2));
        assert_eq!(all[0].input_tokens, 30);
        let one = l
            .usage_by_model(0, Some(UsageSubject::ApiKey(2)))
            .await
            .unwrap();
        assert_eq!((one.len(), one[0].requests), (1, 1));
    }

    #[tokio::test]
    async fn daily_usage_outlives_the_logs_and_follows_the_time_zone() {
        let l = logs().await;
        let hour = 3_600_000;
        // 2026-01-01 23:30 UTC and 2026-01-02 00:30 UTC, one account; a
        // failed one and one for another account.
        let jan1 = 1_767_225_600_000 + 23 * hour + hour / 2;
        let mut a = row(jan1, None, "gpt");
        a.user_id = Some(7);
        let mut b = row(jan1 + hour, None, "gpt");
        b.user_id = Some(7);
        let mut c = row(jan1 + hour, None, "claude");
        c.user_id = Some(8);
        c.status = 500;
        l.insert(&[a, b]).await.unwrap();
        l.insert(&[c]).await.unwrap();
        // Pruned from the logs, kept in the totals.
        l.prune(i64::MAX, 100).await.unwrap();

        let utc = l.daily_usage(0, 0, None).await.unwrap();
        let days: Vec<(&str, &str, u64, u64)> = utc
            .iter()
            .map(|d| (d.day.as_str(), d.model.as_str(), d.requests, d.failed))
            .collect();
        assert_eq!(
            days,
            [
                ("2026-01-01", "gpt", 1, 0),
                ("2026-01-02", "claude", 1, 1),
                ("2026-01-02", "gpt", 1, 0)
            ]
        );
        // Every token counts: 10 in, 7 out, 3 + 1 cache, 2 reasoning.
        assert_eq!(utc[0].tokens, 23);
        assert_eq!(utc[0].cost, 42);

        // At UTC+8 both of account 7's requests fall on 2 January.
        let east = l.daily_usage(0, 8 * 3600, Some(7)).await.unwrap();
        assert_eq!(east.len(), 1);
        assert_eq!((east[0].day.as_str(), east[0].requests), ("2026-01-02", 2));
        // A batch adds to the hours already there.
        let mut d = row(jan1, None, "gpt");
        d.user_id = Some(7);
        l.insert(&[d]).await.unwrap();
        let again = l.daily_usage(0, 8 * 3600, Some(7)).await.unwrap();
        assert_eq!(again[0].requests, 3);
    }

    #[test]
    fn percentiles_by_nearest_rank() {
        let v: Vec<u32> = (1..=100).collect();
        assert_eq!(nearest_rank(&v, 50), Some(50));
        assert_eq!(nearest_rank(&v, 95), Some(95));
        assert_eq!(nearest_rank(&[7], 95), Some(7));
        assert_eq!(nearest_rank(&[], 50), None);
    }

    #[tokio::test]
    async fn an_api_keys_usage_has_its_models_days_and_latency() {
        let l = logs().await;
        let day = 86_400_000;
        let base = 1_767_225_600_000; // 2026-01-01 00:00 UTC
        let mut rows = Vec::new();
        for i in 0..10 {
            let mut r = row(base + i * 60_000, Some(1), "gpt");
            r.first_byte_ms = Some(100 + u32::try_from(i).unwrap() * 10);
            r.duration_ms = 1000;
            rows.push(r);
        }
        let mut other_day = row(base + day, Some(1), "claude");
        other_day.status = 500;
        rows.push(other_day);
        // Another API key's request is left out.
        rows.push(row(base, Some(2), "gpt"));
        l.insert(&rows).await.unwrap();

        let r = l
            .usage_report(UsageSubject::ApiKey(1), 0, 0, 1000)
            .await
            .unwrap();
        assert_eq!(r.sampled, 11);
        let models: Vec<(&str, u64, u64)> = r
            .models
            .iter()
            .map(|m| (m.model.as_str(), m.requests, m.failed))
            .collect();
        assert_eq!(models, [("gpt", 10, 0), ("claude", 1, 1)]);
        let days: Vec<(&str, &str)> = r
            .days
            .iter()
            .map(|d| (d.day.as_str(), d.model.as_str()))
            .collect();
        assert_eq!(days, [("2026-01-01", "gpt"), ("2026-01-02", "claude")]);
        let gpt = r.latency["gpt"];
        assert_eq!(
            (gpt.first_byte_p50, gpt.first_byte_p95),
            (Some(140), Some(190))
        );
        assert_eq!(gpt.duration_p50, Some(1000));

        // A sample of one: only the newest request is measured.
        let newest = l
            .usage_report(UsageSubject::ApiKey(1), 0, 0, 1)
            .await
            .unwrap();
        assert_eq!(newest.sampled, 1);
        assert!(newest.latency.contains_key("claude"));
        assert!(!newest.latency.contains_key("gpt"));
    }

    #[tokio::test]
    async fn a_report_covers_only_its_upstream_or_account() {
        let l = logs().await;
        let mut a = row(1_000, Some(1), "gpt");
        a.upstream_id = Some(7);
        a.user_id = Some(3);
        let mut b = row(2_000, Some(2), "claude");
        b.upstream_id = Some(8);
        b.user_id = Some(4);
        l.insert(&[a, b]).await.unwrap();

        let upstream = l
            .usage_report(UsageSubject::Upstream(7), 0, 0, 100)
            .await
            .unwrap();
        assert_eq!(upstream.sampled, 1);
        assert_eq!(upstream.models[0].model, "gpt");
        let account = l
            .usage_report(UsageSubject::Account(4), 0, 0, 100)
            .await
            .unwrap();
        assert_eq!(account.sampled, 1);
        assert_eq!(account.days[0].model, "claude");
        let nobody = l
            .usage_report(UsageSubject::Account(9), 0, 0, 100)
            .await
            .unwrap();
        assert!(nobody.models.is_empty() && nobody.days.is_empty());
    }
}
