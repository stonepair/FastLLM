//! Inspection and operator actions for the durable request log outbox.

use sqlx::Connection;

use super::RequestLogOutbox;
use crate::StoreError;
use crate::query::Dialect;
use crate::repository::{database_seconds, with_db, write_tx};

/// A business database's shared queue state, including slots reserved by producers.
#[derive(Debug, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct LogOutboxStatus {
    pub pending_events: i64,
    pub pending_payload_bytes: i64,
    pub oldest_created_at: Option<i64>,
    pub slots_used: i64,
    pub slot_limit: i64,
    /// Sampling time from the database clock, in Unix seconds.
    pub sampled_at: i64,
}

impl LogOutboxStatus {
    #[must_use]
    pub fn oldest_age_seconds(&self) -> i64 {
        self.oldest_created_at
            .map_or(0, |oldest| self.sampled_at.saturating_sub(oldest).max(0))
    }
}

/// A pending event with a recorded failure. Times use Unix seconds.
#[derive(Debug, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct FailedLogEvent {
    pub event_id: String,
    pub operation_id: String,
    pub event_version: i64,
    pub schema_version: i64,
    pub log_id: i64,
    pub created_at: i64,
    /// Next attempt time, or the current lease's expiration if claimed.
    pub available_at: i64,
    pub active_lease: bool,
    pub attempts: i64,
    pub last_failed_at: Option<i64>,
    pub last_error: String,
}

/// Outcome of asking an existing pending event to retry immediately.
#[derive(Debug, PartialEq, Eq)]
pub enum LogRetry {
    Scheduled,
    AlreadyReady,
    ActiveLease,
    NotFailed,
    NotFound,
}

impl RequestLogOutbox {
    /// Samples backlog and capacity without fetching event payloads.
    ///
    /// # Errors
    /// Returns an error if the business database cannot be read.
    pub async fn status(&self) -> Result<LogOutboxStatus, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let integer = match dialect {
                Dialect::Sqlite => "INTEGER",
                Dialect::Postgres => "BIGINT",
                Dialect::Mysql => "SIGNED",
            };
            let mut query = sqlx::QueryBuilder::<Db>::new(
                "SELECT COUNT(*) AS pending_events, CAST(COALESCE(SUM(q.payload_bytes), 0) AS ",
            );
            query.push(integer)
                .push(") AS pending_payload_bytes, MIN(q.created_at) AS oldest_created_at,
                (SELECT slots_used FROM request_log_outbox_capacity WHERE singleton = 1) AS slots_used,
                (SELECT slot_limit FROM request_log_outbox_capacity WHERE singleton = 1) AS slot_limit, ")
                .push(dialect.unix_seconds())
                .push(" AS sampled_at FROM request_log_outbox q");
            if matches!(dialect, Dialect::Sqlite) {
                // Read the indexed virtual column, avoiding a scan of the JSON bodies.
                query.push(" INDEXED BY request_log_outbox_created");
            }
            Ok(query.build_query_as().fetch_one(&mut *conn).await?)
        })
    }

    /// Lists up to 500 pending failures, oldest first, optionally for one operation.
    ///
    /// # Errors
    /// Returns an error if the event metadata cannot be read.
    pub async fn failed_events(
        &self,
        operation: Option<&str>,
        limit: u32,
    ) -> Result<Vec<FailedLogEvent>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = sqlx::QueryBuilder::<Db>::new(
                "SELECT event_id, operation_id, event_version, schema_version, log_id, created_at,
                   available_at, (lease_token IS NOT NULL AND available_at > ",
            );
            query.push(dialect.unix_seconds()).push(
                ") AS active_lease, attempts, last_failed_at, last_error
                       FROM request_log_outbox WHERE last_error IS NOT NULL",
            );
            if let Some(operation) = operation {
                query.push(" AND operation_id = ").push_bind(operation);
            }
            Ok(query
                .push(" ORDER BY created_at, event_id LIMIT ")
                .push_bind(i64::from(limit.clamp(1, 500)))
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Reschedules a failed event without changing its identity, attempts, or capacity.
    ///
    /// # Errors
    /// Returns an error if the inspection or rescheduling transaction fails.
    pub async fn retry_failed_event(&self, event_id: &str) -> Result<LogRetry, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let current: Option<(i64, bool, bool)> = sqlx::QueryBuilder::<Db>::new(
                "SELECT available_at, (lease_token IS NOT NULL), (last_error IS NOT NULL)
                 FROM request_log_outbox WHERE event_id = ",
            )
            .push_bind(event_id)
            .push(dialect.for_update())
            .build_query_as()
            .fetch_optional(&mut *tx)
            .await?;
            let outcome = if let Some((available, leased, failed)) = current {
                let now = database_seconds!(Db, &mut *tx, dialect);
                if leased && available > now {
                    LogRetry::ActiveLease
                } else if !failed {
                    LogRetry::NotFailed
                } else if !leased && available <= now {
                    LogRetry::AlreadyReady
                } else {
                    sqlx::QueryBuilder::<Db>::new(
                        "UPDATE request_log_outbox SET lease_token = NULL, available_at = ",
                    )
                    .push_bind(now)
                    .push(" WHERE event_id = ")
                    .push_bind(event_id)
                    .build()
                    .execute(&mut *tx)
                    .await?;
                    LogRetry::Scheduled
                }
            } else {
                LogRetry::NotFound
            };
            tx.commit().await?;
            Ok(outcome)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{SecretKey, Settlement, Store, request_logs::tests::row};

    #[tokio::test]
    async fn operator_retry_preserves_the_event_and_cannot_steal_an_active_lease() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let logs = store.request_logs();
        logs.activate_weekly_segments().await.unwrap();
        let queue = logs.outbox();
        let billing = store.relay_billing().with_log_outbox();
        billing
            .settle_request(
                &Settlement {
                    id: "operator-retry".into(),
                    by_account: Default::default(),
                    by_member: Default::default(),
                    by_project: Default::default(),
                    by_api_key: Default::default(),
                    at: fastllm_core::clock::unix_secs(),
                    tz: fastllm_core::ledger::utc(),
                },
                &row(1, None, "模型"),
            )
            .await
            .unwrap();
        let lease = Duration::from_secs(60);
        let event = queue.claim(1, lease).await.unwrap().pop().unwrap();
        let status = queue.status().await.unwrap();
        assert_eq!(status.pending_events, 1);
        assert_eq!(status.pending_payload_bytes, event.payload.len() as i64);
        assert_eq!(status.slots_used, 1);
        assert!(status.oldest_created_at.is_some());
        assert!(queue.failed_events(None, 10).await.unwrap().is_empty());
        assert_eq!(
            queue.retry_failed_event("missing").await.unwrap(),
            LogRetry::NotFound
        );
        assert_eq!(
            queue.retry_failed_event(&event.event_id).await.unwrap(),
            LogRetry::ActiveLease
        );
        assert!(
            queue
                .retry_after(&event, Duration::from_secs(600), "target unavailable")
                .await
                .unwrap()
        );
        assert!(queue.claim(1, lease).await.unwrap().is_empty());

        let listed = queue
            .failed_events(Some("operator-retry"), 10)
            .await
            .unwrap();
        assert!(
            queue
                .failed_events(Some("other"), 10)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(listed[0].event_id, event.event_id);
        assert_eq!(listed[0].last_error, "target unavailable");
        assert!(listed[0].last_failed_at.is_some());
        assert!(!listed[0].active_lease);
        assert!(
            serde_json::to_value(&listed[0])
                .unwrap()
                .get("payload")
                .is_none()
        );
        assert_eq!(
            queue.retry_failed_event(&event.event_id).await.unwrap(),
            LogRetry::Scheduled
        );
        assert_eq!(
            queue.retry_failed_event(&event.event_id).await.unwrap(),
            LogRetry::AlreadyReady
        );
        let current = queue.claim(1, lease).await.unwrap().pop().unwrap();
        assert_eq!(current.event_id, event.event_id);
        assert_eq!(current.attempts, 2);
        assert_eq!(
            queue.retry_failed_event(&event.event_id).await.unwrap(),
            LogRetry::ActiveLease
        );

        sqlx::query("UPDATE request_log_outbox SET available_at = 0")
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(
            queue.retry_failed_event(&event.event_id).await.unwrap(),
            LogRetry::Scheduled
        );
        assert!(!queue.acknowledge(&current).await.unwrap());
        let current = queue.claim(1, lease).await.unwrap().pop().unwrap();
        assert_eq!(current.attempts, 3);
        assert!(queue.acknowledge(&current).await.unwrap());
        let status = queue.status().await.unwrap();
        assert_eq!(
            (
                status.pending_events,
                status.pending_payload_bytes,
                status.slots_used
            ),
            (0, 0, 0)
        );
        assert_eq!(status.oldest_age_seconds(), 0);
    }
}
