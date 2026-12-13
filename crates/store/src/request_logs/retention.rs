//! Retire complete request log weeks before dropping their physical tables.

use sqlx::{AssertSqlSafe, Connection};

use super::RequestLogs;
use super::routing::{WEEKLY_ENABLED, week_table};
use super::segments::{Week, with_week_ddl};
use crate::StoreError;
use crate::query::Dialect;
use crate::repository::with_db;

pub(crate) const RETENTION_FLOOR: &str =
    "SELECT retired_before FROM request_log_retention WHERE singleton = 1";

// Call on the transaction that accesses the segment, so physical DDL
// cannot start until all transactions using the previous floor have ended.
macro_rules! lock_log_retention_floor {
    ($db:ty, $conn:expr, $dialect:expr) => {{
        let mut floor =
            sqlx::QueryBuilder::<$db>::new($crate::request_logs::retention::RETENTION_FLOOR);
        if !matches!($dialect, $crate::query::Dialect::Sqlite) {
            floor.push(" FOR SHARE");
        }
        floor
            .build_query_scalar::<Option<i64>>()
            .fetch_one($conn)
            .await?
            .unwrap_or(i64::MIN)
    }};
}
pub(crate) use lock_log_retention_floor;

pub(crate) fn retired_week_boundary(cutoff_ms: i64) -> Result<i64, StoreError> {
    Week::start_at(cutoff_ms)
}

macro_rules! retire_log_weeks {
    ($db:ty, $conn:expr, $cutoff:expr) => {{
        use $crate::request_logs::retention::{RETENTION_FLOOR, retired_week_boundary};

        let enabled: bool = sqlx::query_scalar($crate::request_logs::routing::WEEKLY_ENABLED)
            .fetch_one($conn)
            .await?;
        if enabled {
            let boundary = retired_week_boundary($cutoff)?;
            let retired: Option<i64> = sqlx::query_scalar(RETENTION_FLOOR).fetch_one($conn).await?;
            if retired.is_none_or(|old| old < boundary) {
                let mut retire = sqlx::QueryBuilder::<$db>::new(
                    "UPDATE request_log_retention SET retired_before = ",
                );
                // This exclusive lock waits for transactions using the old
                // floor. The monotonic predicate also handles concurrent upkeep.
                retire
                    .push_bind(boundary)
                    .push(" WHERE singleton = 1 AND (retired_before IS NULL OR retired_before < ")
                    .push_bind(boundary)
                    .push(")")
                    .build()
                    .execute($conn)
                    .await?;
            }
        }
    }};
}
pub(crate) use retire_log_weeks;

// READ COMMITTED re-reads the catalog after the shared fence is acquired.
// SQLite keeps the first read's consistent schema snapshot until commit.
macro_rules! begin_log_read {
    ($conn:ident, $dialect:ident) => {{
        if matches!($dialect, $crate::query::Dialect::Mysql) {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
                .execute(&mut *$conn)
                .await?;
        }
        let begin = if matches!($dialect, $crate::query::Dialect::Postgres) {
            "BEGIN ISOLATION LEVEL READ COMMITTED"
        } else {
            "BEGIN"
        };
        $conn.begin_with(begin).await?
    }};
}
pub(super) use begin_log_read;

macro_rules! with_log_read {
    ($pool:expr, |$db:ident, $conn:ident, $dialect:ident| $body:block) => {{
        $crate::repository::with_db!($pool, |$db, pooled, $dialect| {
            let mut tx = $crate::request_logs::retention::begin_log_read!(pooled, $dialect);
            let $conn = &mut *tx;
            let output: Result<_, $crate::StoreError> = $body;
            let value = output?;
            tx.commit().await?;
            Ok(value)
        })
    }};
}
pub(super) use with_log_read;

impl RequestLogs {
    /// Retires complete weeks and deletes up to `batch` rows in the boundary week.
    ///
    /// # Errors
    /// Returns a database error if retention cannot be committed.
    pub async fn prune_at_retention_boundary(
        &self,
        cutoff_ms: i64,
        batch: u32,
    ) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = crate::repository::write_tx!(conn, dialect);
            retire_log_weeks!(Db, &mut *tx, cutoff_ms);
            let deleted =
                super::routing::prune_request_log_rows!(Db, &mut *tx, dialect, cutoff_ms, batch);
            tx.commit().await?;
            Ok(deleted)
        })
    }

    /// Drops weekly tables already retired by the committed retention policy.
    ///
    /// # Errors
    /// Returns an error if a table or catalog entry cannot be removed.
    pub async fn drop_retired_segments(&self) -> Result<u64, StoreError> {
        let starts: Vec<i64> = with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok::<_, StoreError>(sqlx::query_scalar(
                "SELECT starts_at FROM log_segments
                 WHERE starts_at < (SELECT retired_before FROM request_log_retention WHERE singleton = 1)
                 ORDER BY starts_at",
            ).fetch_all(&mut *conn).await?)
        })?;
        let mut dropped = 0;
        for starts_at in starts {
            let table = week_table(starts_at)?;
            dropped += with_week_ddl!(&self.pool, starts_at, |Db, conn, _dialect| {
                sqlx::query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                    .persistent(false)
                    .execute(&mut *conn)
                    .await?;
                let mut unregister =
                    sqlx::QueryBuilder::<Db>::new("DELETE FROM log_segments WHERE starts_at = ");
                let result = unregister
                    .push_bind(starts_at)
                    .build()
                    .execute(&mut *conn)
                    .await?;
                Ok(result.rows_affected())
            })?;
            tokio::task::yield_now().await;
        }
        Ok(dropped)
    }

    /// Removes the legacy copy after weekly storage is active, retaining its
    /// empty schema as the template for newly created weekly tables.
    ///
    /// # Errors
    /// Fails if the cutover has not been activated or removal cannot complete.
    pub async fn reclaim_legacy_rows(&self) -> Result<(), StoreError> {
        with_db!(&self.pool, |_Db, conn, dialect| {
            let enabled: bool = sqlx::query_scalar(WEEKLY_ENABLED)
                .fetch_one(&mut *conn)
                .await?;
            if !enabled {
                return Err(StoreError::Invalid(
                    "activate weekly request log storage before reclaiming the legacy copy".into(),
                ));
            }
            let sql = match dialect {
                Dialect::Sqlite => "DELETE FROM request_logs",
                Dialect::Postgres | Dialect::Mysql => "TRUNCATE TABLE request_logs",
            };
            sqlx::query(sql).execute(&mut *conn).await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::request_logs::tests::row;
    use crate::{LogQuery, SecretKey, SpendBy, SpendScope, Store};

    #[tokio::test]
    async fn retired_weeks_are_hidden_then_dropped_and_never_recreated() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let logs = store.request_logs();
        let old = crate::RequestLogRecord {
            user_id: Some(17),
            ..row(1, Some(18), "old-week")
        };
        logs.insert(std::slice::from_ref(&old)).await.unwrap();
        assert!(logs.reclaim_legacy_rows().await.is_err());
        logs.activate_weekly_segments().await.unwrap();
        logs.reclaim_legacy_rows().await.unwrap();
        logs.reclaim_legacy_rows().await.unwrap();
        assert_eq!(
            logs.list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap()
            .len(),
            1
        );
        let old_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(old_count, 0);

        store.prune_retained_logs(100).await.unwrap();
        let query = LogQuery {
            limit: 10,
            ..Default::default()
        };
        assert!(logs.list(&query).await.unwrap().is_empty());
        let copied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs_19691229")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(copied, 1, "the policy retired the week as a unit");

        // A drop that completed before catalog deletion must be safe to resume.
        sqlx::query("DROP TABLE request_logs_19691229")
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(logs.drop_retired_segments().await.unwrap(), 1);
        assert_eq!(logs.drop_retired_segments().await.unwrap(), 0);
        logs.insert(&[old]).await.unwrap();
        assert!(logs.list(&query).await.unwrap().is_empty());
        let recreated: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'request_logs_19691229'",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(recreated, 0);
        let spend = logs
            .spend(0, 3_600_000, SpendBy::Account, SpendScope::Account(17))
            .await
            .unwrap();
        assert_eq!((spend[0].totals.requests, spend[0].totals.cost), (2, 84));
    }

    #[tokio::test]
    async fn sqlite_reader_keeps_a_consistent_snapshot_during_week_drop() {
        let path = std::env::temp_dir().join(format!(
            "fastllm-week-retention-{}.db",
            uuid::Uuid::now_v7()
        ));
        let key = SecretKey::generate().unwrap().0;
        let writer = Store::open(&path, key.clone()).await.unwrap();
        let reader = Store::open(&path, key).await.unwrap();
        let logs = writer.request_logs();
        logs.insert(&[row(1, None, "old-week")]).await.unwrap();
        logs.activate_weekly_segments().await.unwrap();

        let mut snapshot = reader.pool.begin().await.unwrap();
        let _: Option<i64> = sqlx::query_scalar(super::RETENTION_FLOOR)
            .fetch_one(&mut *snapshot)
            .await
            .unwrap();
        writer.prune_retained_logs(100).await.unwrap();
        assert_eq!(logs.drop_retired_segments().await.unwrap(), 1);
        let read: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs_19691229")
            .fetch_one(&mut *snapshot)
            .await
            .unwrap();
        assert_eq!(read, 1);
        snapshot.commit().await.unwrap();
        let page = reader
            .request_logs()
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(page.is_empty());
        writer.pool.close().await;
        reader.pool.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn retirement_keeps_the_boundary_week_for_row_cleanup() -> Result<(), crate::StoreError> {
        let store = Store::in_memory(SecretKey::generate().unwrap().0).await?;
        let logs = store.request_logs();
        let day = 86_400_000;
        let monday = 4 * day;
        let cutoff = monday + day;
        logs.insert(&[
            row(monday - 1, None, "complete-week"),
            row(monday, None, "expired-edge"),
            row(cutoff, None, "kept-edge"),
        ])
        .await?;
        logs.activate_weekly_segments().await?;
        let mut tx = store.pool.begin().await?;
        super::retire_log_weeks!(sqlx::Sqlite, &mut *tx, cutoff);
        tx.commit().await?;
        assert_eq!(logs.drop_retired_segments().await?, 1);
        assert_eq!(logs.prune(cutoff, 100).await?, 1);
        let rows = logs
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model, "kept-edge");
        Ok(())
    }
}
