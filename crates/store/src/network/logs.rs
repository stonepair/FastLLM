//! Request logging for native database pools.

use super::NetworkStore;
use crate::query::Dialect;
use crate::request_logs::outbox::write_delivery_rows;
use crate::request_logs::{write_hourly_deltas, write_spend_deltas};
use crate::{LogEventVersion, LogQuery, RequestLogRecord, RequestLogs, StoreError};

impl NetworkStore {
    /// Request logs and usage reports on the same database as the gateway.
    #[must_use]
    pub fn request_logs(&self) -> RequestLogs {
        RequestLogs::new(self.repository_pool())
    }

    /// Lists matching request logs, newest first.
    ///
    /// # Errors
    /// Returns an error if the query or row decoding fails.
    pub async fn list_request_logs(
        &self,
        query: &LogQuery,
    ) -> Result<Vec<RequestLogRecord>, StoreError> {
        self.request_logs().list(query).await
    }

    /// Records a batch of logs and their hourly counters atomically.
    ///
    /// # Errors
    /// Fails if the database cannot accept the full batch.
    pub async fn insert_request_logs(&self, rows: &[RequestLogRecord]) -> Result<(), StoreError> {
        self.request_logs().insert(rows).await
    }
}

pub(crate) async fn insert_postgres(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rows: &[RequestLogRecord],
    operation: Option<(&str, Option<i64>)>,
    reserved: Option<i64>,
    event: Option<LogEventVersion>,
) -> Result<(), StoreError> {
    write_delivery_rows!(
        sqlx::Postgres,
        &mut **tx,
        crate::query::Dialect::Postgres,
        rows,
        operation,
        reserved,
        event
    );
    if event.is_some() {
        crate::request_logs::spend::write_spend_edges!(
            sqlx::Postgres,
            &mut **tx,
            rows,
            operation.map(|(id, _)| id)
        );
    } else {
        write_hourly_deltas!(sqlx::Postgres, &mut **tx, Dialect::Postgres, rows);
    }
    write_spend_deltas!(sqlx::Postgres, &mut **tx, rows, Dialect::Postgres);
    Ok(())
}

pub(crate) async fn insert_mysql(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    rows: &[RequestLogRecord],
    operation: Option<(&str, Option<i64>)>,
    reserved: Option<i64>,
    event: Option<LogEventVersion>,
) -> Result<(), StoreError> {
    write_delivery_rows!(
        sqlx::MySql,
        &mut **tx,
        crate::query::Dialect::Mysql,
        rows,
        operation,
        reserved,
        event
    );
    if event.is_some() {
        crate::request_logs::spend::write_spend_edges!(
            sqlx::MySql,
            &mut **tx,
            rows,
            operation.map(|(id, _)| id)
        );
    } else {
        write_hourly_deltas!(sqlx::MySql, &mut **tx, Dialect::Mysql, rows);
    }
    write_spend_deltas!(sqlx::MySql, &mut **tx, rows, Dialect::Mysql);
    Ok(())
}
