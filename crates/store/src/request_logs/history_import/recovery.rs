//! Handoff of placeholders already counted in the source's local hourly history.

use super::*;
use crate::request_logs::routing::week_start_from_hour;

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub(in crate::request_logs) struct ImportedRecovery {
    pub operation_id: String,
    pub hour: i64,
    pub model: String,
    pub user_id: i64,
    pub log_id: Option<i64>,
}

macro_rules! read_recoveries {
    ($db:ty, $conn:expr, $dialect:ident, $select:expr, $after:expr) => {{
        let key = if matches!($dialect, Dialect::Postgres) {
            r#"operation_id COLLATE "C""#
        } else {
            "operation_id"
        };
        let mut query = sqlx::QueryBuilder::<$db>::new($select);
        if let Some(after) = $after {
            query.push(" WHERE ").push(key).push(" > ").push_bind(after);
        }
        query
            .push(" ORDER BY ")
            .push(key)
            .push(" LIMIT ")
            .push_bind(BATCH_SIZE)
            .build_query_as::<ImportedRecovery>()
            .fetch_all($conn)
            .await?
    }};
}

impl RequestLogs {
    pub(super) async fn copy_history_recoveries(
        &self,
        target: &Self,
        boundary: &SourceBoundary,
        source_weeks: Option<&BTreeMap<i64, Week>>,
    ) -> Result<u64, StoreError> {
        let mut after = None;
        let mut total = 0;
        loop {
            let mut rows = self.local_recoveries(after.as_deref()).await?;
            for row in &mut rows {
                if row.log_id.is_some() {
                    return Err(StoreError::Invalid(
                        "request log history contains a recovery owned by an outbox".into(),
                    ));
                }
                let table = if let Some(weeks) = source_weeks {
                    weeks
                        .get(&week_start_from_hour(row.hour)?)
                        .map(|week| week.table_name.as_str())
                } else {
                    Some(HistoryTable::SINGLE.name)
                };
                if let Some(table) = table {
                    row.log_id = self.recovery_log_id(table, row).await?;
                }
            }
            Box::pin(target.copy_recovery_batch(boundary, after.as_deref(), &rows)).await?;
            total += rows.len() as u64;
            let Some(last) = rows.pop() else {
                return Ok(total);
            };
            after = Some(last.operation_id);
        }
    }

    async fn local_recoveries(
        &self,
        after: Option<&str>,
    ) -> Result<Vec<ImportedRecovery>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            Ok(read_recoveries!(
                Db,
                &mut *conn,
                dialect,
                "SELECT operation_id, hour, model, user_id, outbox_log_id AS log_id FROM relay_reconciliation",
                after
            ))
        })
    }

    async fn recovery_log_id(
        &self,
        table: &str,
        recovery: &ImportedRecovery,
    ) -> Result<Option<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let raw: Option<(i64, i64, String, Option<i64>)> =
                sqlx::QueryBuilder::<Db>::new("SELECT id, created_at, model, user_id FROM ")
                    .push(table)
                    .push(" WHERE operation_id = ")
                    .push_bind(&recovery.operation_id)
                    .build_query_as()
                    .persistent(false)
                    .fetch_optional(&mut *conn)
                    .await?;
            if let Some((id, at, model, user)) = raw {
                if at.div_euclid(3_600_000) * 3600 != recovery.hour
                    || model != recovery.model
                    || user.unwrap_or(0) != recovery.user_id
                {
                    return Err(StoreError::Invalid(format!(
                        "request log and recovery bucket disagree for {}",
                        recovery.operation_id
                    )));
                }
                Ok(Some(id))
            } else {
                Ok(None)
            }
        })
    }

    async fn copy_recovery_batch(
        &self,
        boundary: &SourceBoundary,
        after: Option<&str>,
        rows: &[ImportedRecovery],
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_import!(Db, &mut *tx, dialect, boundary);
            const SELECT: &str = "SELECT operation_id, hour, model, user_id, log_id FROM request_log_imported_recoveries";
            let stored = read_recoveries!(Db, &mut *tx, dialect, SELECT, after);
            let missing = missing_rows(rows, &stored, "request_log_imported_recoveries")?;
            if !missing.is_empty() {
                sqlx::QueryBuilder::<Db>::new(
                    "INSERT INTO request_log_imported_recoveries (operation_id, hour, model, user_id, log_id) ",
                )
                .push_values(missing, |mut values, row| {
                    values.push_bind(&row.operation_id)
                        .push_bind(row.hour)
                        .push_bind(&row.model)
                        .push_bind(row.user_id)
                        .push_bind(row.log_id);
                }).build().persistent(false).execute(&mut *tx).await?;
                if read_recoveries!(Db, &mut *tx, dialect, SELECT, after) != rows {
                    return Err(StoreError::Invalid(
                        "historical recovery records did not verify".into(),
                    ));
                }
            }
            tx.commit().await?;
            Ok(())
        })
    }
}
