//! Durable source queue for forwarding billed request logs.

use std::time::Duration;

use sqlx::Connection;

use super::{RequestLogRecord, RequestLogs, capacity::adjust_log_capacity};
use crate::StoreError;
use crate::query::Dialect;
use crate::repository::{RepositoryPool, database_seconds, with_db, write_tx};

pub(crate) const PAYLOAD_SCHEMA: i64 = 1;
const MAX_CLAIM: u32 = 500;

#[derive(Debug, Clone, Copy)]
pub(crate) enum LogDelivery {
    Local,
    Outbox,
}

impl LogDelivery {
    pub(crate) fn event(self, version: LogEventVersion) -> Option<LogEventVersion> {
        matches!(self, Self::Outbox).then_some(version)
    }
}

/// The order in which changes to one operation supersede one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum LogEventVersion {
    Recovered = 1,
    Settled = 2,
}

/// A durable delivery and the lease that authorizes this claim.
#[derive(Debug, sqlx::FromRow)]
pub struct ClaimedLogEvent {
    pub event_id: String,
    pub operation_id: String,
    pub attempts: i64,
    log_id: i64,
    event_version: i64,
    schema_version: i64,
    pub(super) payload: String,
    #[sqlx(skip)]
    pub(super) source_database_id: String,
    #[sqlx(skip)]
    lease_token: String,
}

macro_rules! log_database_identity {
    ($db:ty, $conn:expr) => {{
        const SELECT_ID: &str =
            "SELECT database_id FROM request_log_delivery_identity WHERE singleton = 1";
        let existing: Option<String> = sqlx::query_scalar(SELECT_ID).fetch_one($conn).await?;
        if let Some(existing) = existing {
            existing
        } else {
            sqlx::QueryBuilder::<$db>::new(
                "UPDATE request_log_delivery_identity SET database_id = ",
            )
            .push_bind(uuid::Uuid::now_v7().to_string())
            .push(" WHERE singleton = 1 AND database_id IS NULL")
            .build()
            .execute($conn)
            .await?;
            sqlx::query_scalar::<_, String>(SELECT_ID)
                .fetch_one($conn)
                .await?
        }
    }};
}
pub(super) use log_database_identity;

impl ClaimedLogEvent {
    /// Decodes a claimed event, restoring the assigned log ID in its record.
    ///
    /// # Errors
    /// Fails if the event uses an unsupported version or its record is unreadable.
    pub fn decode(&self) -> Result<(LogEventVersion, RequestLogRecord), StoreError> {
        if self.schema_version != PAYLOAD_SCHEMA {
            return Err(StoreError::Invalid(format!(
                "unknown request log event schema {}",
                self.schema_version
            )));
        }
        let version = match self.event_version {
            1 => LogEventVersion::Recovered,
            2 => LogEventVersion::Settled,
            version => {
                return Err(StoreError::Invalid(format!(
                    "unknown log event version {version}"
                )));
            }
        };
        let mut row: RequestLogRecord = serde_json::from_str(&self.payload)
            .map_err(|error| StoreError::Invalid(format!("invalid request log event: {error}")))?;
        row.id = self.log_id;
        Ok((version, row))
    }
}

/// Persistent delivery queue on the business database.
#[derive(Debug, Clone)]
pub struct RequestLogOutbox {
    pub(super) pool: RepositoryPool,
}

impl RequestLogs {
    /// Gets the delivery queue associated with this business database.
    #[must_use]
    pub fn outbox(&self) -> RequestLogOutbox {
        RequestLogOutbox {
            pool: self.pool.clone(),
        }
    }

    pub(crate) async fn reserve_delivery_ids(
        &self,
        count: usize,
    ) -> Result<Option<i64>, StoreError> {
        if count == 0 {
            return Ok(None);
        }
        let allocated: bool = with_db!(&self.pool, |_Db, conn, _dialect| {
            sqlx::query_scalar(
                "SELECT weekly_enabled OR outbox_active FROM request_log_layout
                 CROSS JOIN request_log_delivery_identity WHERE request_log_layout.singleton = 1
                   AND request_log_delivery_identity.singleton = 1",
            )
            .fetch_one(&mut *conn)
            .await?
        });
        if !allocated {
            return Err(StoreError::Invalid(
                "activate the request log ID allocator before using the outbox".into(),
            ));
        }
        self.allocate_weekly_ids(count).await.map(Some)
    }
}

fn deadline(now: i64, delay: Duration) -> Result<i64, StoreError> {
    i64::try_from(delay.as_secs())
        .ok()
        .and_then(|secs| now.checked_add(secs))
        .ok_or_else(|| {
            StoreError::Invalid("outbox delay is outside the database clock range".into())
        })
}

#[derive(Clone, Copy)]
enum LeaseChange<'a> {
    Renew(Duration),
    Retry(Duration, &'a str),
}

impl RequestLogOutbox {
    /// Atomically claims up to 500 due events for a lease in whole seconds.
    ///
    /// # Errors
    /// Fails on an invalid lease duration or a database error.
    pub async fn claim(
        &self,
        limit: u32,
        lease: Duration,
    ) -> Result<Vec<ClaimedLogEvent>, StoreError> {
        if lease.as_secs() == 0 {
            return Err(StoreError::Invalid(
                "outbox lease must be at least one second".into(),
            ));
        }
        if limit == 0 {
            return Ok(Vec::new());
        }
        let token = uuid::Uuid::now_v7().to_string();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let now = database_seconds!(Db, &mut *tx, dialect);
            let until = deadline(now, lease)?;
            let mut query = sqlx::QueryBuilder::<Db>::new(
                "SELECT event_id, operation_id, event_version, schema_version,
                        log_id, payload, attempts
                 FROM request_log_outbox WHERE available_at <= ",
            );
            query
                .push_bind(now)
                .push(" ORDER BY available_at, event_id LIMIT ")
                .push_bind(i64::from(limit.min(MAX_CLAIM)));
            if !matches!(dialect, Dialect::Sqlite) {
                query.push(" FOR UPDATE SKIP LOCKED");
            }
            let mut events: Vec<ClaimedLogEvent> =
                query.build_query_as().fetch_all(&mut *tx).await?;
            if !events.is_empty() {
                let database_id = log_database_identity!(Db, &mut *tx);
                let mut update =
                    sqlx::QueryBuilder::<Db>::new("UPDATE request_log_outbox SET lease_token = ");
                update
                    .push_bind(&token)
                    .push(", available_at = ")
                    .push_bind(until)
                    .push(", attempts = attempts + 1 WHERE event_id IN (");
                let mut ids = update.separated(", ");
                for event in &mut events {
                    ids.push_bind(&event.event_id);
                    event.attempts += 1;
                    event.lease_token.clone_from(&token);
                    event.source_database_id.clone_from(&database_id);
                }
                ids.push_unseparated(")");
                update.build().persistent(false).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(events)
        })
    }

    /// Removes a delivered event. Returns false when this lease is no longer current.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn acknowledge(&self, event: &ClaimedLogEvent) -> Result<bool, StoreError> {
        Ok(self.acknowledge_claim(std::slice::from_ref(event)).await? == 1)
    }

    // Every event from one claim shares its lease token.
    pub(super) async fn acknowledge_claim(
        &self,
        events: &[ClaimedLogEvent],
    ) -> Result<usize, StoreError> {
        let Some(first) = events.first() else {
            return Ok(0);
        };
        debug_assert!(
            events
                .iter()
                .all(|event| event.lease_token == first.lease_token)
        );
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = conn.begin().await?;
            let mut query = sqlx::QueryBuilder::<Db>::new(
                "DELETE FROM request_log_outbox WHERE lease_token = ",
            );
            query
                .push_bind(&first.lease_token)
                .push(" AND available_at > ")
                .push(dialect.unix_seconds())
                .push(" AND event_id IN (");
            let mut ids = query.separated(", ");
            for event in events {
                ids.push_bind(&event.event_id);
            }
            ids.push_unseparated(")");
            let deleted = query
                .build()
                .persistent(false)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if deleted == 0 {
                return Ok(0);
            }
            let slots = i64::try_from(deleted).map_err(|_| {
                StoreError::Invalid("request log acknowledgement count exceeds capacity".into())
            })?;
            adjust_log_capacity!(Db, &mut *tx, -slots, false);
            tx.commit().await?;
            usize::try_from(deleted).map_err(|_| {
                StoreError::Invalid("request log acknowledgement count exceeds capacity".into())
            })
        })
    }

    /// Extends an active lease. Returns false when the event has been claimed again or expired.
    ///
    /// # Errors
    /// Fails on an invalid lease duration or a database error.
    pub async fn renew(
        &self,
        event: &ClaimedLogEvent,
        lease: Duration,
    ) -> Result<bool, StoreError> {
        if lease.as_secs() == 0 {
            return Err(StoreError::Invalid(
                "outbox lease must be at least one second".into(),
            ));
        }
        self.change_lease(event, LeaseChange::Renew(lease)).await
    }

    /// Releases a claim and makes the event eligible again after a delay.
    ///
    /// # Errors
    /// Fails on an invalid retry delay or a database error.
    pub async fn retry_after(
        &self,
        event: &ClaimedLogEvent,
        delay: Duration,
        reason: &str,
    ) -> Result<bool, StoreError> {
        self.change_lease(event, LeaseChange::Retry(delay, reason))
            .await
    }

    async fn change_lease(
        &self,
        event: &ClaimedLogEvent,
        change: LeaseChange<'_>,
    ) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = database_seconds!(Db, &mut *conn, dialect);
            let mut query =
                sqlx::QueryBuilder::<Db>::new("UPDATE request_log_outbox SET available_at = ");
            match change {
                LeaseChange::Renew(lease) => {
                    let until = deadline(now, lease)?;
                    query
                        .push("CASE WHEN available_at > ")
                        .push_bind(until)
                        .push(" THEN available_at ELSE ")
                        .push_bind(until)
                        .push(" END");
                }
                LeaseChange::Retry(delay, reason) => {
                    let reason: String = reason.chars().take(1024).collect();
                    query
                        .push_bind(deadline(now, delay)?)
                        .push(", lease_token = NULL, last_error = ")
                        .push_bind(reason)
                        .push(", last_failed_at = ")
                        .push_bind(now);
                }
            }
            query
                .push(" WHERE event_id = ")
                .push_bind(&event.event_id)
                .push(" AND lease_token = ")
                .push_bind(&event.lease_token)
                .push(" AND available_at > ")
                .push(dialect.unix_seconds());
            let result = query.build().execute(&mut *conn).await?;
            Ok(result.rows_affected() != 0)
        })
    }
}

macro_rules! enqueue_log_event {
    ($db:ty, $conn:expr, $dialect:expr, $operation:expr, $version:expr, $log_id:expr, $row:expr) => {{
        use $crate::request_logs::outbox::PAYLOAD_SCHEMA;
        let id: i64 = $log_id.ok_or_else(||
            $crate::StoreError::Invalid("request log event needs a reserved ID".into())
        )?;
        let payload = serde_json::to_string($row).map_err(|error| {
            $crate::StoreError::Invalid(format!("cannot encode request log event: {error}"))
        })?;
        let mut query = sqlx::QueryBuilder::<$db>::new(
            "INSERT INTO request_log_outbox
             (event_id, operation_id, event_version, schema_version, log_id, payload, created_at, available_at)
             VALUES (",
        );
        query.separated(", ")
            .push_bind(uuid::Uuid::now_v7().to_string())
            .push_bind($operation)
            .push_bind($version as i64)
            .push_bind(PAYLOAD_SCHEMA)
            .push_bind(id)
            .push_bind(payload)
            .push($dialect.unix_seconds())
            .push($dialect.unix_seconds())
            .push_unseparated(")");
        query.build().execute($conn).await?;
        if matches!($version, $crate::request_logs::LogEventVersion::Recovered) {
            let mut remember = sqlx::QueryBuilder::<$db>::new(
                "UPDATE relay_reconciliation SET outbox_log_id = ",
            );
            remember.push_bind(id).push(" WHERE operation_id = ").push_bind($operation)
                .build().execute($conn).await?;
        }
    }};
}
pub(crate) use enqueue_log_event;

macro_rules! write_delivery_rows {
    ($db:ty, $conn:expr, $dialect:expr, $rows:expr, $operation:expr, $reserved:expr, $event:expr) => {{
        let event: Option<$crate::request_logs::LogEventVersion> = $event;
        if let Some(version) = event {
            let Some((operation, stored_id)) = $operation else {
                return Err($crate::StoreError::Invalid(
                    "outbox event needs an operation ID".into(),
                ));
            };
            let [row] = $rows else {
                return Err($crate::StoreError::Invalid(
                    "outbox event needs exactly one log".into(),
                ));
            };
            $crate::request_logs::outbox::enqueue_log_event!(
                $db,
                $conn,
                $dialect,
                operation,
                version,
                stored_id.or($reserved),
                row
            );
        } else {
            $crate::request_logs::routing::write_routed_log_rows!(
                $db, $conn, $dialect, $rows, $operation, $reserved, true
            );
        }
    }};
}
pub(crate) use write_delivery_rows;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_logs::tests::row;
    use crate::{LogQuery, Outcome, Role, SecretKey, Settlement, SpendBy, SpendScope, Store};
    use fastllm_core::{ledger::Ask, reservation::Payer};

    #[tokio::test]
    async fn settlement_and_outbox_commit_together_and_late_settlement_reuses_log_id() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let logs = store.request_logs();
        logs.activate_weekly_segments().await.unwrap();
        let queue = logs.outbox();
        queue.set_capacity(2).await.unwrap();
        let billing = store.relay_billing().with_log_outbox();
        let account = store
            .billing()
            .create_user("outbox", Role::User)
            .await
            .unwrap();
        store.billing().adjust_balance(account, 100).await.unwrap();
        let operation = "outbox-operation";
        let ask = Ask {
            model: "outbox-model",
            speed_tier: Default::default(),
            tools: Default::default(),
            body_bytes: 0,
            max_output: None,
            groups: &[],
        };
        let payer = Payer {
            user: account,
            org: None,
            member: None,
            api_key: None,
            project: None,
        };
        assert!(
            billing
                .admit_request(operation, payer, ask, |_, _| Ok(Some(20)))
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(queue.capacity().await.unwrap().slots_used, 2);
        assert!(matches!(
            billing
                .admit_request("over-capacity", payer, ask, |_, _| Ok(Some(20)))
                .await,
            Err(StoreError::RequestLogCapacity)
        ));
        assert!(!billing.renew_request("over-capacity").await.unwrap());
        let placeholder = RequestLogRecord {
            user_id: Some(account),
            cost: None,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            status: 499,
            outcome: Outcome::GatewayError,
            ..row(1, None, "outbox-model")
        };
        assert!(
            billing
                .note_upstream_attempt(operation, None, &placeholder)
                .await
                .unwrap()
        );
        sqlx::query("UPDATE billing_holds SET expires_at = 0")
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(billing.recover_request_holds().await.unwrap(), 1);
        assert_eq!(queue.capacity().await.unwrap().slots_used, 2);
        let lease = Duration::from_secs(60);
        let recovered = queue.claim(1, lease).await.unwrap().pop().unwrap();
        let (version, record) = recovered.decode().unwrap();
        assert_eq!(version, LogEventVersion::Recovered);
        assert_eq!(record.status, 499);
        assert!(queue.acknowledge(&recovered).await.unwrap());
        assert_eq!(queue.capacity().await.unwrap().slots_used, 1);
        assert!(matches!(
            billing
                .admit_request("over-capacity", payer, ask, |_, _| Ok(Some(20)))
                .await,
            Err(StoreError::RequestLogCapacity)
        ));
        sqlx::query("UPDATE relay_reconciliation SET recovered_at = 0")
            .execute(&store.pool)
            .await
            .unwrap();
        billing.prune_idempotency().await.unwrap();

        let settled = RequestLogRecord {
            status: 200,
            outcome: Outcome::Complete,
            cost: Some(20),
            input_tokens: 3,
            output_tokens: 5,
            ..placeholder
        };
        let charge = Settlement {
            id: operation.into(),
            by_account: [(account, 20)].into(),
            by_member: Default::default(),
            by_api_key: Default::default(),
            by_project: Default::default(),
            at: fastllm_core::clock::unix_secs(),
            tz: fastllm_core::ledger::utc(),
        };
        sqlx::query(
            "CREATE TRIGGER reject_outbox BEFORE INSERT ON request_log_outbox
             BEGIN SELECT RAISE(ABORT, 'test rejected outbox write'); END",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        assert!(billing.settle_request(&charge, &settled).await.is_err());
        assert_eq!(store.billing().user(account).await.unwrap().balance, 100);
        assert_eq!(queue.capacity().await.unwrap().slots_used, 1);
        assert!(queue.claim(1, lease).await.unwrap().is_empty());
        let retained: i64 = sqlx::query_scalar(
            "SELECT outbox_log_id FROM relay_reconciliation WHERE operation_id = ?",
        )
        .bind(operation)
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(retained, record.id);
        sqlx::query("DROP TRIGGER reject_outbox")
            .execute(&store.pool)
            .await
            .unwrap();

        billing.settle_request(&charge, &settled).await.unwrap();
        billing.settle_request(&charge, &settled).await.unwrap();
        assert_eq!(store.billing().user(account).await.unwrap().balance, 80);
        assert!(
            logs.list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap()
            .is_empty()
        );
        let spend = logs
            .spend(0, 3_600_000, SpendBy::Account, SpendScope::Account(account))
            .await
            .unwrap();
        assert_eq!(
            (
                spend[0].totals.requests,
                spend[0].totals.failed,
                spend[0].totals.cost
            ),
            (1, 0, 20)
        );

        let mut events = queue.claim(10, lease).await.unwrap();
        assert_eq!(events.len(), 1);
        let first = events.pop().unwrap();
        let (version, delivered) = first.decode().unwrap();
        assert_eq!(version, LogEventVersion::Settled);
        assert_eq!(delivered.id, record.id);
        assert_eq!(delivered.cost, Some(20));
        assert!(queue.claim(1, lease).await.unwrap().is_empty());
        sqlx::query("UPDATE request_log_outbox SET available_at = 0 WHERE event_id = ?")
            .bind(&first.event_id)
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(!queue.acknowledge(&first).await.unwrap());
        let second = queue.claim(1, lease).await.unwrap().pop().unwrap();
        assert_eq!(first.event_id, second.event_id);
        assert_eq!(second.attempts, 2);
        assert!(!queue.renew(&first, lease).await.unwrap());
        assert!(
            !queue
                .retry_after(&first, Duration::ZERO, "stale")
                .await
                .unwrap()
        );
        assert!(queue.renew(&second, lease + lease).await.unwrap());
        assert!(
            queue
                .retry_after(&second, Duration::ZERO, "temporary failure")
                .await
                .unwrap()
        );
        let third = queue.claim(1, lease).await.unwrap().pop().unwrap();
        assert_eq!(third.attempts, 3);
        assert!(!queue.acknowledge(&second).await.unwrap());
        assert!(queue.acknowledge(&third).await.unwrap());
        assert!(queue.claim(1, lease).await.unwrap().is_empty());
        assert_eq!(queue.capacity().await.unwrap().slots_used, 0);

        for id in ["released-before-dispatch", "expired-before-dispatch"] {
            assert!(
                billing
                    .admit_request(id, payer, ask, |_, _| Ok(None))
                    .await
                    .unwrap()
                    .is_ok()
            );
            assert_eq!(queue.capacity().await.unwrap().slots_used, 2);
            if id == "released-before-dispatch" {
                billing.release_request(id).await.unwrap();
                billing.release_request(id).await.unwrap();
            } else {
                sqlx::query("UPDATE billing_holds SET expires_at = 0 WHERE id = ?")
                    .bind(id)
                    .execute(&store.pool)
                    .await
                    .unwrap();
                assert_eq!(billing.recover_request_holds().await.unwrap(), 0);
            }
            assert_eq!(queue.capacity().await.unwrap().slots_used, 0);
        }
    }
}
