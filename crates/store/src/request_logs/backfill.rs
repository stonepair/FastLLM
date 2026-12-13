//! Restartable backfill from the legacy request log table into weekly tables.

use std::collections::BTreeMap;

use sqlx::{AssertSqlSafe, Connection};

use super::segments::{WEEK_MS, Week};
use super::{LOG_COLUMNS, RequestLogs};
use crate::StoreError;
use crate::repository::{read_tx, with_db, write_tx};

const BATCH_SIZE: i64 = 10_000;
const CHECKPOINT: &str = "SELECT last_id FROM request_log_backfill WHERE singleton = 1";

struct Batch {
    previous_id: Option<i64>,
    last_id: i64,
    weeks: BTreeMap<i64, (Week, u64)>,
}

impl RequestLogs {
    /// Copies the legacy logs to their UTC week tables and verifies the copy.
    /// Stop gateway writers and retention maintenance before running this.
    ///
    /// # Errors
    /// Fails if a batch cannot be copied or the result differs from the source.
    pub async fn backfill_weekly_segments(&self) -> Result<u64, StoreError> {
        if self.outbox_active().await? {
            return Err(StoreError::Invalid(
                "change weekly log storage on the independent log database".into(),
            ));
        }
        if self.weekly_enabled().await? {
            return Err(StoreError::Invalid(
                "weekly request log storage is already active".into(),
            ));
        }
        while self.backfill_batch(BATCH_SIZE).await? {}
        self.verify_backfill().await
    }

    /// Backfills and activates weekly request log storage.
    /// Keep gateway writers and retention maintenance stopped until this returns.
    ///
    /// # Errors
    /// Fails if the source cannot be copied, verified, or switched.
    pub async fn activate_weekly_segments(&self) -> Result<u64, StoreError> {
        let copied = self.backfill_weekly_segments().await?;
        self.prepare_weekly_segments(fastllm_core::clock::unix_millis())
            .await?;
        self.prepare_recovery_weeks(true).await?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let allocated: i64 =
                sqlx::query_scalar("SELECT last_id FROM request_log_layout WHERE singleton = 1")
                    .fetch_one(&mut *tx)
                    .await?;
            let highest = super::routing::legacy_log_watermark!(&mut *tx, dialect);
            let affected =
                sqlx::QueryBuilder::<Db>::new("UPDATE request_log_layout SET last_id = ")
                    .push_bind(highest.max(allocated))
                    .push(", weekly_enabled = TRUE WHERE singleton = 1 AND weekly_enabled = FALSE")
                    .build()
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            if affected != 1 {
                return Err(StoreError::Invalid(
                    "weekly request log storage is already active".into(),
                ));
            }
            tx.commit().await?;
            Ok(copied)
        })
    }

    async fn plan_backfill(&self, limit: i64) -> Result<Option<Batch>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let previous_id: Option<i64> =
                sqlx::query_scalar(CHECKPOINT).fetch_one(&mut *conn).await?;
            let mut query =
                sqlx::QueryBuilder::<Db>::new("SELECT id, created_at FROM request_logs");
            if let Some(id) = previous_id {
                query.push(" WHERE id > ").push_bind(id);
            }
            query.push(" ORDER BY id LIMIT ").push_bind(limit);
            let rows: Vec<(i64, i64)> = query.build_query_as().fetch_all(&mut *conn).await?;
            let Some(&(last_id, _)) = rows.last() else {
                return Ok(None);
            };
            let mut counts = BTreeMap::new();
            for (_, created_at) in rows {
                *counts.entry(Week::start_at(created_at)?).or_insert(0) += 1;
            }
            let weeks = counts
                .into_iter()
                .map(|(start, count)| Ok((start, (Week::containing(start)?, count))))
                .collect::<Result<_, StoreError>>()?;
            Ok(Some(Batch {
                previous_id,
                last_id,
                weeks,
            }))
        })
    }

    async fn backfill_batch(&self, limit: i64) -> Result<bool, StoreError> {
        let Some(batch) = self.plan_backfill(limit).await? else {
            return Ok(false);
        };
        // MySQL DDL commits implicitly. Prepare tables before taking the
        // checkpoint lock so table creation stays outside the copy transaction.
        for (week, _) in batch.weeks.values() {
            self.prepare_segment(week).await?;
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut checkpoint = sqlx::QueryBuilder::<Db>::new(CHECKPOINT);
            checkpoint.push(dialect.for_update());
            let current: Option<i64> = checkpoint.build_query_scalar().fetch_one(&mut *tx).await?;
            if current != batch.previous_id {
                // Another backfill command committed first. Replan from its checkpoint.
                tx.rollback().await?;
                return Ok(true);
            }

            let mut copied_rows = 0_i64;
            for (week, expected) in batch.weeks.values() {
                let mut copy = sqlx::QueryBuilder::<Db>::new("INSERT INTO ");
                copy.push(&week.table_name)
                    .push(" (id, operation_id, ")
                    .push(LOG_COLUMNS)
                    .push(") SELECT id, operation_id, ")
                    .push(LOG_COLUMNS)
                    .push(" FROM request_logs WHERE id <= ")
                    .push_bind(batch.last_id)
                    .push(" AND created_at >= ")
                    .push_bind(week.starts_at)
                    .push(" AND created_at < ")
                    .push_bind(week.starts_at + WEEK_MS);
                if let Some(previous_id) = batch.previous_id {
                    copy.push(" AND id > ").push_bind(previous_id);
                }
                copy.push(" ORDER BY id");
                let inserted = copy.build().persistent(false).execute(&mut *tx).await?;
                if inserted.rows_affected() != *expected {
                    return Err(StoreError::Invalid(format!(
                        "request log source changed while copying {}",
                        week.table_name
                    )));
                }
                copied_rows += i64::try_from(*expected)
                    .map_err(|_| StoreError::Invalid("request log batch is too large".into()))?;
            }
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_backfill SET last_id = ")
                .push_bind(batch.last_id)
                .push(", copied_rows = copied_rows + ")
                .push_bind(copied_rows)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            tracing::debug!(
                last_id = batch.last_id,
                copied_rows,
                "copied request log batch"
            );
            Ok(true)
        })
    }

    async fn verify_backfill(&self) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let segments: Vec<(i64, i64, String)> = sqlx::query_as(
                "SELECT starts_at, ends_at, table_name FROM log_segments ORDER BY starts_at",
            )
            .fetch_all(&mut *tx)
            .await?;
            let copied: i64 = sqlx::query_scalar(
                "SELECT copied_rows FROM request_log_backfill WHERE singleton = 1",
            )
            .fetch_one(&mut *tx)
            .await?;
            let expected: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
                .fetch_one(&mut *tx)
                .await?;
            let mut verified = 0_i64;
            for (start, end, table) in segments {
                let week = Week::containing(start)?;
                if week.starts_at != start || end != start + WEEK_MS || table != week.table_name {
                    return Err(StoreError::Invalid(format!(
                        "invalid request log registration for {}",
                        week.table_name
                    )));
                }
                let mut check = sqlx::QueryBuilder::<Db>::new(
                    "SELECT source.id FROM request_logs source LEFT JOIN ",
                );
                check
                    .push(&week.table_name)
                    .push(" target ON source.id = target.id WHERE source.created_at >= ")
                    .push_bind(week.starts_at)
                    .push(" AND source.created_at < ")
                    .push_bind(end)
                    .push(" AND (target.id IS NULL OR NOT (");
                let mut fields = check.separated(" AND ");
                for column in LOG_COLUMNS
                    .split(',')
                    .map(str::trim)
                    .chain(["operation_id"])
                {
                    fields
                        .push("source.")
                        .push_unseparated(column)
                        .push_unseparated(dialect.nullable_eq())
                        .push_unseparated("target.")
                        .push_unseparated(column);
                }
                check.push(")) LIMIT 1");
                let mismatch: Option<i64> = check
                    .build_query_scalar()
                    .persistent(false)
                    .fetch_optional(&mut *tx)
                    .await?;
                if let Some(id) = mismatch {
                    return Err(StoreError::Invalid(format!(
                        "request log {id} is missing or differs in {}",
                        week.table_name
                    )));
                }
                let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {}",
                    week.table_name
                )))
                .persistent(false)
                .fetch_one(&mut *tx)
                .await?;
                // Check each week to catch extra rows or rows in the wrong week.
                let mut source = sqlx::QueryBuilder::<Db>::new(
                    "SELECT COUNT(*) FROM request_logs WHERE created_at >= ",
                );
                source
                    .push_bind(week.starts_at)
                    .push(" AND created_at < ")
                    .push_bind(end);
                let source: i64 = source.build_query_scalar().fetch_one(&mut *tx).await?;
                if count != source {
                    return Err(StoreError::Invalid(format!(
                        "request log count differs in {}: expected {source}, found {count}",
                        week.table_name
                    )));
                }
                verified += count;
            }
            if verified != expected || verified != copied {
                return Err(StoreError::Invalid(format!(
                    "request log backfill count differs: {expected} source, {copied} copied, {verified} verified"
                )));
            }
            tx.commit().await?;
            u64::try_from(verified)
                .map_err(|_| StoreError::Invalid("negative request log count".into()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_logs::tests::row;
    use crate::{SecretKey, SpendBy, SpendScope, Store};

    #[tokio::test]
    async fn resumes_without_committing_a_partial_batch() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let logs = store.request_logs();
        let day = 86_400_000;
        let boundary = 4 * day;
        let billable = |at| crate::RequestLogRecord {
            user_id: Some(17),
            ..row(at, Some(5), "backfill-model")
        };
        // Log IDs follow completion order, so the third write arrived on Sunday.
        logs.insert(&[
            billable(boundary - 2),
            billable(boundary),
            billable(boundary - 1),
        ])
        .await
        .unwrap();
        sqlx::query("UPDATE request_logs SET operation_id = 'recovered' WHERE id = 3")
            .execute(&store.pool)
            .await
            .unwrap();

        assert!(logs.backfill_batch(1).await.unwrap());
        logs.prepare_weekly_segments(boundary).await.unwrap();
        sqlx::query("INSERT INTO request_logs_19700105 SELECT * FROM request_logs WHERE id = 2")
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(logs.backfill_weekly_segments().await.is_err());
        let copied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs_19691229")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(copied, 1, "the first week of the failed batch rolled back");
        sqlx::query("DELETE FROM request_logs_19700105 WHERE id = 2")
            .execute(&store.pool)
            .await
            .unwrap();

        assert_eq!(logs.backfill_weekly_segments().await.unwrap(), 3);
        assert_eq!(logs.backfill_weekly_segments().await.unwrap(), 3);
        let operation: String =
            sqlx::query_scalar("SELECT operation_id FROM request_logs_19691229 WHERE id = 3")
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert_eq!(operation, "recovered");
        let spend = logs
            .spend(0, WEEK_MS, SpendBy::Account, SpendScope::Account(17))
            .await
            .unwrap();
        assert_eq!((spend[0].totals.requests, spend[0].totals.cost), (3, 126));

        sqlx::query("UPDATE request_logs_19691229 SET cost = 999 WHERE id = 3")
            .execute(&store.pool)
            .await
            .unwrap();
        let error = logs.backfill_weekly_segments().await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("request log 3 is missing or differs")
        );
    }
}
