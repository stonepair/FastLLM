//! Creation and registration of same-database UTC request log weeks.

use chrono::{DateTime, Datelike};
use sqlx::AssertSqlSafe;

use super::RequestLogs;
use super::retention::{RETENTION_FLOOR, lock_log_retention_floor};
use crate::StoreError;
use crate::query::Dialect;

pub(super) const DAY_MS: i64 = 86_400_000;
pub(super) const WEEK_MS: i64 = 7 * DAY_MS;

#[derive(Debug)]
pub(crate) struct Week {
    pub(crate) starts_at: i64,
    pub(crate) table_name: String,
}

impl Week {
    pub(super) fn start_at(at_ms: i64) -> Result<i64, StoreError> {
        let date = DateTime::from_timestamp_millis(at_ms).ok_or_else(|| {
            StoreError::Invalid(format!("invalid request log timestamp: {at_ms}"))
        })?;
        Ok((at_ms.div_euclid(DAY_MS) - i64::from(date.weekday().num_days_from_monday())) * DAY_MS)
    }

    pub(super) fn containing(at_ms: i64) -> Result<Self, StoreError> {
        let starts_at = Self::start_at(at_ms)?;
        let start = DateTime::from_timestamp_millis(starts_at)
            .filter(|date| (1..=9999).contains(&date.year()))
            .ok_or_else(|| StoreError::Invalid(format!("invalid request log week: {at_ms}")))?;
        Ok(Self {
            starts_at,
            table_name: start.format("request_logs_%Y%m%d").to_string(),
        })
    }
}

macro_rules! prepare_week {
    ($db:ty, $conn:expr, $dialect:expr, $week:expr) => {{
        let mut registration = sqlx::QueryBuilder::<$db>::new(
            "SELECT ends_at, table_name FROM log_segments WHERE starts_at = ",
        );
        registration.push_bind($week.starts_at);
        let existing: Option<(i64, String)> =
            registration.build_query_as().fetch_optional(&mut *$conn).await?;
        let table = &$week.table_name;
        let ends_at = $week.starts_at + WEEK_MS;
        if let Some((recorded_end, recorded_table)) = existing {
            if recorded_end != ends_at || recorded_table != *table {
                return Err(StoreError::Invalid(format!(
                    "invalid registration for request log table {table}"
                )));
            }
            // A missing registered table may have contained data. Surface the
            // database error instead of silently creating an empty replacement.
            sqlx::query(AssertSqlSafe(format!("SELECT id FROM {table} LIMIT 0")))
                .persistent(false)
                .execute(&mut *$conn)
                .await?;
        } else {
            let ddl = match $dialect {
                Dialect::Sqlite => {
                    let schema: String = sqlx::query_scalar(
                        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'request_logs'",
                    )
                    .fetch_one(&mut *$conn)
                    .await?;
                    let (_, columns) = schema.split_once('(').ok_or_else(|| {
                        StoreError::Invalid("request_logs has no SQLite column definition".into())
                    })?;
                    format!("CREATE TABLE IF NOT EXISTS {table} ({columns}")
                }
                Dialect::Postgres => format!(
                    "CREATE TABLE IF NOT EXISTS {table}
                     (LIKE request_logs INCLUDING DEFAULTS INCLUDING CONSTRAINTS INCLUDING INDEXES)"
                ),
                Dialect::Mysql => format!("CREATE TABLE IF NOT EXISTS {table} LIKE request_logs"),
            };
            // Identifiers are derived from the UTC week. SQLite's column
            // definition comes from the migrated schema on this connection.
            sqlx::query(AssertSqlSafe(ddl)).persistent(false).execute(&mut *$conn).await?;
            if matches!($dialect, Dialect::Sqlite) {
                // SQLite copies the table definition above, while indexes
                // live separately and must have database-wide unique names.
                for (name, definition) in [
                    ("created", "(created_at)"),
                    ("api_key", "(api_key_id, created_at)"),
                    ("model", "(model, created_at)"),
                    ("user", "(user_id, created_at)"),
                    ("member", "(member_id, created_at)"),
                    ("request_id", "(request_id) WHERE request_id IS NOT NULL"),
                    ("upstream", "(upstream_id, created_at)"),
                    ("project", "(project_id, created_at) WHERE project_id IS NOT NULL"),
                    ("org", "(org_id, created_at) WHERE org_id IS NOT NULL"),
                ] {
                    let sql = format!(
                        "CREATE INDEX IF NOT EXISTS {table}_{name} ON {table} {definition}"
                    );
                    sqlx::query(AssertSqlSafe(sql)).persistent(false).execute(&mut *$conn).await?;
                }
                let sql = format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {table}_operation
                     ON {table} (operation_id) WHERE operation_id IS NOT NULL"
                );
                sqlx::query(AssertSqlSafe(sql)).persistent(false).execute(&mut *$conn).await?;
            }
            let mut insert = sqlx::QueryBuilder::<$db>::new(
                "INSERT INTO log_segments (starts_at, ends_at, table_name) ",
            );
            insert.push_values([()], |mut row, ()| {
                row.push_bind($week.starts_at).push_bind(ends_at).push_bind(table);
            });
            if matches!($dialect, Dialect::Mysql) {
                insert.push(" ON DUPLICATE KEY UPDATE starts_at = log_segments.starts_at");
            }
            insert.build().execute(&mut *$conn).await?;
        }
    }};
}

macro_rules! with_week_ddl {
    ($pool:expr, $start:expr, |$db:ident, $conn:ident, $dialect:ident| $body:block) => {{
        use sqlx::Connection as _;

        $crate::repository::with_db!($pool, |$db, pooled, $dialect| {
            if matches!($dialect, $crate::query::Dialect::Mysql) {
                // MySQL DDL commits implicitly, so serialize create and drop
                // on this session. Closing it also releases the lock if cancelled.
                pooled.close_on_drop();
                let mut lock = sqlx::QueryBuilder::<$db>::new(
                    "SELECT GET_LOCK(SHA2(CONCAT(DATABASE(), ':fastllm:request-log-week:', ",
                );
                let held: Option<i64> = lock
                    .push_bind($start)
                    .push("), 256), 5)")
                    .build_query_scalar()
                    .fetch_one(&mut *pooled)
                    .await?;
                if held != Some(1) {
                    return Err($crate::StoreError::Invalid(
                        "request log table is busy with maintenance".into(),
                    ));
                }
                let output: Result<_, $crate::StoreError> = {
                    let $conn = &mut *pooled;
                    $body
                };
                let value = output?;
                pooled.close().await?;
                Ok::<_, $crate::StoreError>(value)
            } else {
                let mut tx = $crate::repository::write_tx!(pooled, $dialect);
                if matches!($dialect, $crate::query::Dialect::Postgres) {
                    // Transaction locks work through PgBouncer. The key is a
                    // UTC day, which fits in an i32 for all supported weeks.
                    let key =
                        i32::try_from($start.div_euclid($crate::request_logs::segments::DAY_MS))
                            .map_err(|_| {
                                $crate::StoreError::Invalid(
                                    "request log week is outside the lock key range".into(),
                                )
                            })?;
                    let mut lock = sqlx::QueryBuilder::<$db>::new("SELECT pg_advisory_xact_lock(");
                    lock.push_bind(i32::from_be_bytes(*b"RLOG"))
                        .push(", ")
                        .push_bind(key)
                        .push(")");
                    lock.build().execute(&mut *tx).await?;
                }
                let output: Result<_, $crate::StoreError> = {
                    let $conn = &mut *tx;
                    $body
                };
                let value = output?;
                tx.commit().await?;
                Ok::<_, $crate::StoreError>(value)
            }
        })
    }};
}
pub(super) use with_week_ddl;

impl RequestLogs {
    /// Prepares current and next week's tables when weekly storage is active.
    ///
    /// # Errors
    /// Fails if the layout cannot be read or a weekly table cannot be prepared.
    pub async fn prepare_active_log_segments(&self, now_ms: i64) -> Result<(), StoreError> {
        if self.weekly_enabled().await? {
            Box::pin(self.prepare_weekly_segments(now_ms)).await?;
        }
        Ok(())
    }

    /// Creates and registers the current and following UTC weeks.
    ///
    /// # Errors
    /// Fails if the timestamp is invalid or a table cannot be created or verified.
    pub async fn prepare_weekly_segments(&self, now_ms: i64) -> Result<(), StoreError> {
        let current = Week::containing(now_ms)?;
        let next = Week::containing(current.starts_at + WEEK_MS)?;
        for week in [current, next] {
            self.prepare_segment(&week).await?;
        }
        Ok(())
    }

    pub(super) async fn prepare_segment(&self, week: &Week) -> Result<(), StoreError> {
        with_week_ddl!(&self.pool, week.starts_at, |Db, conn, dialect| {
            let floor = if matches!(dialect, Dialect::Mysql) {
                let floor: Option<i64> = sqlx::query_scalar(RETENTION_FLOOR)
                    .fetch_one(&mut *conn)
                    .await?;
                floor.unwrap_or(i64::MIN)
            } else {
                lock_log_retention_floor!(Db, &mut *conn, dialect)
            };
            if week.starts_at >= floor {
                prepare_week!(Db, &mut *conn, dialect, week);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SecretKey, Store};

    #[tokio::test]
    async fn weekly_tables_are_registered_once_and_missing_tables_are_reported() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let logs = store.request_logs();
        // The Unix epoch began on a Thursday, so its week started in 1969.
        logs.prepare_weekly_segments(0).await.unwrap();
        logs.prepare_weekly_segments(DAY_MS).await.unwrap();
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT starts_at, ends_at, table_name FROM log_segments ORDER BY starts_at",
        )
        .fetch_all(&store.pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            [
                (-3 * DAY_MS, 4 * DAY_MS, "request_logs_19691229".into()),
                (4 * DAY_MS, 11 * DAY_MS, "request_logs_19700105".into())
            ]
        );
        sqlx::query("DROP TABLE request_logs_19691229")
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(logs.prepare_weekly_segments(0).await.is_err());
    }
}
