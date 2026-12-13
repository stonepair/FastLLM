//! Weekly placement for request log writes, reads, and reconciliation.

use std::collections::BTreeSet;
use std::ops::Range;

use sqlx::Connection;

use super::segments::Week;
use super::{LOG_COLUMNS, RequestLogRecord, RequestLogs};
use crate::StoreError;
use crate::repository::with_db;

pub(crate) const WEEKLY_ENABLED: &str =
    "SELECT weekly_enabled FROM request_log_layout WHERE singleton = 1";

pub(crate) fn write_groups(
    rows: &[RequestLogRecord],
) -> Result<Vec<(Week, Range<usize>)>, StoreError> {
    let mut groups: Vec<(Week, Range<usize>)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let start = Week::start_at(row.created_at)?;
        if let Some((week, range)) = groups.last_mut()
            && week.starts_at == start
        {
            range.end += 1;
        } else {
            groups.push((Week::containing(start)?, index..index + 1));
        }
    }
    Ok(groups)
}

pub(crate) fn week_table(starts_at: i64) -> Result<String, StoreError> {
    let week = Week::containing(starts_at)?;
    if week.starts_at != starts_at {
        return Err(StoreError::Invalid(format!(
            "invalid request log week: {starts_at}"
        )));
    }
    Ok(week.table_name)
}

pub(crate) fn weekly_source(starts: &[i64]) -> Result<String, StoreError> {
    if starts.is_empty() {
        return Ok("(SELECT * FROM request_logs WHERE 1 = 0)".into());
    }
    let mut groups = Vec::new();
    // Bound the number of terms per compound SELECT for SQLite.
    for chunk in starts.chunks(100) {
        let mut tables = Vec::new();
        for &start in chunk {
            tables.push(format!(
                "SELECT id, {LOG_COLUMNS} FROM {}",
                week_table(start)?
            ));
        }
        groups.push(format!(
            "SELECT * FROM ({}) week_chunk",
            tables.join(" UNION ALL ")
        ));
    }
    Ok(format!("({})", groups.join(" UNION ALL ")))
}

macro_rules! log_source {
    ($db:ty, $conn:expr, $dialect:expr, $since:expr, $until:expr) => {{
        use $crate::request_logs::retention::lock_log_retention_floor;
        let enabled: bool = sqlx::query_scalar($crate::request_logs::routing::WEEKLY_ENABLED)
            .fetch_one($conn)
            .await?;
        if enabled {
            let floor = lock_log_retention_floor!($db, $conn, $dialect);
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT starts_at FROM log_segments WHERE starts_at >= ",
            );
            query.push_bind(floor);
            let (since, until): (Option<i64>, Option<i64>) = ($since, $until);
            if let Some(since) = since {
                query.push(" AND ends_at > ").push_bind(since);
            }
            if let Some(until) = until {
                query.push(" AND starts_at < ").push_bind(until);
            }
            let starts: Vec<i64> = query
                .push(" ORDER BY starts_at")
                .build_query_scalar()
                .fetch_all($conn)
                .await?;
            $crate::request_logs::routing::weekly_source(&starts)?
        } else {
            String::from("request_logs")
        }
    }};
}
pub(crate) use log_source;

macro_rules! write_routed_log_rows {
    ($db:ty, $conn:expr, $dialect:expr, $rows:expr, $operation:expr, $reserved:expr, $weekly:expr) => {{
        let operation: Option<(&str, Option<i64>)> = $operation;
        if let Some(reserved) = $reserved {
            let floor =
                $crate::request_logs::retention::lock_log_retention_floor!($db, $conn, $dialect);
            let mut first_id = operation.and_then(|(_, id)| id).unwrap_or(reserved);
            if !$weekly {
                // The source allocates IDs even when the destination is a single table.
                // An imported retirement floor still fences off previously dropped weeks.
                if floor == i64::MIN || $rows.iter().all(|row| row.created_at >= floor) {
                    $crate::request_logs::write_log_rows!(
                        $db,
                        $conn,
                        $rows,
                        operation,
                        "request_logs",
                        Some(first_id)
                    );
                } else {
                    for (offset, row) in $rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| row.created_at >= floor)
                    {
                        let id =
                            $crate::request_logs::routing::reserved_id(Some(first_id), offset)?;
                        $crate::request_logs::write_log_rows!(
                            $db,
                            $conn,
                            std::slice::from_ref(row),
                            operation,
                            "request_logs",
                            id
                        );
                    }
                }
            } else {
                for (week, range) in $crate::request_logs::routing::write_groups($rows)? {
                    let last_index = range.end;
                    let length = i64::try_from(range.len()).map_err(|_| {
                        $crate::StoreError::Invalid("request log range is too large".into())
                    })?;
                    if week.starts_at >= floor {
                        let mut check = sqlx::QueryBuilder::<$db>::new(
                            "SELECT table_name FROM log_segments WHERE starts_at = ",
                        );
                        let registered: Option<String> = check
                            .push_bind(week.starts_at)
                            .build_query_scalar()
                            .fetch_optional($conn)
                            .await?;
                        if registered.as_deref() != Some(week.table_name.as_str()) {
                            return Err($crate::StoreError::NotFound(format!(
                                "log segment {}",
                                week.table_name
                            )));
                        }
                        $crate::request_logs::write_log_rows!(
                            $db,
                            $conn,
                            &$rows[range],
                            operation,
                            &week.table_name,
                            Some(first_id)
                        );
                    }
                    if last_index < $rows.len() {
                        first_id += length;
                    }
                }
            }
        } else {
            $crate::request_logs::write_log_rows!($db, $conn, $rows, operation);
        }
    }};
}
pub(crate) use write_routed_log_rows;

// Called when switching away from database-generated IDs. Read the native
// sequence as well as visible rows so retained IDs are never reused.
macro_rules! legacy_log_watermark {
    ($conn:expr, $dialect:expr) => {{
        let highest: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM request_logs")
            .fetch_one($conn).await?;
        let sequence = match $dialect {
            $crate::query::Dialect::Sqlite => None,
            $crate::query::Dialect::Postgres => sqlx::query_scalar::<_, Option<i64>>(
                "SELECT pg_sequence_last_value(pg_get_serial_sequence('request_logs', 'id')::regclass)",
            ).fetch_one($conn).await?,
            $crate::query::Dialect::Mysql => sqlx::query_scalar::<_, Option<i64>>(
                "SELECT CAST(AUTO_INCREMENT AS SIGNED) - 1 FROM information_schema.tables
                 WHERE table_schema = DATABASE() AND table_name = 'request_logs'",
            ).fetch_one($conn).await?,
        };
        highest.max(sequence.unwrap_or(0))
    }};
}
pub(super) use legacy_log_watermark;

macro_rules! remove_recovered_log_row {
    ($db:ty, $conn:expr, $dialect:expr, $operation:expr, $hour:expr) => {{
        let weekly: bool = sqlx::query_scalar($crate::request_logs::routing::WEEKLY_ENABLED)
            .fetch_one($conn)
            .await?;
        let table = if weekly {
            let start = $crate::request_logs::routing::week_start_from_hour($hour)?;
            let floor =
                $crate::request_logs::retention::lock_log_retention_floor!($db, $conn, $dialect);
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT starts_at FROM log_segments WHERE starts_at = ",
            );
            let entry: Option<i64> = query
                .push_bind(start)
                .push(" AND starts_at >= ")
                .push_bind(floor)
                .build_query_scalar()
                .fetch_optional($conn)
                .await?;
            entry
                .map($crate::request_logs::routing::week_table)
                .transpose()?
        } else {
            Some(String::from("request_logs"))
        };
        if let Some(table) = table {
            let mut remove = sqlx::QueryBuilder::<$db>::new("DELETE FROM ");
            remove
                .push(&table)
                .push(" WHERE operation_id = ")
                .push_bind($operation);
            if matches!($dialect, $crate::query::Dialect::Mysql) {
                let mut select = sqlx::QueryBuilder::<$db>::new("SELECT id FROM ");
                select
                    .push(&table)
                    .push(" WHERE operation_id = ")
                    .push_bind($operation)
                    .push(" FOR UPDATE");
                let id: Option<i64> = select
                    .build_query_scalar()
                    .persistent(false)
                    .fetch_optional($conn)
                    .await?;
                if id.is_some() {
                    remove.build().persistent(false).execute($conn).await?;
                }
                id
            } else {
                remove
                    .push(" RETURNING id")
                    .build_query_scalar()
                    .persistent(false)
                    .fetch_optional($conn)
                    .await?
            }
        } else {
            None
        }
    }};
}
pub(crate) use remove_recovered_log_row;

macro_rules! prune_request_log_rows {
    ($db:ty, $conn:expr, $dialect:expr, $cutoff:expr, $batch:expr) => {{
        let weekly: bool = sqlx::query_scalar($crate::request_logs::routing::WEEKLY_ENABLED)
            .fetch_one($conn)
            .await?;
        let tables = if weekly {
            let floor =
                $crate::request_logs::retention::lock_log_retention_floor!($db, $conn, $dialect);
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT starts_at FROM log_segments WHERE starts_at < ",
            );
            let starts: Vec<i64> = query
                .push_bind($cutoff)
                .push(" AND starts_at >= ")
                .push_bind(floor)
                .push(" ORDER BY starts_at")
                .build_query_scalar()
                .fetch_all($conn)
                .await?;
            starts
                .into_iter()
                .map($crate::request_logs::routing::week_table)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            vec![String::from("request_logs")]
        };
        let batch = u64::from($batch);
        let mut deleted = 0_u64;
        for table in tables {
            if deleted == batch {
                break;
            }
            let query = match $dialect {
                $crate::query::Dialect::Sqlite => format!(
                    "DELETE FROM {table} WHERE id IN
                     (SELECT id FROM {table} WHERE created_at < ? ORDER BY id LIMIT ?)"
                ),
                $crate::query::Dialect::Postgres => format!(
                    "WITH expired AS MATERIALIZED (
                        SELECT id FROM {table} WHERE created_at < $1
                        ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED
                     )
                     DELETE FROM {table} l USING expired WHERE l.id = expired.id"
                ),
                $crate::query::Dialect::Mysql => {
                    format!("DELETE FROM {table} WHERE created_at < ? ORDER BY id LIMIT ?")
                }
            };
            let remaining = i64::try_from(batch - deleted).map_err(|_| {
                $crate::StoreError::Invalid("request log prune batch is too large".into())
            })?;
            deleted += sqlx::query(sqlx::AssertSqlSafe(query))
                .persistent(!weekly)
                .bind($cutoff)
                .bind(remaining)
                .execute($conn)
                .await?
                .rows_affected();
        }
        deleted
    }};
}
pub(crate) use prune_request_log_rows;

pub(crate) fn week_start_from_hour(hour: i64) -> Result<i64, StoreError> {
    let millis = hour
        .checked_mul(1000)
        .ok_or_else(|| StoreError::Invalid(format!("invalid reconciliation hour: {hour}")))?;
    Week::start_at(millis)
}

pub(crate) fn reserved_id(first: Option<i64>, offset: usize) -> Result<Option<i64>, StoreError> {
    first
        .map(|first| {
            i64::try_from(offset)
                .ok()
                .and_then(|offset| first.checked_add(offset))
                .ok_or_else(|| StoreError::Invalid("request log ID range overflow".into()))
        })
        .transpose()
}

impl RequestLogs {
    pub(crate) async fn weekly_enabled(&self) -> Result<bool, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok(sqlx::query_scalar(WEEKLY_ENABLED)
                .fetch_one(&mut *conn)
                .await?)
        })
    }

    pub(crate) async fn prepare_log_writes<'a>(
        &self,
        rows: impl ExactSizeIterator<Item = &'a RequestLogRecord>,
    ) -> Result<Option<i64>, StoreError> {
        let count = rows.len();
        if count == 0 || !self.weekly_enabled().await? {
            return Ok(None);
        }
        let starts = rows
            .map(|row| Week::start_at(row.created_at))
            .collect::<Result<BTreeSet<_>, _>>()?;
        self.prepare_log_starts(starts).await?;
        self.allocate_weekly_ids(count).await.map(Some)
    }

    pub(crate) async fn reserve_recovery_ids(
        &self,
        batch: usize,
    ) -> Result<Option<i64>, StoreError> {
        if !self.weekly_enabled().await? {
            return Ok(None);
        }
        self.prepare_recovery_weeks(false).await?;
        self.allocate_weekly_ids(batch).await.map(Some)
    }

    // Release the shared counter lock before opening transactions that lock
    // balances, holds, and rollups. Gaps from failed or replayed writes are safe.
    pub(crate) async fn allocate_weekly_ids(&self, count: usize) -> Result<i64, StoreError> {
        let count = i64::try_from(count)
            .map_err(|_| StoreError::Invalid("request log batch is too large".into()))?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = crate::repository::write_tx!(conn, dialect);
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_layout SET last_id = last_id + ")
                .push_bind(count)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *tx)
                .await?;
            let last_id: i64 =
                sqlx::query_scalar("SELECT last_id FROM request_log_layout WHERE singleton = 1")
                    .fetch_one(&mut *tx)
                    .await?;
            tx.commit().await?;
            Ok(last_id - count + 1)
        })
    }

    pub(crate) async fn prepare_recovery_weeks(&self, all_holds: bool) -> Result<(), StoreError> {
        if !all_holds && !self.weekly_enabled().await? {
            return Ok(());
        }
        let starts = with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = sqlx::QueryBuilder::<Db>::new(
                "SELECT upstream_attempt FROM billing_holds WHERE upstream_attempt IS NOT NULL",
            );
            if !all_holds {
                query
                    .push(" AND expires_at <= ")
                    .push(dialect.unix_seconds());
            }
            let evidence: Vec<String> = query.build_query_scalar().fetch_all(&mut *conn).await?;
            evidence
                .iter()
                .filter_map(|record| crate::billing::dispatch_record::decode(record).ok())
                .map(|row| Week::start_at(row.created_at))
                .collect::<Result<BTreeSet<_>, _>>()
        })?;
        self.prepare_log_starts(starts).await
    }

    pub(super) async fn prepare_log_starts(&self, starts: BTreeSet<i64>) -> Result<(), StoreError> {
        for start in starts {
            let week = Week::containing(start)?;
            let registered = with_db!(&self.pool, |Db, conn, _dialect| {
                let mut query = sqlx::QueryBuilder::<Db>::new(
                    "SELECT starts_at FROM log_segments WHERE starts_at = ",
                );
                let start: Option<i64> = query
                    .push_bind(start)
                    .build_query_scalar()
                    .fetch_optional(&mut *conn)
                    .await?;
                Ok::<_, StoreError>(start.is_some())
            })?;
            if !registered {
                self.prepare_segment(&week).await?;
            }
        }
        Ok(())
    }
}
