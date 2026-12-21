//! Offline cross-database copy of retained request detail and operational usage.

use std::collections::BTreeMap;

use sqlx::{Connection, Row};

use super::delivery::{READ_BINDING, TARGET_OCCUPIED, require_empty_target};
use super::retention::RETENTION_FLOOR;
use super::segments::{WEEK_MS, Week};
use super::{ClickHouseLogs, LOG_COLUMNS, RequestLogRecord, RequestLogs, record as map_row};
use crate::StoreError;
use crate::query::Dialect;
use crate::repository::{with_db, write_tx};

pub(super) use recovery::ImportedRecovery;

const BATCH_SIZE: i64 = 500;
const READ_IMPORT: &str = "SELECT source_last_id, source_retired_before
    FROM request_log_history_import WHERE singleton = 1";
const READ_CUTOVER: &str =
    "SELECT outbox_active FROM request_log_delivery_identity WHERE singleton = 1";
const BUSY_CUTOVER: &str =
    "SELECT EXISTS (SELECT 1 FROM billing_holds) OR EXISTS (SELECT 1 FROM request_log_outbox)";
pub(super) const HISTORY_BLOCKS_DELIVERY: &str = "SELECT EXISTS (SELECT 1 FROM request_log_history_import WHERE NOT delivery_enabled OR NOT verified)";
const LOCAL_RECOVERIES: &str = "SELECT EXISTS (SELECT 1 FROM relay_reconciliation)";

fn clickhouse_recovery_pending() -> StoreError {
    StoreError::Invalid(
        "finish outstanding request log reconciliations before ClickHouse cutover".into(),
    )
}

fn clickhouse_history_differs() -> StoreError {
    StoreError::Invalid(
        "ClickHouse history differs from the business source; use a fresh target".into(),
    )
}

const HOURLY_COLUMNS: &str =
    "hour, model, user_id, requests, failed, input_tokens, output_tokens, other_tokens, cost";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RequestLogHistoryCopy {
    pub detail_rows: u64,
    pub hourly_buckets: u64,
    pub recovery_records: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
struct SourceBoundary {
    source_last_id: i64,
    source_retired_before: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
struct HistoryRow {
    record: RequestLogRecord,
    operation_id: Option<String>,
}

#[derive(Clone, Copy)]
struct HistoryTable<'a> {
    name: &'a str,
    // A single table is scanned a week at a time when crossing layouts.
    week_filter: Option<i64>,
}

impl HistoryTable<'static> {
    const SINGLE: Self = Self {
        name: "request_logs",
        week_filter: None,
    };
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct HourlyRow {
    hour: i64,
    model: String,
    user_id: i64,
    requests: i64,
    failed: i64,
    input_tokens: i64,
    output_tokens: i64,
    other_tokens: i64,
    cost: i64,
}

pub(super) fn imported_target_requires_cutover() -> StoreError {
    StoreError::Invalid("a historical request log target requires cutover before delivery".into())
}

fn require_boundary(actual: &SourceBoundary, expected: &SourceBoundary) -> Result<(), StoreError> {
    if actual != expected {
        return Err(StoreError::Invalid(
            "request log source changed since the import started; use a fresh target".into(),
        ));
    }
    Ok(())
}

fn missing_rows<'a, T: PartialEq>(
    source: &'a [T],
    target: &[T],
    table: &str,
) -> Result<&'a [T], StoreError> {
    source.strip_prefix(target).ok_or_else(|| {
        StoreError::Invalid(format!("historical request log copy differs in {table}"))
    })
}

macro_rules! read_detail {
    ($db:ty, $conn:expr, $table:expr, $after:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id, operation_id, ");
        query
            .push(LOG_COLUMNS)
            .push(" FROM ")
            .push($table.name)
            .push(" WHERE 1 = 1");
        if let Some(id) = $after {
            query.push(" AND id > ").push_bind(id);
        }
        if let Some(start) = $table.week_filter {
            query
                .push(" AND created_at >= ")
                .push_bind(start)
                .push(" AND created_at < ")
                .push_bind(start + WEEK_MS);
        }
        let rows = query
            .push(" ORDER BY id LIMIT ")
            .push_bind(BATCH_SIZE)
            .build()
            .persistent(false)
            .fetch_all($conn)
            .await?;
        rows.iter()
            .map(|raw| {
                let record = map_row(raw)?;
                let outcome: &str = raw.try_get("outcome")?;
                let origin: &str = raw.try_get("origin")?;
                if record.outcome.as_str() != outcome || record.origin.as_str() != origin {
                    return Err(StoreError::Invalid(format!(
                        "invalid outcome or origin for historical request log {}",
                        record.id
                    )));
                }
                // API reads normalize invalid legacy values. Copying those
                // values through that representation would change the archive.
                for (field, value) in [
                    ("status", Some(i64::from(record.status))),
                    ("attempts", Some(i64::from(record.attempts))),
                    ("hops", Some(i64::from(record.hops))),
                    ("first_byte_ms", record.first_byte_ms.map(i64::from)),
                    ("duration_ms", Some(i64::from(record.duration_ms))),
                    ("overhead_us", record.overhead_us.map(i64::from)),
                    ("input_tokens", Some(super::clamp(record.input_tokens))),
                    (
                        "cache_read_tokens",
                        Some(super::clamp(record.cache_read_tokens)),
                    ),
                    (
                        "cache_write_tokens",
                        Some(super::clamp(record.cache_write_tokens)),
                    ),
                    (
                        "cache_write_long_tokens",
                        Some(super::clamp(record.cache_write_long_tokens)),
                    ),
                    ("output_tokens", Some(super::clamp(record.output_tokens))),
                    (
                        "reasoning_tokens",
                        Some(super::clamp(record.reasoning_tokens)),
                    ),
                    (
                        "audio_input_tokens",
                        Some(super::clamp(record.audio_input_tokens)),
                    ),
                    (
                        "audio_output_tokens",
                        Some(super::clamp(record.audio_output_tokens)),
                    ),
                    ("web_searches", Some(super::clamp(record.web_searches))),
                    ("web_fetches", Some(super::clamp(record.web_fetches))),
                    (
                        "client_web_fetches",
                        Some(super::clamp(record.client_web_fetches)),
                    ),
                ] {
                    if raw.try_get::<Option<i64>, _>(field)? != value {
                        return Err(StoreError::Invalid(format!(
                            "invalid {field} for historical request log {}",
                            record.id
                        )));
                    }
                }
                Ok(HistoryRow {
                    record,
                    operation_id: raw.try_get("operation_id")?,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?
    }};
}

macro_rules! read_hourly {
    ($db:ty, $conn:expr, $dialect:ident, $after:expr) => {{
        let key = if matches!($dialect, Dialect::Postgres) {
            r#"hour, model COLLATE "C", user_id"#
        } else {
            "hour, model, user_id"
        };
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT ");
        query.push(HOURLY_COLUMNS).push(" FROM hourly_usage");
        if let Some(after) = $after {
            // Expand the composite comparison so MySQL can seek its primary key.
            let model = if matches!($dialect, Dialect::Postgres) {
                r#"model COLLATE "C""#
            } else {
                "model"
            };
            query
                // Anchor the scan on the indexed hour even when PostgreSQL
                // sorts a bucket using a bytewise model collation.
                .push(" WHERE hour >= ")
                .push_bind(after.hour)
                .push(" AND (hour > ")
                .push_bind(after.hour)
                .push(" OR (hour = ")
                .push_bind(after.hour)
                .push(" AND (")
                .push(model)
                .push(" > ")
                .push_bind(&after.model)
                .push(" OR (")
                .push(model)
                .push(" = ")
                .push_bind(&after.model)
                .push(" AND user_id > ")
                .push_bind(after.user_id)
                .push("))))");
        }
        query
            .push(" ORDER BY ")
            .push(key)
            .push(" LIMIT ")
            .push_bind(BATCH_SIZE)
            .build_query_as::<HourlyRow>()
            .fetch_all($conn)
            .await?
    }};
}

macro_rules! lock_import {
    ($db:ty, $conn:expr, $dialect:ident, $boundary:expr) => {{
        let locked = sqlx::QueryBuilder::<$db>::new(READ_IMPORT)
            .push(" AND NOT delivery_enabled")
            .push($dialect.for_update())
            .build_query_as::<SourceBoundary>()
            .fetch_one($conn)
            .await?;
        require_boundary(&locked, $boundary)?;
    }};
}

macro_rules! source_watermark {
    ($conn:expr, $dialect:ident) => {{
        let (weekly, last_id): (bool, i64) = sqlx::query_as(
            "SELECT weekly_enabled, last_id FROM request_log_layout WHERE singleton = 1",
        )
        .fetch_one($conn)
        .await?;
        if weekly {
            last_id
        } else {
            last_id.max(super::routing::legacy_log_watermark!($conn, $dialect))
        }
    }};
}

mod recovery;

impl RequestLogs {
    /// Checks that this gateway's log configuration matches the persisted cutover.
    ///
    /// # Errors
    /// Fails on a mismatched source or target, an unfinished cutover, or a database error.
    pub async fn check_log_destination(&self, target: Option<&Self>) -> Result<(), StoreError> {
        self.check_business_database().await?;
        let active = self.outbox_active().await?;
        match target {
            None if !active => Ok(()),
            Some(target) if active => {
                self.check_cutover_pair(target).await?;
                if target.history_delivery_enabled().await? {
                    Ok(())
                } else {
                    Err(imported_target_requires_cutover())
                }
            }
            _ => Err(StoreError::Invalid(
                "gateway log configuration differs from the persisted cutover".into(),
            )),
        }
    }

    /// Completes a verified offline cutover. Stop all gateways and maintenance first.
    /// If the source commits before the target is enabled, repeat with the same pair.
    ///
    /// # Errors
    /// Fails if the offline copy cannot verify or a database cannot persist the cutover.
    pub async fn cut_over_history_to(&self, target: &Self) -> Result<(), StoreError> {
        self.check_business_database().await?;
        if !self.outbox_active().await? {
            Box::pin(self.copy_history_to(target)).await?;
            let boundary = with_db!(&target.pool, |Db, conn, _dialect| {
                sqlx::QueryBuilder::<Db>::new(READ_IMPORT)
                    .push(" AND verified")
                    .build_query_as::<SourceBoundary>()
                    .fetch_one(&mut *conn)
                    .await?
            });
            let target_id = target.delivery_database_id().await?;
            Box::pin(self.activate_outbox(&target_id, &boundary, false)).await?;
        }
        self.check_cutover_pair(target).await?;
        Box::pin(target.enable_history_delivery()).await
    }

    async fn activate_outbox(
        &self,
        target_id: &str,
        boundary: &SourceBoundary,
        require_clean_recovery: bool,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let binding: super::delivery::DeliveryBinding =
                sqlx::QueryBuilder::<Db>::new(READ_BINDING)
                    .push(dialect.for_update())
                    .build_query_as()
                    .fetch_one(&mut *tx)
                    .await?;
            if binding.matches("source", target_id)?
                && sqlx::query_scalar::<_, bool>(READ_CUTOVER)
                    .fetch_one(&mut *tx)
                    .await?
            {
                tx.commit().await?;
                return Ok(());
            }
            let current = SourceBoundary {
                source_last_id: source_watermark!(&mut *tx, dialect),
                source_retired_before: sqlx::query_scalar(RETENTION_FLOOR)
                    .fetch_one(&mut *tx)
                    .await?,
            };
            require_boundary(&current, boundary)?;
            if sqlx::query_scalar::<_, bool>(BUSY_CUTOVER)
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(StoreError::Invalid(
                    "drain billing holds and the outbox before cutting over".into(),
                ));
            }
            if require_clean_recovery
                && sqlx::query_scalar::<_, bool>(LOCAL_RECOVERIES)
                    .fetch_one(&mut *tx)
                    .await?
            {
                return Err(clickhouse_recovery_pending());
            }
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_layout SET last_id = ")
                .push_bind(boundary.source_last_id)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *tx)
                .await?;
            sqlx::QueryBuilder::<Db>::new(
                    "UPDATE request_log_delivery_identity SET outbox_active = TRUE, delivery_role = 'source', peer_database_id = ",
                )
                    .push_bind(target_id)
                    .push(" WHERE singleton = 1")
                    .build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }

    pub(super) async fn check_clickhouse_destination(
        &self,
        target: &ClickHouseLogs,
    ) -> Result<(), StoreError> {
        self.check_business_database().await?;
        if !self.outbox_active().await? {
            return Err(imported_target_requires_cutover());
        }
        let source_id = self.delivery_database_id().await?;
        let target_id = target.identity(&source_id).await?;
        if !self
            .delivery_binding()
            .await?
            .matches("source", &target_id)?
        {
            return Err(imported_target_requires_cutover());
        }
        target.upgrade_fetch_columns().await?;
        Ok(())
    }

    /// Copy and verify retained detail into ClickHouse while every gateway and
    /// maintenance worker is stopped.
    ///
    /// # Errors
    /// Fails for a mismatched target, unresolved source activity or verification error.
    pub async fn copy_history_to_clickhouse(
        &self,
        target: &ClickHouseLogs,
    ) -> Result<u64, StoreError> {
        let (_, _, count) = Box::pin(self.prepare_clickhouse_history(target)).await?;
        Ok(count)
    }

    /// Verify retained ClickHouse detail and activate the durable business outbox.
    /// Stop all gateways, workers and maintenance throughout the cutover.
    ///
    /// # Errors
    /// Fails if history cannot be verified or the destination is bound to another source.
    pub async fn cut_over_to_clickhouse(&self, target: &ClickHouseLogs) -> Result<(), StoreError> {
        if !self.outbox_active().await? {
            let (target_id, boundary, _) =
                Box::pin(self.prepare_clickhouse_history(target)).await?;
            Box::pin(self.activate_outbox(&target_id, &boundary, true)).await?;
        }
        self.check_clickhouse_destination(target).await
    }

    async fn prepare_clickhouse_history(
        &self,
        target: &ClickHouseLogs,
    ) -> Result<(String, SourceBoundary, u64), StoreError> {
        self.check_business_database().await?;
        if self.outbox_active().await? {
            return Err(StoreError::Invalid(
                "request log source has already cut over".into(),
            ));
        }
        let boundary = self.history_boundary().await?;
        with_db!(&self.pool, |_Db, conn, _dialect| {
            if sqlx::query_scalar::<_, bool>(LOCAL_RECOVERIES)
                .fetch_one(&mut *conn)
                .await?
            {
                return Err(clickhouse_recovery_pending());
            }
        });
        let source_id = self.delivery_database_id().await?;
        let target_id = target.prepare(&source_id).await?;
        self.delivery_binding()
            .await?
            .matches("source", &target_id)?;
        let weeks = if self.weekly_enabled().await? {
            Some(self.history_weeks(&boundary).await?)
        } else {
            None
        };
        let tables = if let Some(weeks) = &weeks {
            weeks
                .values()
                .map(|week| HistoryTable {
                    name: &week.table_name,
                    week_filter: None,
                })
                .collect()
        } else {
            vec![HistoryTable::SINGLE]
        };
        let mut count = 0;
        for table in tables {
            let mut after = None;
            loop {
                let rows = self.history_detail(table, after).await?;
                let Some(last) = rows.last() else { break };
                if last.record.id > boundary.source_last_id {
                    return Err(StoreError::Invalid(
                        "request log source changed during the copy".into(),
                    ));
                }
                after = Some(last.record.id);
                let expected: Vec<_> = rows.into_iter().map(|row| row.record).collect();
                let ids: Vec<_> = expected.iter().map(|row| row.id).collect();
                let existing = target.historical_rows(&ids).await?;
                let mut missing = Vec::new();
                let mut next = existing.iter().peekable();
                for row in &expected {
                    if next.peek().is_some_and(|actual| actual.id == row.id) {
                        if next.next() != Some(row) {
                            return Err(clickhouse_history_differs());
                        }
                    } else {
                        missing.push(row.clone());
                    }
                }
                if next.next().is_some() {
                    return Err(clickhouse_history_differs());
                }
                if !missing.is_empty() {
                    target.insert_history(&missing).await?;
                    if target.historical_rows(&ids).await? != expected {
                        return Err(clickhouse_history_differs());
                    }
                }
                count += expected.len() as u64;
            }
        }
        if target.row_count().await? != count {
            return Err(clickhouse_history_differs());
        }
        require_boundary(&self.history_boundary().await?, &boundary)?;
        Ok((target_id, boundary, count))
    }

    async fn check_cutover_pair(&self, target: &Self) -> Result<(), StoreError> {
        let source_id = self.delivery_database_id().await?;
        let target_id = target.delivery_database_id().await?;
        if source_id == target_id
            || !self
                .delivery_binding()
                .await?
                .matches("source", &target_id)?
            || !target
                .delivery_binding()
                .await?
                .matches("target", &source_id)?
        {
            return Err(StoreError::Invalid(
                "request log cutover requires the verified database pair".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn outbox_active(&self) -> Result<bool, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok(sqlx::query_scalar(READ_CUTOVER)
                .fetch_one(&mut *conn)
                .await?)
        })
    }

    async fn history_delivery_enabled(&self) -> Result<bool, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok(sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM request_log_history_import WHERE verified AND delivery_enabled)",
            ).fetch_one(&mut *conn).await?)
        })
    }

    async fn enable_history_delivery(&self) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            sqlx::QueryBuilder::<Db>::new(READ_BINDING)
                .push(dialect.for_update())
                .build()
                .fetch_one(&mut *tx)
                .await?;
            let verified: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM request_log_history_import WHERE verified)",
            )
            .fetch_one(&mut *tx)
            .await?;
            if !verified {
                return Err(imported_target_requires_cutover());
            }
            sqlx::query(
                "UPDATE request_log_history_import SET delivery_enabled = TRUE WHERE singleton = 1",
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Copies retained detail and operational hourly counters into a paired log database.
    /// Stop gateways, cleanup and standalone delivery before running this operation.
    /// A retry against the same frozen source verifies and reuses earlier batches.
    ///
    /// # Errors
    /// Fails when the source is busy or differs from the import, or if a write or verification fails.
    pub async fn copy_history_to(
        &self,
        target: &Self,
    ) -> Result<RequestLogHistoryCopy, StoreError> {
        if self.outbox_active().await? {
            return Err(StoreError::Invalid(
                "request log history has already cut over".into(),
            ));
        }
        let boundary = self.history_boundary().await?;
        let source_weekly = self.weekly_enabled().await?;
        let target_weekly = target.weekly_enabled().await?;
        let source_id = self.delivery_database_id().await?;
        let target_id = target.delivery_database_id().await?;
        if source_id == target_id {
            return Err(StoreError::Invalid(
                "request log history requires a separate database".into(),
            ));
        }
        self.delivery_binding()
            .await?
            .matches("source", &target_id)?;
        Box::pin(target.bind_delivery_peer("target", &source_id)).await?;
        Box::pin(target.begin_history_import(&boundary)).await?;

        let source_weeks = if source_weekly {
            self.history_weeks(&boundary).await?
        } else if target_weekly {
            self.single_table_weeks().await?
        } else {
            BTreeMap::new()
        };
        let target_weeks = if target_weekly {
            target.history_weeks(&boundary).await?
        } else {
            BTreeMap::new()
        };
        let mut result = RequestLogHistoryCopy::default();
        if !source_weekly && !target_weekly {
            result.detail_rows = Box::pin(self.copy_detail_range(
                target,
                &boundary,
                Some(HistoryTable::SINGLE),
                HistoryTable::SINGLE,
                None,
            ))
            .await?;
        }
        for (start, week) in source_weeks.iter().chain(
            target_weeks
                .iter()
                .filter(|(start, _)| !source_weeks.contains_key(start)),
        ) {
            let source_has_week = source_weeks.contains_key(start);
            if source_has_week && target_weekly {
                Box::pin(target.prepare_segment(week)).await?;
            }
            let from = source_has_week.then_some(if source_weekly {
                HistoryTable {
                    name: &week.table_name,
                    week_filter: None,
                }
            } else {
                HistoryTable {
                    week_filter: Some(*start),
                    ..HistoryTable::SINGLE
                }
            });
            let to = if target_weekly {
                HistoryTable {
                    name: &week.table_name,
                    week_filter: None,
                }
            } else {
                HistoryTable {
                    week_filter: Some(*start),
                    ..HistoryTable::SINGLE
                }
            };
            result.detail_rows +=
                Box::pin(self.copy_detail_range(target, &boundary, from, to, Some(*start))).await?;
        }
        if source_weekly && !target_weekly {
            let copied: i64 = with_db!(&target.pool, |_Db, conn, _dialect| {
                sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
                    .fetch_one(&mut *conn)
                    .await?
            });
            if u64::try_from(copied).ok() != Some(result.detail_rows) {
                return Err(StoreError::Invalid(
                    "single-table history contains rows outside the source weeks".into(),
                ));
            }
        }

        let mut after = None;
        loop {
            let mut rows = self.history_hourly(after.as_ref()).await?;
            Box::pin(target.copy_hourly(&boundary, after.as_ref(), &rows)).await?;
            result.hourly_buckets += rows.len() as u64;
            after = rows.pop();
            if after.is_none() {
                break;
            }
        }
        result.recovery_records = Box::pin(self.copy_history_recoveries(
            target,
            &boundary,
            source_weekly.then_some(&source_weeks),
        ))
        .await?;
        require_boundary(&self.history_boundary().await?, &boundary)?;
        Box::pin(target.verify_history_import(&boundary)).await?;
        Ok(result)
    }

    async fn history_boundary(&self) -> Result<SourceBoundary, StoreError> {
        with_db!(&self.pool, |_Db, conn, dialect| {
            let busy: bool = sqlx::query_scalar(BUSY_CUTOVER)
                .fetch_one(&mut *conn)
                .await?;
            if busy {
                return Err(StoreError::Invalid(
                    "drain billing holds and the request log outbox before importing history"
                        .into(),
                ));
            }
            let remote_recoveries: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM relay_reconciliation WHERE outbox_log_id IS NOT NULL)",
            )
            .fetch_one(&mut *conn)
            .await?;
            if remote_recoveries {
                return Err(StoreError::Invalid(
                    "request log history cannot reimport recovery events held by a delivery target"
                        .into(),
                ));
            }
            Ok(SourceBoundary {
                source_last_id: source_watermark!(&mut *conn, dialect),
                source_retired_before: sqlx::query_scalar(RETENTION_FLOOR)
                    .fetch_one(&mut *conn)
                    .await?,
            })
        })
    }

    async fn single_table_weeks(&self) -> Result<BTreeMap<i64, Week>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut weeks = BTreeMap::new();
            let mut after = i64::MIN;
            loop {
                let next: Option<i64> = sqlx::QueryBuilder::<Db>::new(
                    "SELECT MIN(created_at) FROM request_logs WHERE created_at >= ",
                )
                .push_bind(after)
                .build_query_scalar()
                .fetch_one(&mut *conn)
                .await?;
                let Some(at) = next else { return Ok(weeks) };
                let week = Week::containing(at)?;
                after = week.starts_at + WEEK_MS;
                weeks.insert(week.starts_at, week);
            }
        })
    }

    async fn history_weeks(
        &self,
        boundary: &SourceBoundary,
    ) -> Result<BTreeMap<i64, Week>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut catalog = sqlx::QueryBuilder::<Db>::new(
                "SELECT starts_at, ends_at, table_name
                 FROM log_segments WHERE starts_at >= ",
            );
            let entries: Vec<(i64, i64, String)> = catalog
                .push_bind(boundary.source_retired_before.unwrap_or(i64::MIN))
                .push(" ORDER BY starts_at")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?;
            entries
                .into_iter()
                .map(|(start, end, table)| {
                    let week = Week::containing(start)?;
                    if week.starts_at != start || end != start + WEEK_MS || table != week.table_name
                    {
                        return Err(StoreError::Invalid(format!(
                            "invalid request log registration for {table}"
                        )));
                    }
                    Ok((start, week))
                })
                .collect()
        })
    }

    async fn begin_history_import(&self, boundary: &SourceBoundary) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            // Exclude event commits while checking that this is an unused target.
            sqlx::QueryBuilder::<Db>::new(READ_BINDING)
                .push(dialect.for_update())
                .build()
                .fetch_one(&mut *tx)
                .await?;
            let enabled: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM request_log_history_import WHERE delivery_enabled)",
            )
            .fetch_one(&mut *tx)
            .await?;
            if enabled {
                return Err(StoreError::Invalid(
                    "request log history has already cut over".into(),
                ));
            }
            if let Some(existing) = sqlx::query_as::<_, SourceBoundary>(READ_IMPORT)
                .fetch_optional(&mut *tx)
                .await?
            {
                require_boundary(&existing, boundary)?;
            } else {
                require_empty_target(
                    sqlx::query_scalar(TARGET_OCCUPIED)
                        .fetch_one(&mut *tx)
                        .await?,
                )?;
                sqlx::QueryBuilder::<Db>::new(
                    "INSERT INTO request_log_history_import
                    (singleton, source_last_id, source_retired_before) ",
                )
                .push_values([()], |mut values, ()| {
                    values
                        .push_bind(1_i32)
                        .push_bind(boundary.source_last_id)
                        .push_bind(boundary.source_retired_before);
                })
                .build()
                .execute(&mut *tx)
                .await?;
                sqlx::QueryBuilder::<Db>::new("UPDATE request_log_retention SET retired_before = ")
                    .push_bind(boundary.source_retired_before)
                    .push(" WHERE singleton = 1")
                    .build()
                    .execute(&mut *tx)
                    .await?;
            }
            // Mark interrupted verification incomplete before comparing a resumed copy.
            sqlx::query(
                "UPDATE request_log_history_import SET verified = FALSE WHERE singleton = 1",
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    async fn history_detail(
        &self,
        table: HistoryTable<'_>,
        after: Option<i64>,
    ) -> Result<Vec<HistoryRow>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(read_detail!(Db, &mut *conn, table, after))
        })
    }

    async fn copy_detail_range(
        &self,
        target: &Self,
        boundary: &SourceBoundary,
        source_table: Option<HistoryTable<'_>>,
        target_table: HistoryTable<'_>,
        week: Option<i64>,
    ) -> Result<u64, StoreError> {
        let mut after = None;
        let mut count = 0;
        loop {
            let rows = if let Some(table) = source_table {
                self.history_detail(table, after).await?
            } else {
                Vec::new()
            };
            for row in &rows {
                if row.record.id > boundary.source_last_id
                    || (week.is_some() && Some(Week::start_at(row.record.created_at)?) != week)
                {
                    return Err(StoreError::Invalid(format!(
                        "historical request log {} is outside its source week or ID watermark",
                        row.record.id
                    )));
                }
            }
            Box::pin(target.copy_detail(boundary, target_table, after, &rows)).await?;
            let Some(last) = rows.last() else {
                return Ok(count);
            };
            count += rows.len() as u64;
            after = Some(last.record.id);
        }
    }

    async fn history_hourly(
        &self,
        after: Option<&HourlyRow>,
    ) -> Result<Vec<HourlyRow>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            Ok(read_hourly!(Db, &mut *conn, dialect, after))
        })
    }

    async fn copy_detail(
        &self,
        boundary: &SourceBoundary,
        table: HistoryTable<'_>,
        after: Option<i64>,
        rows: &[HistoryRow],
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_import!(Db, &mut *tx, dialect, boundary);
            let existing = read_detail!(Db, &mut *tx, table, after);
            let missing = missing_rows(rows, &existing, table.name)?;
            if !missing.is_empty() {
                super::write_log_rows!(Db, &mut *tx, missing, table.name, true, true, |item| {
                    (
                        &item.record,
                        item.operation_id.as_deref(),
                        Some(item.record.id),
                    )
                });
                if read_detail!(Db, &mut *tx, table, after) != rows {
                    return Err(StoreError::Invalid(format!(
                        "historical request log verification failed in {}",
                        table.name
                    )));
                }
            }
            tx.commit().await?;
            Ok(())
        })
    }

    async fn copy_hourly(
        &self,
        boundary: &SourceBoundary,
        after: Option<&HourlyRow>,
        rows: &[HourlyRow],
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_import!(Db, &mut *tx, dialect, boundary);
            let existing = read_hourly!(Db, &mut *tx, dialect, after);
            let missing = missing_rows(rows, &existing, "hourly_usage")?;
            if !missing.is_empty() {
                let mut insert = sqlx::QueryBuilder::<Db>::new("INSERT INTO hourly_usage (");
                insert.push(HOURLY_COLUMNS).push(") ");
                insert
                    .push_values(missing, |mut values, row| {
                        values
                            .push_bind(row.hour)
                            .push_bind(&row.model)
                            .push_bind(row.user_id)
                            .push_bind(row.requests)
                            .push_bind(row.failed)
                            .push_bind(row.input_tokens)
                            .push_bind(row.output_tokens)
                            .push_bind(row.other_tokens)
                            .push_bind(row.cost);
                    })
                    .build()
                    .persistent(false)
                    .execute(&mut *tx)
                    .await?;
                if read_hourly!(Db, &mut *tx, dialect, after) != rows {
                    return Err(StoreError::Invalid(
                        "historical request log verification failed in hourly_usage".into(),
                    ));
                }
            }
            tx.commit().await?;
            Ok(())
        })
    }

    async fn verify_history_import(&self, boundary: &SourceBoundary) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_import!(Db, &mut *tx, dialect, boundary);
            let invalid_recoveries: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM (
                        SELECT hour, model, user_id, COUNT(*) AS placeholders
                        FROM request_log_imported_recoveries GROUP BY hour, model, user_id
                    ) r LEFT JOIN hourly_usage h
                    ON h.hour = r.hour AND h.model = r.model AND h.user_id = r.user_id
                    WHERE h.hour IS NULL OR h.requests < r.placeholders OR h.failed < r.placeholders
                )",
            )
            .fetch_one(&mut *tx)
            .await?;
            if invalid_recoveries {
                return Err(StoreError::Invalid(
                    "historical recovery records exceed their hourly usage buckets".into(),
                ));
            }
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_layout SET last_id = ")
                .push_bind(boundary.source_last_id)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE request_log_history_import SET verified = TRUE WHERE singleton = 1",
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_logs::tests::row;
    use crate::{LogQuery, RequestLogDeliveryWorker, SecretKey, Store};

    async fn active_store() -> Store {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        store
            .request_logs()
            .activate_weekly_segments()
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn cutover_keeps_ids_and_paging_in_all_table_layouts() {
        for (source_weekly, target_weekly) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let source = Store::in_memory(SecretKey::generate().unwrap().0)
                .await
                .unwrap();
            let target = Store::in_memory(SecretKey::generate().unwrap().0)
                .await
                .unwrap();
            let logs = source.request_logs();
            let destination = target.request_logs();
            if source_weekly {
                logs.activate_weekly_segments().await.unwrap();
            }
            if target_weekly {
                destination.activate_weekly_segments().await.unwrap();
            }
            // Arrival weeks can interleave in ID order.
            logs.insert(&[
                row(1, None, "old"),
                row(WEEK_MS + 1, None, "next"),
                row(2, None, "old-late"),
            ])
            .await
            .unwrap();
            let query = LogQuery {
                limit: 10,
                ..Default::default()
            };
            let before = logs.list(&query).await.unwrap();
            let first_new_id = before[0].id + 1;
            assert_eq!(
                logs.copy_history_to(&destination)
                    .await
                    .unwrap()
                    .detail_rows,
                3
            );
            logs.cut_over_history_to(&destination).await.unwrap();
            assert_eq!(destination.list(&query).await.unwrap(), before);
            assert_eq!(
                destination
                    .list(&LogQuery {
                        before_id: Some(before[0].id),
                        ..query.clone()
                    })
                    .await
                    .unwrap(),
                before[1..],
            );

            source
                .relay_billing()
                .with_log_outbox()
                .settle_request(
                    &crate::Settlement {
                        id: "new-log".into(),
                        by_account: Default::default(),
                        by_member: Default::default(),
                        by_project: Default::default(),
                        by_api_key: Default::default(),
                        at: fastllm_core::clock::unix_secs(),
                        tz: fastllm_core::ledger::utc(),
                    },
                    &row(fastllm_core::clock::unix_millis(), None, "after-cutover"),
                )
                .await
                .unwrap();
            let worker = RequestLogDeliveryWorker::connect(&logs, destination.clone())
                .await
                .unwrap();
            assert_eq!(
                worker
                    .deliver_batch(10, std::time::Duration::from_secs(60))
                    .await
                    .unwrap()
                    .acknowledged,
                1
            );
            let after = destination.list(&query).await.unwrap();
            assert_eq!(after[0].id, first_new_id);
            assert_eq!(after[1..], before);
            if !target_weekly {
                let raw_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
                    .fetch_one(&target.pool)
                    .await
                    .unwrap();
                let segments: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_segments")
                    .fetch_one(&target.pool)
                    .await
                    .unwrap();
                assert_eq!((raw_count, segments), (4, 0));
                assert_eq!(
                    destination
                        .prune_at_retention_boundary(3, 10)
                        .await
                        .unwrap(),
                    2
                );
                let retained = destination.list(&query).await.unwrap();
                assert_eq!(retained.len(), 2);
                destination.activate_weekly_segments().await.unwrap();
                assert_eq!(destination.list(&query).await.unwrap(), retained);
            }
        }
    }

    #[tokio::test]
    async fn cutover_resumes_after_the_source_commits_and_preserves_exact_spend() {
        let source = active_store().await;
        let target = active_store().await;
        let logs = source.request_logs();
        let destination = target.request_logs();
        assert!(logs.check_log_destination(None).await.is_ok());
        assert!(
            logs.check_log_destination(Some(&destination))
                .await
                .is_err()
        );
        sqlx::query("CREATE TRIGGER interrupt_cutover BEFORE UPDATE OF delivery_enabled ON request_log_history_import
             BEGIN SELECT RAISE(ABORT, 'test interruption'); END")
            .execute(&target.pool).await.unwrap();
        assert!(logs.cut_over_history_to(&destination).await.is_err());
        assert!(logs.check_log_destination(None).await.is_err());
        assert!(
            logs.check_log_destination(Some(&destination))
                .await
                .is_err()
        );
        sqlx::query("DROP TRIGGER interrupt_cutover")
            .execute(&target.pool)
            .await
            .unwrap();
        logs.cut_over_history_to(&destination).await.unwrap();
        logs.cut_over_history_to(&destination).await.unwrap();
        assert!(logs.check_log_destination(Some(&destination)).await.is_ok());

        let billing = source.relay_billing().with_log_outbox();
        let start = 1_704_069_000_000; // 2024-01-01 00:30:00 UTC
        for (name, at, cost) in [
            ("outside-edge", start - 1, 10),
            ("inside-edge", start, 20),
            ("full-hour", start + 3_600_000, 40),
        ] {
            let record = RequestLogRecord {
                user_id: Some(71),
                cost: Some(cost),
                ..row(at, None, "priced")
            };
            billing
                .settle_request(
                    &crate::Settlement {
                        id: name.into(),
                        by_account: Default::default(),
                        by_member: Default::default(),
                        by_project: Default::default(),
                        by_api_key: Default::default(),
                        at: at / 1000,
                        tz: fastllm_core::ledger::utc(),
                    },
                    &record,
                )
                .await
                .unwrap();
        }
        let totals = logs
            .spend(
                start,
                start + 2 * 3_600_000,
                crate::SpendBy::Model,
                crate::SpendScope::Account(71),
            )
            .await
            .unwrap();
        assert_eq!((totals[0].totals.requests, totals[0].totals.cost), (2, 60));
        assert_eq!(logs.outbox().capacity().await.unwrap().slots_used, 3);
    }

    #[tokio::test]
    async fn history_copy_resumes_after_a_failed_batch_and_keeps_pruned_totals() {
        let source_store = active_store().await;
        let target_store = active_store().await;
        let source = source_store.request_logs();
        let target = target_store.request_logs();
        let current = fastllm_core::clock::unix_millis();
        let now = Week::containing(current).unwrap().starts_at + 3_600_000;
        let old = now - 10 * WEEK_MS;
        source.insert(&[row(old, None, "retired")]).await.unwrap();
        source_store.prune_retained_logs(100).await.unwrap();
        source.drop_retired_segments().await.unwrap();
        let rows: Vec<_> = (0..BATCH_SIZE + 1)
            .map(|i| row(now + i, Some(17), &format!("historic-{i:04}")))
            .collect();
        source.insert(&rows).await.unwrap();

        let week = Week::containing(now).unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {} SET operation_id = 'historic-operation' WHERE id = (SELECT MIN(id) FROM {})",
            week.table_name, week.table_name
        )))
        .execute(&source_store.pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_hourly_import BEFORE INSERT ON hourly_usage
             BEGIN SELECT RAISE(ABORT, 'test interruption'); END",
        )
        .execute(&target_store.pool)
        .await
        .unwrap();
        assert!(source.copy_history_to(&target).await.is_err());
        let verified: bool = sqlx::query_scalar("SELECT verified FROM request_log_history_import")
            .fetch_one(&target_store.pool)
            .await
            .unwrap();
        assert!(!verified);
        sqlx::query("DROP TRIGGER fail_hourly_import")
            .execute(&target_store.pool)
            .await
            .unwrap();

        let expected = RequestLogHistoryCopy {
            detail_rows: (BATCH_SIZE + 1) as u64,
            hourly_buckets: (BATCH_SIZE + 2) as u64,
            recovery_records: 0,
        };
        assert_eq!(source.copy_history_to(&target).await.unwrap(), expected);
        assert_eq!(source.copy_history_to(&target).await.unwrap(), expected);
        let filters = LogQuery {
            limit: 1000,
            ..Default::default()
        };
        assert_eq!(
            target.list(&filters).await.unwrap(),
            source.list(&filters).await.unwrap()
        );
        assert_eq!(
            target
                .history_detail(
                    HistoryTable {
                        name: &week.table_name,
                        week_filter: None
                    },
                    None
                )
                .await
                .unwrap()[0]
                .operation_id
                .as_deref(),
            Some("historic-operation"),
        );
        assert!(
            RequestLogDeliveryWorker::connect(&source, target.clone())
                .await
                .is_err()
        );
        let copied_spend: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_spend_hourly")
            .fetch_one(&target_store.pool)
            .await
            .unwrap();
        assert_eq!(copied_spend, 0);
        sqlx::query("UPDATE hourly_usage SET cost = cost + 1 WHERE model = 'retired'")
            .execute(&target_store.pool)
            .await
            .unwrap();
        let error = source.copy_history_to(&target).await.unwrap_err();
        assert!(error.to_string().contains("differs in hourly_usage"));

        source
            .insert(&[row(now, None, "source-changed")])
            .await
            .unwrap();
        assert!(
            source
                .copy_history_to(&target)
                .await
                .unwrap_err()
                .to_string()
                .contains("source changed")
        );
        let replacement = active_store().await.request_logs();
        assert!(source.copy_history_to(&replacement).await.is_ok());
    }
}
