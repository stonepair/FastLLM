//! Hourly operational snapshots. An INSERT view tracks changes to the
//! immutable anchor hour, while each snapshot aggregates current versions
//! by the original report timestamp.

use std::sync::atomic::Ordering;

use uuid::Uuid;

use super::{ClickHouseLogs, SOURCE, TABLE};
use crate::StoreError;
use crate::repository::{database_seconds, with_db};
use crate::request_logs::RequestLogs;

const HOUR: i64 = 3_600_000;
const LOOKBACK_HOURS: u32 = 31 * 24 + 1;
const SUMMARY_DAYS: u32 = 90;
const EXPIRY_MARGIN_MS: i64 = 5 * 60_000;
const SNAPSHOTS: &str = "fastllm_request_log_hourly";
const REVISIONS: &str = "fastllm_request_log_hourly_revisions";
const STAGING: &str = "request_log_hourly_staging";
const ANCHOR: &str = "intDiv(retention_anchor, 3600000) * 3600000";
const SCHEMA: &str = "(anchor_hour Int64, revision UInt64, marker Bool,
    bucket Int64, upstream_id Nullable(Int64), model String,
    requests UInt64, failed UInt64, input_tokens UInt64, cache_read_tokens UInt64,
    cache_write_tokens UInt64, output_tokens UInt64, reasoning_tokens UInt64, cost Int64,
    first_byte_sum UInt64, first_byte_count UInt64, last_used_at Int64, last_id Int64,
    last_at Int64, last_status UInt16, last_ok Bool)
    ENGINE = MergeTree PARTITION BY anchor_hour ORDER BY (marker, bucket, model)";
const DIMS: &str = "upstream_id, model";
const VALUES: &str = "requests, failed, input_tokens, cache_read_tokens, cache_write_tokens,
    output_tokens, reasoning_tokens, cost, first_byte_sum, first_byte_count, last_used_at,
    last_id, last_at, last_status, last_ok";
const TOTALS: &str =
    "count() AS requests, countIf(status >= 400 OR outcome != 'Complete') AS failed,
    sum(input_tokens), sum(cache_read_tokens), sum(cache_write_tokens), sum(output_tokens),
    sum(reasoning_tokens), sum(ifNull(cost, 0)), sum(toUInt64(ifNull(first_byte_ms, 0))),
    count(first_byte_ms), max(created_at), max(id), argMax(created_at, id), argMax(status, id),
    toBool(argMax(status < 400 AND outcome IN ('Complete', 'ClientGone'), id))";

fn summary_schema() -> String {
    format!(
        "{SCHEMA} TTL toDateTime(intDiv(anchor_hour, 1000), 'UTC') + toIntervalDay({SUMMARY_DAYS})"
    )
}

fn floor_hour(ms: i64) -> i64 {
    ms.saturating_sub(ms.rem_euclid(HOUR))
}

fn ceil_hour(ms: i64) -> i64 {
    let hour = floor_hour(ms);
    if hour == ms {
        hour
    } else {
        hour.saturating_add(HOUR)
    }
}

impl RequestLogs {
    /// Let one gateway refresh ClickHouse summaries during this interval.
    /// The database-clock lease expires if the gateway stops.
    ///
    /// # Errors
    /// Fails if the business database cannot acquire the lease.
    pub async fn claim_clickhouse_hourly_refresh(&self) -> Result<Option<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = database_seconds!(Db, &mut *conn, dialect);
            let until = now + 300;
            let result = sqlx::QueryBuilder::<Db>::new(
                "UPDATE request_log_delivery_identity SET hourly_refresh_until = ",
            )
            .push_bind(until)
            .push(" WHERE singleton = 1 AND hourly_refresh_until <= ")
            .push_bind(now)
            .build()
            .execute(&mut *conn)
            .await?;
            Ok((result.rows_affected() == 1).then_some(until))
        })
    }

    /// Make the next refresh eligible after a short cooldown.
    ///
    /// # Errors
    /// Fails if the business database cannot release its lease.
    pub async fn finish_clickhouse_hourly_refresh(&self, until: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = database_seconds!(Db, &mut *conn, dialect);
            sqlx::QueryBuilder::<Db>::new(
                "UPDATE request_log_delivery_identity SET hourly_refresh_until = ",
            )
            .push_bind(now + 45)
            .push(" WHERE singleton = 1 AND hourly_refresh_until = ")
            .push_bind(until)
            .build()
            .execute(&mut *conn)
            .await?;
            Ok(())
        })
    }
}

impl ClickHouseLogs {
    async fn supports_hourly(&self) -> Result<bool, StoreError> {
        let settings: Vec<(u64,)> = self.tuples(
            "SELECT count() FROM system.settings WHERE name = 'enable_shared_storage_snapshot_in_query'",
        ).await?;
        Ok(settings.first() == Some(&(1,)))
    }

    async fn prepare_hourly(&self) -> Result<bool, StoreError> {
        if self.hourly_ready.load(Ordering::Acquire) {
            return Ok(true);
        }
        if !self.supports_hourly().await? {
            return Ok(false);
        }
        self.execute(
            &format!(
                "CREATE TABLE IF NOT EXISTS {SNAPSHOTS} {}",
                summary_schema()
            ),
            None,
        )
        .await?;
        let indexes: Vec<(u64,)> = self.tuples(&format!(
            "SELECT count() FROM system.data_skipping_indices
             WHERE database = currentDatabase() AND table = '{TABLE}' AND name = 'fastllm_hourly_anchor'"
        )).await?;
        if indexes.first() == Some(&(0,)) {
            self.execute(
                &format!(
                    "ALTER TABLE {TABLE} ADD INDEX IF NOT EXISTS fastllm_hourly_anchor ({ANCHOR})
                 TYPE minmax GRANULARITY 1"
                ),
                None,
            )
            .await?;
            self.execute(&format!(
                "ALTER TABLE {TABLE} MATERIALIZE INDEX fastllm_hourly_anchor SETTINGS mutations_sync = 0"
            ), None).await?;
        }
        self.execute(
            &format!(
                "CREATE TABLE IF NOT EXISTS {REVISIONS}
             (anchor_hour Int64, revision SimpleAggregateFunction(sum, UInt64))
             ENGINE = AggregatingMergeTree ORDER BY anchor_hour
             TTL toDateTime(intDiv(anchor_hour, 1000), 'UTC') + toIntervalDay({SUMMARY_DAYS})
             SETTINGS fsync_after_insert = 1, fsync_part_directory = 1"
            ),
            None,
        )
        .await?;
        self.execute(&format!(
            "CREATE MATERIALIZED VIEW IF NOT EXISTS fastllm_request_log_hourly_changes TO {REVISIONS}
             AS SELECT {ANCHOR} AS anchor_hour, count() AS revision FROM {TABLE} GROUP BY anchor_hour"
        ), None).await?;
        self.hourly_ready.store(true, Ordering::Release);
        Ok(true)
    }

    /// Check for the shared summary schema initialized by another gateway.
    ///
    /// # Errors
    /// Fails if the ClickHouse schema cannot be read.
    pub async fn detect_hourly(&self) -> Result<(), StoreError> {
        if !self.hourly_ready.load(Ordering::Acquire) {
            let tables: Vec<(u64,)> = self
                .tuples(&format!(
                    "SELECT count() FROM system.tables WHERE database = currentDatabase()
                 AND name IN ('{SNAPSHOTS}', '{REVISIONS}', 'fastllm_request_log_hourly_changes')"
                ))
                .await?;
            if tables.first() == Some(&(3,)) && self.supports_hourly().await? {
                self.hourly_ready.store(true, Ordering::Release);
            }
        }
        Ok(())
    }

    fn hourly_catalog(&self, now: i64) -> String {
        let days = self.retention_days.load(Ordering::Relaxed);
        let archived = if days == 0 {
            String::new()
        } else {
            let hour = floor_hour(now - i64::from(days) * 86_400_000);
            format!(" OR manifest.anchor_hour < {hour}")
        };
        format!(
            "revisions AS (SELECT anchor_hour, sum(revision) AS revision FROM {REVISIONS} GROUP BY anchor_hour),
             ready AS (
                 SELECT manifest.anchor_hour FROM {SNAPSHOTS} AS manifest
                 LEFT JOIN revisions USING (anchor_hour)
                 WHERE marker AND (manifest.revision = ifNull(revisions.revision, 0){archived})
             )"
        )
    }

    /// Refresh a bounded set of completed anchors. Results are stored in ClickHouse
    /// and shared by every gateway.
    ///
    /// # Errors
    /// Fails if ClickHouse cannot read or atomically publish the snapshots.
    pub async fn refresh_hourly(&self, now: i64) -> Result<(), StoreError> {
        if !self.prepare_hourly().await? {
            return Ok(());
        }
        let end = floor_hour(now);
        let days = self.retention_days.load(Ordering::Relaxed);
        let start = if days == 0 {
            end - i64::from(LOOKBACK_HOURS) * HOUR
        } else {
            (end - i64::from(LOOKBACK_HOURS) * HOUR).max(ceil_hour(
                now - i64::from(days) * 86_400_000 + EXPIRY_MARGIN_MS,
            ))
        };
        let catalog = self.hourly_catalog(now);
        let hours: Vec<(i64, u64)> = self
            .tuples(&format!(
                "WITH {catalog},
             candidates AS (
                 SELECT {end} - (toInt64(number) + 1) * {HOUR} AS anchor_hour
                 FROM numbers({LOOKBACK_HOURS})
                 WHERE anchor_hour >= {start} AND anchor_hour NOT IN (SELECT anchor_hour FROM ready)
             )
             SELECT candidates.anchor_hour, ifNull(revisions.revision, 0)
             FROM candidates LEFT JOIN revisions USING (anchor_hour)
             ORDER BY candidates.anchor_hour DESC LIMIT 4"
            ))
            .await?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
        for (hour, revision) in hours {
            tokio::time::timeout_at(deadline, self.refresh_hour(hour, revision))
                .await
                .map_err(|_| StoreError::ClickHouse("hourly refresh timed out".into()))??;
        }
        Ok(())
    }

    async fn refresh_hour(&self, hour: i64, revision: u64) -> Result<(), StoreError> {
        let session = Uuid::now_v7().simple().to_string();
        let until = hour + HOUR;
        self.execute_in_session(
            &format!("CREATE TEMPORARY TABLE {STAGING} {}", summary_schema()),
            None,
            Some(&session),
        )
        .await?;
        self.execute_in_session(
            &format!(
                "INSERT INTO {STAGING}
                 SELECT {hour}, {revision}, false, intDiv(created_at, {HOUR}) * {HOUR} AS bucket,
                    {DIMS}, {TOTALS}
                 FROM {SOURCE}
                 PREWHERE {ANCHOR} = {hour}
                 WHERE retention_anchor >= {hour} AND retention_anchor < {until}
                 GROUP BY bucket, {DIMS}"
            ),
            None,
            Some(&session),
        )
        .await?;
        self.execute_in_session(
            &format!("INSERT INTO {STAGING} (anchor_hour, revision, marker) VALUES ({hour}, {revision}, true)"),
            None, Some(&session),
        ).await?;
        self.execute_in_session(
            &format!("ALTER TABLE {SNAPSHOTS} REPLACE PARTITION {hour} FROM {STAGING}"),
            None,
            Some(&session),
        )
        .await?;
        self.execute_in_session(
            &format!("DROP TEMPORARY TABLE {STAGING}"),
            None,
            Some(&session),
        )
        .await?;
        Ok(())
    }

    pub(super) fn hourly_query(&self, since: i64, select: &str) -> Option<String> {
        self.hourly_query_with_buckets(since, select, false)
    }

    pub(super) fn hourly_query_with_buckets(
        &self,
        since: i64,
        select: &str,
        include_buckets: bool,
    ) -> Option<String> {
        if !self.hourly_ready.load(Ordering::Acquire) {
            return None;
        }
        let now = fastllm_core::clock::unix_millis();
        let catalog = self.hourly_catalog(now);
        let first_whole = ceil_hour(since);
        if first_whole >= floor_hour(now) {
            return None;
        }
        let visible = self.retention_condition().unwrap_or_else(|| "1".into());
        let (edge_anchor, edge_time) = if first_whole == since {
            (String::new(), String::new())
        } else {
            let edge_hour = floor_hour(since);
            (
                format!(
                    " OR {ANCHOR} IN (SELECT anchor_hour FROM {SNAPSHOTS} WHERE NOT marker AND bucket = {edge_hour})"
                ),
                format!(
                    " AND ({ANCHOR} NOT IN (SELECT anchor_hour FROM ready) OR created_at < {first_whole})"
                ),
            )
        };
        let (snapshot_bucket, live_bucket) = if include_buckets {
            (
                "bucket, ",
                "intDiv(created_at, 3600000) * 3600000 AS bucket, ",
            )
        } else {
            ("", "")
        };
        Some(format!(
            "WITH {catalog}, stats AS (
                 SELECT {snapshot_bucket}{DIMS}, {VALUES}
                 FROM {SNAPSHOTS}
                 WHERE NOT marker AND anchor_hour IN (SELECT anchor_hour FROM ready) AND bucket >= {first_whole}
                 UNION ALL
                 SELECT {live_bucket}{DIMS}, {TOTALS}
                 FROM {SOURCE}
                 PREWHERE ({ANCHOR} NOT IN (SELECT anchor_hour FROM ready){edge_anchor})
                 WHERE {visible} AND created_at >= {since}{edge_time}
                 GROUP BY {snapshot_bucket}{DIMS}
             )
             {select} SETTINGS enable_shared_storage_snapshot_in_query = 1"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_logs::{Outcome, tests::row};

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_CLICKHOUSE_URL"]
    async fn clickhouse_hourly_matches_detail_and_repairs_late_versions() {
        let url = std::env::var("FASTLLM_TEST_CLICKHOUSE_URL").unwrap();
        let logs = ClickHouseLogs::open(&url).unwrap().test_database().await;
        logs.prepare(&Uuid::now_v7().to_string()).await.unwrap();
        let now = fastllm_core::clock::unix_millis();
        let hour = floor_hour(now) - 2 * HOUR;
        let before = crate::request_logs::RequestLogRecord {
            id: 1,
            ..row(hour + 1, None, "before")
        };
        let recovered = crate::request_logs::RequestLogRecord {
            id: 2,
            status: 503,
            outcome: Outcome::GatewayError,
            ..row(hour + 3, None, "placeholder")
        };
        let newer = crate::request_logs::RequestLogRecord {
            id: 3,
            ..row(floor_hour(now) + 1, None, "newer")
        };
        logs.insert_history(&[before, newer]).await.unwrap();
        logs.insert_events(&[(recovered.clone(), 1, hour)])
            .await
            .unwrap();

        let since = hour + 2;
        let detail = logs.usage_by_model(since, None).await.unwrap();
        let upstream = logs.usage_by_upstream(since).await.unwrap();
        let mut activity = logs.upstream_hourly_requests(since).await.unwrap();
        activity.sort_unstable();
        assert_eq!(activity, [(1, hour, 1), (1, floor_hour(now), 1)]);
        let mut by_model = logs.usage_by_upstream_model(since).await.unwrap();
        by_model.sort_by(|a, b| a.model.cmp(&b.model));
        let mut combined = logs.upstream_usage_report(since).await.unwrap();
        assert_eq!(combined.upstreams, upstream);
        combined.models.sort_by(|a, b| a.model.cmp(&b.model));
        assert_eq!(combined.models, by_model);
        logs.refresh_hourly(now).await.unwrap();
        assert_eq!(logs.usage_by_model(since, None).await.unwrap(), detail);
        assert_eq!(logs.usage_by_upstream(since).await.unwrap(), upstream);
        let mut rolled_activity = logs.upstream_hourly_requests(since).await.unwrap();
        rolled_activity.sort_unstable();
        assert_eq!(rolled_activity, activity);
        let mut rolled = logs.usage_by_upstream_model(since).await.unwrap();
        rolled.sort_by(|a, b| a.model.cmp(&b.model));
        assert_eq!(rolled, by_model);
        let mut rolled = logs.upstream_usage_report(since).await.unwrap();
        rolled.models.sort_by(|a, b| a.model.cmp(&b.model));
        assert_eq!(rolled, combined);

        let final_row = crate::request_logs::RequestLogRecord {
            id: 2,
            ..row(hour + HOUR + 1, None, "settled")
        };
        logs.insert_events(&[(final_row.clone(), 2, hour), (recovered, 1, hour)])
            .await
            .unwrap();
        let pending = logs.usage_by_model(since, None).await.unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|r| (r.model.as_str(), r.requests))
                .collect::<Vec<_>>(),
            [("newer", 1), ("settled", 1)]
        );
        // A new reader sees the durable snapshots and refreshes the invalidated anchor.
        let reader = ClickHouseLogs {
            hourly_ready: Default::default(),
            ..logs.clone()
        };
        reader.refresh_hourly(now).await.unwrap();
        assert_eq!(reader.usage_by_model(since, None).await.unwrap(), pending);
        assert_eq!(
            reader.usage_by_model(hour + HOUR, None).await.unwrap(),
            pending
        );
        assert_eq!(reader.usage_by_upstream(since).await.unwrap()[0].failed, 0);
        let archived = hour - 2 * 24 * HOUR;
        logs.insert_history(&[crate::request_logs::RequestLogRecord {
            id: 4,
            ..row(archived + 1, None, "archived")
        }])
        .await
        .unwrap();
        logs.refresh_hour(archived, 1).await.unwrap();
        logs.sync_retention(1).await.unwrap();
        logs.prune(archived + HOUR).await.unwrap();
        assert!(logs.historical_rows(&[4]).await.unwrap().is_empty());
        let totals = reader.usage_by_model(archived, None).await.unwrap();
        assert!(
            totals
                .iter()
                .any(|row| row.model == "archived" && row.requests == 1)
        );
        logs.drop_test_database().await;
    }

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_CLICKHOUSE_URL"]
    #[allow(clippy::print_stdout)]
    async fn clickhouse_hourly_reduces_range_scan() {
        let url = std::env::var("FASTLLM_TEST_CLICKHOUSE_URL").unwrap();
        let logs = ClickHouseLogs::open(&url).unwrap().test_database().await;
        logs.prepare(&Uuid::now_v7().to_string()).await.unwrap();
        assert!(logs.prepare_hourly().await.unwrap());
        let end = floor_hour(fastllm_core::clock::unix_millis());
        let first = end - 30 * 24 * HOUR;
        logs.execute(&format!(
            "INSERT INTO {TABLE} (id, created_at, retention_anchor, model, upstream_id, status,
                 input_tokens, output_tokens, cost, cache_read_tokens, cache_write_tokens, reasoning_tokens)
             SELECT toInt64(number + 1), {first} + toInt64(intDiv(number, 131072)) * 86400000 AS created,
                 created, concat('model-', toString(number % 4)), toInt64(number % 5),
                 if(number % 7 = 0, 502, 200),
                 number % 1000, number % 73, number % 92, number % 37, number % 28, number % 57
             FROM numbers(30 * 131072)"
        ), None).await.unwrap();
        for day in 0..30 {
            logs.refresh_hour(first + day * 24 * HOUR, 131_072)
                .await
                .unwrap();
        }

        for days in [7, 30] {
            let since = end - days * 24 * HOUR;
            let plain = format!(
                "SELECT model, count(), countIf(status >= 400 OR outcome != 'Complete'),
                    sum(input_tokens), sum(cache_read_tokens), sum(cache_write_tokens),
                    sum(output_tokens), sum(reasoning_tokens), sum(ifNull(cost, 0))
                 FROM {SOURCE} WHERE created_at >= {since} GROUP BY model ORDER BY model"
            );
            let accelerated = logs.hourly_query(since,
                "SELECT model, sum(requests), sum(failed), sum(input_tokens), sum(cache_read_tokens),
                    sum(cache_write_tokens), sum(output_tokens), sum(reasoning_tokens), sum(cost)
                 FROM stats GROUP BY model ORDER BY model"
            ).unwrap();
            let plain_tag = format!("plain_{}", Uuid::now_v7().simple());
            let accelerated_tag = format!("hourly_{}", Uuid::now_v7().simple());
            let plain: Vec<crate::request_logs::usage::ModelRow> = logs
                .tuples(&format!("{plain} SETTINGS log_comment = '{plain_tag}'"))
                .await
                .unwrap();
            let accelerated: Vec<crate::request_logs::usage::ModelRow> = logs
                .tuples(&format!("{accelerated}, log_comment = '{accelerated_tag}'"))
                .await
                .unwrap();
            assert_eq!(plain, accelerated);
            assert_eq!(plain.iter().map(|row| row.1).sum::<i64>(), days * 131_072);
            logs.execute("SYSTEM FLUSH LOGS", None).await.unwrap();
            let metrics: Vec<(u64, u64, u64, u64)> = logs.tuples(&format!(
                "SELECT maxIf(read_rows, log_comment = '{plain_tag}'), maxIf(read_rows, log_comment = '{accelerated_tag}'),
                    maxIf(query_duration_ms, log_comment = '{plain_tag}'), maxIf(query_duration_ms, log_comment = '{accelerated_tag}')
                 FROM system.query_log WHERE type = 'QueryFinish'
                    AND log_comment IN ('{plain_tag}', '{accelerated_tag}')"
            )).await.unwrap();
            let (plain_rows, hourly_rows, plain_ms, hourly_ms) = metrics[0];
            println!(
                "{days}d raw: {plain_rows} rows, {plain_ms} ms; hourly: {hourly_rows} rows, {hourly_ms} ms"
            );
            assert!(hourly_rows > 0 && hourly_rows < plain_rows);
        }
        logs.drop_test_database().await;
    }
}
