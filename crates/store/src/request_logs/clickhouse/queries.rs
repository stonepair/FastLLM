use std::fmt::Write as _;

use super::{ClickHouseLogs, csv};
use crate::StoreError;
use crate::request_logs::{
    ApiKeyUsage, DailyUsage, LogFacet, LogQuery, ModelUsage, RequestLogRecord, UpstreamModelUsage,
    UpstreamUsage, UpstreamUsageReport, UsageReport, UsageSubject,
    usage::{DayRow, LatencyRow, ModelRow, UpstreamModelMetrics, daily_usage, model_usage, report},
};

const FAILED: &str = "status >= 400 OR outcome != 'Complete'";
const COUNTS: &str =
    "count() AS requests, countIf(status >= 400 OR outcome != 'Complete') AS failed";
const COST: &str = "sum(ifNull(cost, 0))";
const TOKENS: &str =
    "sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens)";

fn literal(value: &str) -> String {
    // Hex keeps control characters and arbitrary UTF-8 out of the SQL grammar.
    format!("unhex('{}')", hex::encode(value))
}

fn scope(q: &LogQuery) -> String {
    let mut conditions = String::from("WHERE 1");
    for (clause, value) in [
        ("api_key_id =", q.api_key_id),
        ("upstream_id =", q.upstream_id),
        ("member_id =", q.member_id),
        ("created_at >=", q.since_ms),
        ("created_at <", q.until_ms),
    ] {
        if let Some(value) = value {
            let _ = write!(conditions, " AND {clause} {value}");
        }
    }
    if let Some(group) = q.group_id {
        let _ = write!(conditions, " AND route_groups LIKE '%,{group},%'");
    }
    if !q.account_id.is_empty() {
        let _ = write!(conditions, " AND user_id IN ({})", csv(&q.account_id));
    }
    if let Some(origin) = q.origin {
        let _ = write!(conditions, " AND origin = {}", literal(origin.as_str()));
    }
    conditions
}

fn subject_clause(subject: Option<UsageSubject>) -> String {
    subject.map_or_else(String::new, |subject| {
        format!(" AND {} = {}", subject.column(), subject.id())
    })
}

impl ClickHouseLogs {
    pub(in crate::request_logs) async fn list(
        &self,
        q: &LogQuery,
    ) -> Result<Vec<RequestLogRecord>, StoreError> {
        let source = self.live_source();
        let mut conditions = scope(q);
        if let Some(id) = q.before_id {
            let _ = write!(conditions, " AND id < {id}");
        }
        if let Some(failed) = q.failed {
            let _ = write!(conditions, " AND ({FAILED}) = {}", u8::from(failed));
        }
        if let Some(request_id) = &q.request_id {
            let _ = write!(conditions, " AND request_id = {}", literal(request_id));
        }
        if !q.model.is_empty() {
            let names: Vec<_> = q.model.iter().map(|name| literal(name)).collect();
            let _ = write!(conditions, " AND model IN ({})", csv(&names));
        }
        if !q.status.is_empty() {
            let _ = write!(conditions, " AND status IN ({})", csv(&q.status));
        }
        self.objects(&format!(
            "SELECT * FROM {source} {conditions} ORDER BY id DESC LIMIT {}",
            q.limit.clamp(1, 1000)
        ))
        .await
    }

    pub(in crate::request_logs) async fn facets(
        &self,
        q: &LogQuery,
    ) -> Result<Vec<LogFacet>, StoreError> {
        let source = self.live_source();
        self.objects(&format!(
            "SELECT model, status, count() AS count FROM {source} {} GROUP BY model, status",
            scope(q)
        ))
        .await
    }

    pub(in crate::request_logs) async fn account_counts(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<(i64, i64)>, StoreError> {
        let source = self.live_source();
        let conditions = scope(&LogQuery {
            since_ms,
            until_ms,
            ..Default::default()
        });
        self.tuples(&format!(
            "SELECT user_id, count() FROM {source} {conditions} AND user_id IS NOT NULL GROUP BY user_id"
        )).await
    }

    pub(in crate::request_logs) async fn usage_by_upstream(
        &self,
        since: i64,
    ) -> Result<Vec<UpstreamUsage>, StoreError> {
        if let Some(query) = self.hourly_query(since,
            "SELECT upstream_id, sum(requests) AS requests, sum(failed) AS failed,
                    toUInt32(floor(sum(first_byte_sum) / nullIf(sum(first_byte_count), 0) + 0.5)) AS avg_first_byte_ms,
                    max(last_used_at) AS last_used_at
                 FROM stats WHERE upstream_id IS NOT NULL GROUP BY upstream_id",
        ) {
            return self.objects(&query).await;
        }
        let source = self.live_source();
        self.objects(&format!(
            "SELECT upstream_id, {COUNTS}, toUInt32(floor(avgOrNull(first_byte_ms) + 0.5)) AS avg_first_byte_ms,
                max(created_at) AS last_used_at
             FROM {source} WHERE created_at >= {since} AND upstream_id IS NOT NULL GROUP BY upstream_id"
        )).await
    }

    pub(in crate::request_logs) async fn usage_by_upstream_model(
        &self,
        since: i64,
    ) -> Result<Vec<UpstreamModelUsage>, StoreError> {
        Ok(self
            .upstream_model_metrics(since)
            .await?
            .into_iter()
            .map(|row| row.model)
            .collect())
    }

    pub(in crate::request_logs) async fn upstream_hourly_requests(
        &self,
        since: i64,
    ) -> Result<Vec<(i64, i64, u64)>, StoreError> {
        let query = self
            .hourly_query_with_buckets(
                since,
                "SELECT upstream_id, bucket, sum(requests)
             FROM stats WHERE upstream_id IS NOT NULL GROUP BY upstream_id, bucket",
                true,
            )
            .unwrap_or_else(|| {
                let source = self.live_source();
                format!(
                    "SELECT upstream_id, intDiv(created_at, 3600000) * 3600000 AS bucket, count()
                 FROM {source} WHERE created_at >= {since} AND upstream_id IS NOT NULL
                 GROUP BY upstream_id, bucket"
                )
            });
        self.tuples(&query).await
    }

    pub(in crate::request_logs) async fn upstream_usage_report(
        &self,
        since: i64,
    ) -> Result<UpstreamUsageReport, StoreError> {
        Ok(UpstreamUsageReport::from_models(
            self.upstream_model_metrics(since).await?,
        ))
    }

    async fn upstream_model_metrics(
        &self,
        since: i64,
    ) -> Result<Vec<UpstreamModelMetrics>, StoreError> {
        let query = self.hourly_query(since,
            "SELECT upstream_id, model, sum(requests) AS requests, sum(failed) AS failed,
                    argMax(last_at, last_id) AS last_at, argMax(last_status, last_id) AS last_status,
                    argMax(last_ok, last_id) AS last_ok, sum(first_byte_sum) AS first_byte_sum,
                    sum(first_byte_count) AS first_byte_count, max(last_used_at) AS last_used_at
             FROM stats WHERE upstream_id IS NOT NULL GROUP BY upstream_id, model",
        ).unwrap_or_else(|| {
            let source = self.live_source();
            format!(
                "SELECT upstream_id, model, {COUNTS}, argMax(created_at, id) AS last_at,
                    argMax(status, id) AS last_status,
                    toBool(argMax(status < 400 AND outcome IN ('Complete', 'ClientGone'), id)) AS last_ok,
                    sum(toUInt64(ifNull(first_byte_ms, 0))) AS first_byte_sum,
                    count(first_byte_ms) AS first_byte_count, max(created_at) AS last_used_at
                 FROM {source} WHERE created_at >= {since} AND upstream_id IS NOT NULL
                 GROUP BY upstream_id, model"
            )
        });
        self.objects(&query).await
    }

    pub(in crate::request_logs) async fn usage_by_api_key(
        &self,
        since: i64,
    ) -> Result<Vec<ApiKeyUsage>, StoreError> {
        let source = self.live_source();
        self.objects(&format!(
            "SELECT api_key_id, {COUNTS}, {COST} AS cost, sum(input_tokens) AS input_tokens,
                sum(output_tokens) AS output_tokens
             FROM {source} WHERE created_at >= {since} AND api_key_id IS NOT NULL GROUP BY api_key_id"
        )).await
    }

    pub(in crate::request_logs) async fn upstream_counts(
        &self,
        since: i64,
    ) -> Result<Vec<(i64, i64, i64, i64)>, StoreError> {
        let source = self.live_source();
        self.tuples(&format!(
            "SELECT upstream_id, {COUNTS}, {COST} FROM {source}
             WHERE created_at >= {since} AND upstream_id IS NOT NULL GROUP BY upstream_id"
        ))
        .await
    }

    async fn model_rows(
        &self,
        since: i64,
        subject: Option<UsageSubject>,
    ) -> Result<Vec<ModelRow>, StoreError> {
        let source = self.live_source();
        self.tuples(&format!(
            "SELECT model, {COUNTS}, sum(input_tokens), sum(cache_read_tokens), sum(cache_write_tokens),
                sum(output_tokens), sum(reasoning_tokens), {COST}
             FROM {source} WHERE created_at >= {since} {} GROUP BY model ORDER BY requests DESC, model",
            subject_clause(subject)
        )).await
    }

    pub(in crate::request_logs) async fn usage_by_model(
        &self,
        since: i64,
        subject: Option<UsageSubject>,
    ) -> Result<Vec<ModelUsage>, StoreError> {
        if subject.is_none()
            && let Some(query) = self.hourly_query(
                since,
                "SELECT model, sum(requests) AS n, sum(failed), sum(input_tokens),
                    sum(cache_read_tokens), sum(cache_write_tokens), sum(output_tokens),
                    sum(reasoning_tokens), sum(cost)
                 FROM stats GROUP BY model ORDER BY n DESC, model",
            )
        {
            return Ok(self
                .tuples::<ModelRow>(&query)
                .await?
                .into_iter()
                .map(model_usage)
                .collect());
        }
        Ok(self
            .model_rows(since, subject)
            .await?
            .into_iter()
            .map(model_usage)
            .collect())
    }

    pub(in crate::request_logs) async fn usage_buckets(
        &self,
        w: crate::UsageWindow,
    ) -> Result<Vec<crate::UsageBucket>, StoreError> {
        let source = self.live_source();
        let key = if w.by_key { "api_key_id" } else { "NULL" };
        let mut sql = format!(
            "SELECT intDiv(created_at - {}, {}) AS bucket, model, {key}, count(), {COST},
            sum(cache_read_tokens), sum(input_tokens + cache_write_tokens), sum(output_tokens + reasoning_tokens)
            FROM {source} WHERE created_at >= {} AND created_at < {}",
            w.since, w.step(), w.since, w.until);
        if let Some(id) = w.project {
            let _ = write!(sql, " AND project_id = {id}");
        }
        if let Some(id) = w.key {
            let _ = write!(sql, " AND api_key_id = {id}");
        }
        sql.push_str(" GROUP BY bucket, model");
        if w.by_key {
            sql.push_str(", api_key_id");
        }
        self.tuples(&sql).await
    }

    async fn day_rows(
        &self,
        since: i64,
        offset: i32,
        subject: Option<UsageSubject>,
    ) -> Result<Vec<DayRow>, StoreError> {
        let source = self.live_source();
        self.tuples(&format!(
            "SELECT formatDateTime(fromUnixTimestamp64Milli(created_at + {offset} * 1000, 'UTC'), '%F') AS day,
                model, {COUNTS}, {TOKENS}, {COST}
             FROM {source} WHERE created_at >= {since} {} GROUP BY day, model ORDER BY day, model",
            subject_clause(subject)
        )).await
    }

    pub(in crate::request_logs) async fn daily_usage(
        &self,
        since: i64,
        offset: i32,
        account: Option<i64>,
    ) -> Result<Vec<DailyUsage>, StoreError> {
        let since_hour = since / 3_600_000 * 3_600_000;
        Ok(self
            .day_rows(since_hour, offset, account.map(UsageSubject::Account))
            .await?
            .into_iter()
            .map(daily_usage)
            .collect())
    }

    pub(in crate::request_logs) async fn usage_report(
        &self,
        subject: UsageSubject,
        since: i64,
        offset: i32,
        sample: u32,
    ) -> Result<UsageReport, StoreError> {
        let source = self.live_source();
        let samples_query = format!(
            "SELECT model, first_byte_ms, duration_ms FROM {source} WHERE created_at >= {since} {}
             ORDER BY created_at DESC, id DESC LIMIT {}",
            subject_clause(Some(subject)),
            sample.max(1)
        );
        let (models, days, samples) = tokio::try_join!(
            self.model_rows(since, Some(subject)),
            self.day_rows(since, offset, Some(subject)),
            self.tuples::<LatencyRow>(&samples_query)
        )?;
        Ok(report(models, days, samples))
    }
}
