//! Independent log database delivery and idempotent application.

use std::collections::BTreeSet;
use std::time::Duration;

use sqlx::Connection;

use super::history_import::ImportedRecovery;
use super::hourly::{reverse_hourly_deltas, write_hourly_deltas};
use super::outbox::log_database_identity;
use super::routing::{remove_recovered_log_row, write_routed_log_rows};
use super::segments::Week;
use super::{
    ClaimedLogEvent, ClickHouseLogs, LogDestination, LogEventVersion, RequestLogOutbox,
    RequestLogRecord, RequestLogs,
};
use crate::StoreError;
use crate::query::Dialect;
use crate::repository::{with_db, write_tx};

#[derive(sqlx::FromRow)]
struct AppliedEvent {
    source_database_id: String,
    log_id: i64,
    event_version: i64,
    event_id: Option<String>,
    recovery_payload: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(super) struct DeliveryBinding {
    delivery_role: Option<String>,
    peer_database_id: Option<String>,
}

pub(super) const READ_BINDING: &str = "SELECT delivery_role, peer_database_id
    FROM request_log_delivery_identity WHERE singleton = 1";
pub(super) const TARGET_OCCUPIED: &str = "SELECT last_id <> 0
    OR EXISTS (SELECT 1 FROM request_logs)
    OR EXISTS (SELECT 1 FROM hourly_usage)
    OR EXISTS (SELECT 1 FROM request_log_applied_events)
    OR EXISTS (SELECT 1 FROM request_log_outbox)
    OR EXISTS (SELECT 1 FROM billing_holds)
    FROM request_log_layout WHERE singleton = 1";

pub(super) fn require_empty_target(occupied: bool) -> Result<(), StoreError> {
    if occupied {
        return Err(StoreError::Invalid(
            "a new request log delivery target must be empty".into(),
        ));
    }
    Ok(())
}

impl DeliveryBinding {
    pub(super) fn matches(&self, role: &str, peer: &str) -> Result<bool, StoreError> {
        match (
            self.delivery_role.as_deref(),
            self.peer_database_id.as_deref(),
        ) {
            (None, None) => Ok(false),
            (Some(actual_role), Some(actual_peer))
                if actual_role == role && actual_peer == peer =>
            {
                Ok(true)
            }
            _ => Err(StoreError::Invalid(
                "request log database is already bound to a different delivery pair".into(),
            )),
        }
    }
}

impl RequestLogs {
    pub(super) async fn delivery_database_id(&self) -> Result<String, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(log_database_identity!(Db, &mut *conn))
        })
    }

    pub(super) async fn delivery_binding(&self) -> Result<DeliveryBinding, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok(sqlx::query_as(READ_BINDING).fetch_one(&mut *conn).await?)
        })
    }

    /// Protects a dedicated delivery target from being opened as a business database.
    ///
    /// # Errors
    /// Fails if the database is a delivery target or its identity cannot be read.
    pub async fn check_business_database(&self) -> Result<(), StoreError> {
        if self.delivery_binding().await?.delivery_role.as_deref() == Some("target") {
            return Err(StoreError::Invalid(
                "a request log delivery target cannot serve as a business database".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn bind_delivery_peer(
        &self,
        role: &str,
        peer: &str,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let binding: DeliveryBinding = sqlx::QueryBuilder::<Db>::new(READ_BINDING)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_one(&mut *tx)
                .await?;
            if !binding.matches(role, peer)? {
                if role == "target" {
                    require_empty_target(
                        sqlx::query_scalar(TARGET_OCCUPIED)
                            .fetch_one(&mut *tx)
                            .await?,
                    )?;
                }
                sqlx::QueryBuilder::<Db>::new(
                    "UPDATE request_log_delivery_identity SET delivery_role = ",
                )
                .push_bind(role)
                .push(", peer_database_id = ")
                .push_bind(peer)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Applies one claimed event to a separate log database.
    /// Returns false when this version or a later version is already applied.
    ///
    /// # Errors
    /// Fails on an invalid event, a mismatched log identity, or a write failure.
    pub async fn apply_log_event(&self, event: &ClaimedLogEvent) -> Result<bool, StoreError> {
        let (version, mut row) = event.decode()?;
        let database_id = self.delivery_database_id().await?;
        if database_id == event.source_database_id {
            return Err(StoreError::Invalid(
                "request log delivery requires a separate database".into(),
            ));
        }
        let weekly = self.weekly_enabled().await?;
        if weekly {
            self.prepare_log_starts(BTreeSet::from([Week::start_at(row.created_at)?]))
                .await?;
        }

        let version_number = version as i64;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut binding = sqlx::QueryBuilder::<Db>::new(READ_BINDING);
            if !matches!(dialect, Dialect::Sqlite) {
                binding.push(" FOR SHARE");
            }
            let binding: DeliveryBinding = binding.build_query_as().fetch_one(&mut *tx).await?;
            binding.matches("target", &event.source_database_id)?;
            let history_enabled: Option<bool> = sqlx::query_scalar(
                "SELECT delivery_enabled AND verified FROM request_log_history_import WHERE singleton = 1",
            )
                .fetch_optional(&mut *tx)
                .await?;
            if history_enabled == Some(false) {
                return Err(super::history_import::imported_target_requires_cutover());
            }
            // The unique operation key also serializes simultaneous first writes.
            let mut initialize = sqlx::QueryBuilder::<Db>::new(
                "INSERT INTO request_log_applied_events
                    (operation_id, source_database_id, log_id, event_version) ",
            );
            initialize.push_values([()], |mut values, ()| {
                values
                    .push_bind(&event.operation_id)
                    .push_bind(&event.source_database_id)
                    .push_bind(row.id)
                    .push_bind(0_i64);
            });
            if matches!(dialect, Dialect::Mysql) {
                initialize.push(" ON DUPLICATE KEY UPDATE operation_id = request_log_applied_events.operation_id");
            } else {
                initialize.push(" ON CONFLICT (operation_id) DO NOTHING");
            }
            initialize.build().execute(&mut *tx).await?;

            let mut current = sqlx::QueryBuilder::<Db>::new(
                "SELECT source_database_id, log_id, event_version, event_id, recovery_payload
                 FROM request_log_applied_events WHERE operation_id = ",
            );
            let applied: AppliedEvent = current
                .push_bind(&event.operation_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    StoreError::Invalid("request log ID belongs to another operation".into())
                })?;
            if applied.source_database_id != event.source_database_id || applied.log_id != row.id {
                return Err(StoreError::Invalid(format!(
                    "request log identity differs for operation {}",
                    event.operation_id
                )));
            }
            if applied.event_version == version_number
                && applied.event_id.as_deref() != Some(&event.event_id)
            {
                return Err(StoreError::Invalid(format!(
                    "request log event conflicts with the applied version for {}",
                    event.operation_id
                )));
            }
            if applied.event_version >= version_number {
                tx.commit().await?;
                return Ok(false);
            }
            if let Some(payload) = applied.recovery_payload {
                let previous: RequestLogRecord =
                    serde_json::from_str(&payload).map_err(|error| {
                        StoreError::Invalid(format!(
                            "invalid saved request log recovery payload: {error}"
                        ))
                    })?;
                let hour = previous.created_at.div_euclid(3_600_000) * 3600;
                let removed =
                    remove_recovered_log_row!(Db, &mut *tx, dialect, &event.operation_id, hour);
                if removed.is_some_and(|id| id != row.id) {
                    return Err(StoreError::Invalid(
                        "replaced request log has an unexpected ID".into(),
                    ));
                }
                // History can outlive the retained raw row.
                reverse_hourly_deltas!(Db, &mut *tx, &previous);
            } else if history_enabled == Some(true) && applied.event_version == 0 {
                let recovery: Option<ImportedRecovery> = sqlx::QueryBuilder::<Db>::new(
                    "SELECT operation_id, hour, model, user_id, log_id
                     FROM request_log_imported_recoveries WHERE operation_id = ",
                )
                .push_bind(&event.operation_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(recovery) = recovery {
                    if version != LogEventVersion::Settled {
                        return Err(StoreError::Invalid(
                            "an imported recovery must be replaced by a final settlement".into(),
                        ));
                    }
                    let removed = remove_recovered_log_row!(
                        Db,
                        &mut *tx,
                        dialect,
                        &recovery.operation_id,
                        recovery.hour
                    );
                    if removed.is_some() && removed != recovery.log_id {
                        return Err(StoreError::Invalid(
                            "imported request log has an unexpected ID".into(),
                        ));
                    }
                    if super::reverse_local_placeholder!(
                        Db,
                        &mut *tx,
                        recovery.hour,
                        &recovery.model,
                        recovery.user_id
                    ) != 1
                    {
                        return Err(StoreError::Invalid(
                            "missing hourly rollup for imported request log".into(),
                        ));
                    }
                    sqlx::QueryBuilder::<Db>::new(
                        "DELETE FROM request_log_imported_recoveries WHERE operation_id = ",
                    )
                    .push_bind(&event.operation_id)
                    .build()
                    .execute(&mut *tx)
                    .await?;
                    // The receipt keeps the producer's ID for replay checks.
                    // The visible row retains the imported ID after source pruning.
                    row.id = recovery.log_id.unwrap_or(row.id);
                }
            }

            let rows = std::slice::from_ref(&row);
            write_routed_log_rows!(
                Db,
                &mut *tx,
                dialect,
                rows,
                Some((event.operation_id.as_str(), Some(row.id))),
                Some(row.id),
                weekly
            );
            write_hourly_deltas!(Db, &mut *tx, dialect, rows);
            let recovery =
                (version == LogEventVersion::Recovered).then_some(event.payload.as_str());
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_applied_events SET event_version = ")
                .push_bind(version_number)
                .push(", event_id = ")
                .push_bind(&event.event_id)
                .push(", recovery_payload = ")
                .push_bind(recovery)
                .push(" WHERE operation_id = ")
                .push_bind(&event.operation_id)
                .build()
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(true)
        })
    }
}

/// Results of one claimed batch.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LogDeliveryBatch {
    pub acknowledged: usize,
    pub retried: usize,
    pub lease_lost: usize,
}

/// Events emitted while a worker makes progress, even if a later source operation fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogDeliveryObservation {
    TargetApplied,
    TargetFailed,
    Acknowledged,
    RetryScheduled,
    LeaseLost,
}

/// Moves events from the business outbox to an independent log database.
#[derive(Debug, Clone)]
pub struct RequestLogDeliveryWorker {
    source: RequestLogOutbox,
    target: LogDestination,
}

impl RequestLogDeliveryWorker {
    /// Validates and persists the source/target pairing before claiming any events.
    /// A newly bound target must be an empty, dedicated weekly log database.
    ///
    /// # Errors
    /// Fails for an invalid topology, inactive weekly storage or an unavailable database.
    pub async fn connect(source: &RequestLogs, target: RequestLogs) -> Result<Self, StoreError> {
        with_db!(&target.pool, |_Db, conn, _dialect| {
            let importing: bool =
                sqlx::query_scalar(super::history_import::HISTORY_BLOCKS_DELIVERY)
                    .fetch_one(&mut *conn)
                    .await?;
            if importing {
                return Err(super::history_import::imported_target_requires_cutover());
            }
        });
        let source_id = source.delivery_database_id().await?;
        let target_id = target.delivery_database_id().await?;
        if source_id == target_id {
            return Err(StoreError::Invalid(
                "request log delivery requires a separate database".into(),
            ));
        }
        source
            .delivery_binding()
            .await?
            .matches("source", &target_id)?;
        if !target
            .delivery_binding()
            .await?
            .matches("target", &source_id)?
        {
            with_db!(&target.pool, |_Db, conn, _dialect| {
                require_empty_target(
                    sqlx::query_scalar(TARGET_OCCUPIED)
                        .fetch_one(&mut *conn)
                        .await?,
                )
            })?;
        }
        // The same order lets competing or reversed workers agree which database
        // will arbitrate the pairing first. Each binding survives a process restart.
        if source_id < target_id {
            Box::pin(source.bind_delivery_peer("source", &target_id)).await?;
            Box::pin(target.bind_delivery_peer("target", &source_id)).await?;
        } else {
            Box::pin(target.bind_delivery_peer("target", &source_id)).await?;
            Box::pin(source.bind_delivery_peer("source", &target_id)).await?;
        }
        Ok(Self::new(source.outbox(), target))
    }

    /// Validates the configured operational target before claiming any events.
    ///
    /// # Errors
    /// Fails when the topology is invalid or the destination is unavailable.
    pub async fn connect_destination(
        source: &RequestLogs,
        target: LogDestination,
    ) -> Result<Self, StoreError> {
        match target {
            LogDestination::Sql(target) => Box::pin(Self::connect(source, target)).await,
            LogDestination::ClickHouse(target) => {
                source.check_clickhouse_destination(&target).await?;
                Ok(Self {
                    source: source.outbox(),
                    target: LogDestination::ClickHouse(target),
                })
            }
        }
    }

    /// Larger ClickHouse blocks amortize part creation across deliveries.
    #[must_use]
    pub fn batch_size(&self) -> u32 {
        match self.target {
            LogDestination::Sql(_) => 64,
            LogDestination::ClickHouse(_) => 500,
        }
    }

    #[must_use]
    pub fn new(source: RequestLogOutbox, target: RequestLogs) -> Self {
        Self {
            source,
            target: LogDestination::Sql(target),
        }
    }

    /// Claims a bounded batch and acknowledges each event after the target commits.
    /// A target failure reschedules that event with backoff.
    ///
    /// # Errors
    /// Fails if the business outbox cannot be claimed or updated.
    pub async fn deliver_batch(
        &self,
        limit: u32,
        lease: Duration,
    ) -> Result<LogDeliveryBatch, StoreError> {
        Box::pin(self.deliver_batch_observed(limit, lease, |_| {})).await
    }

    /// Delivers a batch and reports each completed delivery step as it happens.
    ///
    /// # Errors
    /// Fails if the business outbox cannot be claimed or updated.
    pub async fn deliver_batch_observed(
        &self,
        limit: u32,
        lease: Duration,
        mut observe: impl FnMut(LogDeliveryObservation) + Send,
    ) -> Result<LogDeliveryBatch, StoreError> {
        let events = self.source.claim(limit, lease).await?;
        let mut batch = LogDeliveryBatch::default();
        let timeout = (lease / 2).min(Duration::from_secs(30));
        match &self.target {
            LogDestination::Sql(target) => {
                for event in events {
                    if !self
                        .renew_event(&event, lease, &mut batch, &mut observe)
                        .await?
                    {
                        continue;
                    }
                    let result =
                        tokio::time::timeout(timeout, Box::pin(target.apply_log_event(&event)))
                            .await;
                    let failure = delivery_failure(result);
                    self.finish_event(&event, failure.as_deref(), &mut batch, &mut observe)
                        .await?;
                }
            }
            LogDestination::ClickHouse(target) => {
                let mut valid = Vec::with_capacity(events.len());
                let mut rows = Vec::with_capacity(events.len());
                for event in events {
                    match ClickHouseLogs::decode_event(&event) {
                        Ok(row) => {
                            rows.push(row);
                            valid.push(event);
                        }
                        Err(error) => {
                            self.finish_event(
                                &event,
                                Some(&error.to_string()),
                                &mut batch,
                                &mut observe,
                            )
                            .await?;
                        }
                    }
                }
                if !rows.is_empty() {
                    // The claim already covers this one bounded HTTP insert. A
                    // lease lost during the insert can replay the same versions.
                    let result = tokio::time::timeout(timeout, target.insert_events(&rows)).await;
                    if let Some(failure) = delivery_failure(result) {
                        for event in valid {
                            self.finish_event(&event, Some(&failure), &mut batch, &mut observe)
                                .await?;
                        }
                    } else {
                        for _ in &valid {
                            observe(LogDeliveryObservation::TargetApplied);
                        }
                        let acknowledged = self.source.acknowledge_claim(&valid).await?;
                        batch.acknowledged += acknowledged;
                        batch.lease_lost += valid.len() - acknowledged;
                        for index in 0..valid.len() {
                            observe(if index < acknowledged {
                                LogDeliveryObservation::Acknowledged
                            } else {
                                LogDeliveryObservation::LeaseLost
                            });
                        }
                    }
                }
            }
        }
        Ok(batch)
    }

    async fn renew_event(
        &self,
        event: &ClaimedLogEvent,
        lease: Duration,
        batch: &mut LogDeliveryBatch,
        observe: &mut (impl FnMut(LogDeliveryObservation) + Send),
    ) -> Result<bool, StoreError> {
        if self.source.renew(event, lease).await? {
            return Ok(true);
        }
        batch.lease_lost += 1;
        observe(LogDeliveryObservation::LeaseLost);
        Ok(false)
    }

    async fn finish_event(
        &self,
        event: &ClaimedLogEvent,
        failure: Option<&str>,
        batch: &mut LogDeliveryBatch,
        observe: &mut (impl FnMut(LogDeliveryObservation) + Send),
    ) -> Result<(), StoreError> {
        use LogDeliveryObservation::{
            Acknowledged, LeaseLost, RetryScheduled, TargetApplied, TargetFailed,
        };
        if let Some(reason) = failure {
            observe(TargetFailed);
            if self
                .source
                .retry_after(event, retry_delay(event.attempts), reason)
                .await?
            {
                batch.retried += 1;
                observe(RetryScheduled);
                return Ok(());
            }
        } else {
            observe(TargetApplied);
            if self.source.acknowledge(event).await? {
                batch.acknowledged += 1;
                observe(Acknowledged);
                return Ok(());
            }
        }
        batch.lease_lost += 1;
        observe(LeaseLost);
        Ok(())
    }
}

fn delivery_failure<T>(
    result: Result<Result<T, StoreError>, tokio::time::error::Elapsed>,
) -> Option<String> {
    match result {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(error.to_string()),
        Err(_) => Some("request log delivery target timed out".into()),
    }
}

fn retry_delay(attempts: i64) -> Duration {
    let exponent = u32::try_from(attempts.clamp(1, 9) - 1).unwrap_or_default();
    Duration::from_secs((2_u64 << exponent).min(300))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_logs::tests::row;
    use crate::{LogQuery, Outcome, RelayBilling, Role, SecretKey, Settlement, Store};
    use fastllm_core::{ledger::Ask, reservation::Payer};

    const LEASE: Duration = Duration::from_secs(60);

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
    async fn delivery_pair_rejects_aliases_wrong_peers_and_preexisting_logs() {
        let source = active_store().await.request_logs();
        let target = active_store().await.request_logs();
        let other = active_store().await.request_logs();
        other.insert(&[row(1, None, "local")]).await.unwrap();

        assert!(
            RequestLogDeliveryWorker::connect(&source, source.clone())
                .await
                .is_err()
        );
        assert!(
            RequestLogDeliveryWorker::connect(&source, other.clone())
                .await
                .is_err()
        );
        assert!(
            source
                .delivery_binding()
                .await
                .unwrap()
                .delivery_role
                .is_none()
        );

        let (first, second) = tokio::join!(
            RequestLogDeliveryWorker::connect(&source, target.clone()),
            RequestLogDeliveryWorker::connect(&source, target.clone()),
        );
        assert!(first.is_ok() && second.is_ok());
        assert!(source.check_business_database().await.is_ok());
        assert!(target.check_business_database().await.is_err());
        assert!(
            RequestLogDeliveryWorker::connect(&other, target.clone())
                .await
                .is_err()
        );
        assert!(
            RequestLogDeliveryWorker::connect(&target, source.clone())
                .await
                .is_err()
        );
        assert!(
            RequestLogDeliveryWorker::connect(&source, active_store().await.request_logs())
                .await
                .is_err()
        );
    }

    async fn recover(
        store: &Store,
        billing: &RelayBilling,
        operation: &str,
        user: i64,
    ) -> RequestLogRecord {
        let ask = Ask {
            model: operation,
            speed_tier: Default::default(),
            tools: Default::default(),
            body_bytes: 0,
            max_output: None,
            groups: &[],
        };
        let payer = Payer {
            user,
            org: None,
            member: None,
            api_key: None,
            project: None,
        };
        assert!(
            billing
                .admit_request(operation, payer, ask, |_, _| Ok(Some(10)))
                .await
                .unwrap()
                .is_ok()
        );
        let interrupted = RequestLogRecord {
            user_id: Some(user),
            status: 499,
            outcome: Outcome::GatewayError,
            cost: None,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            ..row(1, None, operation)
        };
        assert!(
            billing
                .note_upstream_attempt(operation, None, &interrupted)
                .await
                .unwrap()
        );
        sqlx::query("UPDATE billing_holds SET expires_at = 0 WHERE id = ?")
            .bind(operation)
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(billing.recover_request_holds().await.unwrap(), 1);
        interrupted
    }

    fn charge(operation: &str, user: i64) -> Settlement {
        Settlement {
            id: operation.into(),
            by_account: [(user, 10)].into(),
            by_api_key: Default::default(),
            by_member: Default::default(),
            by_project: Default::default(),
            at: fastllm_core::clock::unix_secs(),
            tz: fastllm_core::ledger::utc(),
        }
    }

    #[tokio::test]
    async fn imported_recovery_settles_once_with_the_original_visible_id_when_full() {
        check_imported_recovery(true).await;
        check_imported_recovery(false).await;
    }

    async fn check_imported_recovery(weekly: bool) {
        let source = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let target = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let source_logs = source.request_logs();
        let target_logs = target.request_logs();
        if weekly {
            source_logs.activate_weekly_segments().await.unwrap();
            target_logs.activate_weekly_segments().await.unwrap();
        }
        let local = source.relay_billing();
        let user = source
            .billing()
            .create_user("history", Role::User)
            .await
            .unwrap();
        source.billing().adjust_balance(user, 100).await.unwrap();
        let retained = recover(&source, &local, "imported-retained", user).await;
        let expired = recover(&source, &local, "imported-expired", user).await;
        let table = if weekly {
            Week::containing(retained.created_at).unwrap().table_name
        } else {
            "request_logs".into()
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {} WHERE operation_id = 'imported-expired'",
            table,
        )))
        .execute(&source.pool)
        .await
        .unwrap();
        let old_id = source_logs
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap()[0]
            .id;
        let staged = source_logs.copy_history_to(&target_logs).await.unwrap();
        assert_eq!(
            (
                staged.detail_rows,
                staged.hourly_buckets,
                staged.recovery_records
            ),
            (1, 2, 2)
        );
        assert_eq!(
            source_logs.copy_history_to(&target_logs).await.unwrap(),
            staged
        );

        source_logs.cut_over_history_to(&target_logs).await.unwrap();
        let queue = source_logs.outbox();
        queue.set_capacity(2).await.unwrap();
        let outbox = source.relay_billing().with_log_outbox();
        let ask = Ask {
            model: "fills-capacity",
            speed_tier: Default::default(),
            tools: Default::default(),
            body_bytes: 0,
            max_output: None,
            groups: &[],
        };
        let payer = Payer {
            user,
            org: None,
            member: None,
            api_key: None,
            project: None,
        };
        assert!(
            outbox
                .admit_request("fills-capacity", payer, ask, |_, _| Ok(None))
                .await
                .unwrap()
                .is_ok()
        );

        // Source cleanup can remove the retained placeholder before the event
        // is produced. The imported target still knows its original ID.
        assert_eq!(source_logs.prune(2, 10).await.unwrap(), 1);
        sqlx::query("UPDATE relay_reconciliation SET recovered_at = 0")
            .execute(&source.pool)
            .await
            .unwrap();
        outbox.prune_idempotency().await.unwrap();
        let now = fastllm_core::clock::unix_millis();
        for record in [retained, expired] {
            let operation = record.model.clone();
            let final_log = RequestLogRecord {
                created_at: now,
                cost: Some(10),
                status: 200,
                outcome: Outcome::Complete,
                ..record
            };
            outbox
                .settle_request(&charge(&operation, user), &final_log)
                .await
                .unwrap();
            outbox
                .settle_request(&charge(&operation, user), &final_log)
                .await
                .unwrap();
        }
        assert_eq!(queue.capacity().await.unwrap().slots_used, 4);
        assert_eq!(source.billing().user(user).await.unwrap().balance, 80);
        let claimed = queue.claim(10, LEASE).await.unwrap();
        for event in &claimed {
            assert!(target_logs.apply_log_event(event).await.unwrap());
            assert!(!target_logs.apply_log_event(event).await.unwrap());
            assert!(queue.acknowledge(event).await.unwrap());
        }
        assert_eq!(claimed.len(), 2);
        assert_eq!(queue.capacity().await.unwrap().slots_used, 2);
        let logs = target_logs
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(
            logs.iter()
                .find(|r| r.model == "imported-retained")
                .unwrap()
                .id,
            old_id
        );
        let totals: (i64, i64, i64) =
            sqlx::query_as("SELECT SUM(requests), SUM(failed), SUM(cost) FROM hourly_usage")
                .fetch_one(&target.pool)
                .await
                .unwrap();
        assert_eq!(totals, (2, 0, 20));
        let handoffs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM request_log_imported_recoveries")
                .fetch_one(&target.pool)
                .await
                .unwrap();
        assert_eq!(handoffs, 0);
    }

    #[tokio::test]
    async fn delivery_replaces_expired_recovery_and_handles_replays_and_reordering() {
        let source = active_store().await;
        let target = active_store().await;
        let billing = source.relay_billing().with_log_outbox();
        let user = source
            .billing()
            .create_user("delivery", Role::User)
            .await
            .unwrap();
        source.billing().adjust_balance(user, 100).await.unwrap();
        let old = recover(&source, &billing, "replace", user).await;
        let queue = source.request_logs().outbox();
        let target_logs = target.request_logs();
        RequestLogDeliveryWorker::connect(&source.request_logs(), target_logs.clone())
            .await
            .unwrap();
        let recovery = queue.claim(1, LEASE).await.unwrap().pop().unwrap();
        let (_, original) = recovery.decode().unwrap();
        assert!(
            source
                .request_logs()
                .apply_log_event(&recovery)
                .await
                .unwrap_err()
                .to_string()
                .contains("separate database")
        );
        assert!(target_logs.apply_log_event(&recovery).await.unwrap());
        assert!(!target_logs.apply_log_event(&recovery).await.unwrap());
        assert!(queue.acknowledge(&recovery).await.unwrap());
        target.prune_retained_logs(100).await.unwrap();
        assert_eq!(target_logs.drop_retired_segments().await.unwrap(), 1);

        let settled = RequestLogRecord {
            created_at: fastllm_core::clock::unix_millis(),
            status: 200,
            outcome: Outcome::Complete,
            cost: Some(10),
            ..old
        };
        billing
            .settle_request(&charge("replace", user), &settled)
            .await
            .unwrap();
        let missed_ack = queue.claim(1, LEASE).await.unwrap().pop().unwrap();
        assert!(target_logs.apply_log_event(&missed_ack).await.unwrap());
        // Simulate a crash between the target commit and the source acknowledgement.
        sqlx::query("UPDATE request_log_outbox SET available_at = 0")
            .execute(&source.pool)
            .await
            .unwrap();
        let worker = RequestLogDeliveryWorker::connect(&source.request_logs(), target_logs.clone())
            .await
            .unwrap();
        let batch = worker.deliver_batch(1, LEASE).await.unwrap();
        assert_eq!(batch.acknowledged, 1);
        assert_eq!(batch.retried, 0);
        assert!(!target_logs.apply_log_event(&recovery).await.unwrap());
        let rows = target_logs
            .list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            rows,
            [RequestLogRecord {
                id: original.id,
                ..settled
            }]
        );
        let totals: (i64, i64, i64) =
            sqlx::query_as("SELECT SUM(requests), SUM(failed), SUM(cost) FROM hourly_usage")
                .fetch_one(&target.pool)
                .await
                .unwrap();
        assert_eq!(totals, (1, 0, 10));

        let second = recover(&source, &billing, "out-of-order", user).await;
        let final_row = RequestLogRecord {
            created_at: fastllm_core::clock::unix_millis(),
            status: 200,
            outcome: Outcome::Complete,
            cost: Some(10),
            ..second
        };
        billing
            .settle_request(&charge("out-of-order", user), &final_row)
            .await
            .unwrap();
        let mut events = queue.claim(10, LEASE).await.unwrap();
        events.sort_by_key(|event| event.decode().unwrap().0 as i64);
        let final_event = events.pop().unwrap();
        assert!(target_logs.apply_log_event(&final_event).await.unwrap());
        assert!(
            !target_logs
                .apply_log_event(&events.pop().unwrap())
                .await
                .unwrap()
        );
        let requests: i64 = sqlx::query_scalar("SELECT SUM(requests) FROM hourly_usage")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(requests, 2);
        let invoice_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_spend_hourly")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(invoice_rows, 0);
    }

    #[tokio::test]
    #[ignore = "requires a disposable ClickHouse database (FASTLLM_TEST_CLICKHOUSE_URL)"]
    async fn clickhouse_cutover_delivery_and_operational_queries() {
        let url = std::env::var("FASTLLM_TEST_CLICKHOUSE_URL").unwrap();
        let base = ClickHouseLogs::open(&url).unwrap();
        let (single, weekly) = tokio::join!(base.test_database(), base.test_database());
        let single_source = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        tokio::join!(
            check_clickhouse_delivery(single_source, &single),
            check_clickhouse_delivery(active_store().await, &weekly),
        );
        tokio::join!(single.drop_test_database(), weekly.drop_test_database());
    }

    #[allow(clippy::too_many_lines)]
    async fn check_clickhouse_delivery(source: Store, clickhouse: &ClickHouseLogs) {
        use super::super::clickhouse::TABLE;
        use crate::{Origin, UsageSubject};
        let logs = source.request_logs();
        let user = source
            .billing()
            .create_user("ClickHouse Account", Role::User)
            .await
            .unwrap();
        source.billing().adjust_balance(user, 100).await.unwrap();
        let now = fastllm_core::clock::unix_millis();
        let historical = RequestLogRecord {
            user_id: Some(user),
            cost: None,
            ..row(now - 1000, Some(7), "history")
        };
        logs.insert(std::slice::from_ref(&historical))
            .await
            .unwrap();
        let history_id = logs.list(&LogQuery::default()).await.unwrap()[0].id;
        let target = LogDestination::ClickHouse(clickhouse.clone());
        assert!(LogDestination::check(&logs, Some(&target)).await.is_err());
        assert_eq!(
            logs.copy_history_to_clickhouse(clickhouse).await.unwrap(),
            1
        );
        assert_eq!(
            logs.copy_history_to_clickhouse(clickhouse).await.unwrap(),
            1
        );
        logs.cut_over_to_clickhouse(clickhouse).await.unwrap();
        logs.cut_over_to_clickhouse(clickhouse).await.unwrap();
        assert!(LogDestination::check(&logs, None).await.is_err());
        assert!(
            LogDestination::check(&active_store().await.request_logs(), Some(&target))
                .await
                .is_err()
        );
        clickhouse.sync_retention(30).await.unwrap();
        clickhouse.sync_retention(30).await.unwrap();

        clickhouse
            .execute(&format!("SYSTEM STOP MERGES {TABLE}"), None)
            .await
            .unwrap();
        let operation = format!("request-{}", uuid::Uuid::now_v7());
        let billing = source.relay_billing().with_log_outbox();
        let old = recover(&source, &billing, &operation, user).await;
        let queue = logs.outbox();
        let recovery = queue.claim(1, LEASE).await.unwrap().pop().unwrap();
        let (recovered, _, _) = ClickHouseLogs::decode_event(&recovery).unwrap();
        assert!(queue.acknowledge(&recovery).await.unwrap());
        let settled = RequestLogRecord {
            api_key_id: Some(7),
            created_at: now,
            status: 200,
            outcome: Outcome::Complete,
            first_byte_ms: Some(15),
            input_tokens: 19,
            cost: Some(10),
            request_id: Some(r"quote'\雪".into()),
            ..old
        };
        billing
            .settle_request(&charge(&operation, user), &settled)
            .await
            .unwrap();

        let worker = RequestLogDeliveryWorker::connect_destination(&logs, target.clone())
            .await
            .unwrap();
        // A failed ClickHouse write leaves the business outbox event available for retry.
        clickhouse
            .execute(&format!("RENAME TABLE {TABLE} TO failed_delivery"), None)
            .await
            .unwrap();
        let blocked = worker.deliver_batch(10, LEASE).await.unwrap();
        assert_eq!((blocked.acknowledged, blocked.retried), (0, 1));
        assert_eq!(queue.failed_events(None, 10).await.unwrap().len(), 1);
        clickhouse
            .execute(&format!("RENAME TABLE failed_delivery TO {TABLE}"), None)
            .await
            .unwrap();
        sqlx::query("UPDATE request_log_outbox SET available_at = 0")
            .execute(&source.pool)
            .await
            .unwrap();

        // A target commit followed by a lost acknowledgement can be replayed.
        let missed = queue.claim(1, LEASE).await.unwrap().pop().unwrap();
        clickhouse
            .insert_events(&[ClickHouseLogs::decode_event(&missed).unwrap()])
            .await
            .unwrap();
        sqlx::query("UPDATE request_log_outbox SET available_at = 0")
            .execute(&source.pool)
            .await
            .unwrap();
        assert_eq!(
            worker.deliver_batch(10, LEASE).await.unwrap().acknowledged,
            1
        );
        // Recovery arrives last and has a different created_at, model and status.
        let mut older = ClickHouseLogs::decode_event(&recovery).unwrap();
        older.0.model = "old-recovery".into();
        clickhouse.insert_events(&[older]).await.unwrap();
        target
            .insert_diagnostics(
                &logs,
                &[RequestLogRecord {
                    origin: Origin::Probe,
                    created_at: now,
                    cost: None,
                    ..row(now, None, "probe")
                }],
            )
            .await
            .unwrap();

        let first = target
            .list(&LogQuery {
                limit: 2,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(first[0].origin, Origin::Probe);
        assert_eq!(
            first[1],
            RequestLogRecord {
                id: recovered.id,
                ..settled.clone()
            }
        );
        let page = target
            .list(&LogQuery {
                before_id: Some(recovered.id),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            page,
            [RequestLogRecord {
                id: history_id,
                ..historical
            }]
        );
        let scoped = LogQuery {
            account_id: vec![user],
            model: vec![settled.model.clone()],
            status: vec![200],
            request_id: settled.request_id.clone(),
            since_ms: Some(now),
            failed: Some(false),
            ..Default::default()
        };
        assert_eq!(target.list(&scoped).await.unwrap().len(), 1);
        assert!(
            target
                .list(&LogQuery {
                    model: vec!["old-recovery".into()],
                    failed: Some(true),
                    ..Default::default()
                })
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            target
                .facets(&scoped)
                .await
                .unwrap()
                .iter()
                .map(|row| row.count)
                .sum::<i64>(),
            1
        );
        let accounts = target
            .accounts(&logs, None, None, Some("ClickHouse"), 0, 20)
            .await
            .unwrap();
        assert_eq!((accounts[0].id, accounts[0].requests), (user, 2));
        let aggregate = target.usage_by_api_key(0).await.unwrap();
        assert_eq!((aggregate[0].requests, aggregate[0].cost), (2, 10));
        let report = target
            .usage_report(UsageSubject::Account(user), 0, 28_800, 100)
            .await
            .unwrap();
        assert_eq!(
            (report.sampled, report.overall.first_byte_p50),
            (2, Some(15))
        );
        assert_eq!(target.usage_by_model(0, None).await.unwrap().len(), 3);
        assert_eq!(target.daily_usage(0, 0, Some(user)).await.unwrap().len(), 2);
        assert_eq!(target.usage_by_upstream(0).await.unwrap()[0].requests, 3);
        assert_eq!(target.usage_by_upstream_model(0).await.unwrap().len(), 3);
        let usage = target
            .usage_by_current_groups(0, [(1_i64, vec![8])].into())
            .await
            .unwrap();
        assert_eq!(usage[0].cost, 10);
        let expired = RequestLogRecord {
            created_at: now - 31 * 86_400_000,
            id: first[0].id + 1,
            ..row(now, None, "expired")
        };
        clickhouse
            .insert_history(std::slice::from_ref(&expired))
            .await
            .unwrap();
        assert!(
            target
                .list(&LogQuery {
                    model: vec!["expired".into()],
                    ..Default::default()
                })
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            clickhouse.historical_rows(&[expired.id]).await.unwrap(),
            [expired]
        );
        let business_cost: i64 = sqlx::query_scalar("SELECT sum(cost) FROM request_spend_hourly")
            .fetch_one(&source.pool)
            .await
            .unwrap();
        assert_eq!(business_cost, 10);
        clickhouse
            .execute(&format!("SYSTEM START MERGES {TABLE}"), None)
            .await
            .unwrap();
        clickhouse.sync_retention(0).await.unwrap();
    }

    #[tokio::test]
    async fn worker_retries_a_target_transaction_that_rolls_back() {
        let source = active_store().await;
        let target = active_store().await;
        let mut record = row(1, None, "target-failure");
        record.user_id = Some(17);
        source
            .relay_billing()
            .with_log_outbox()
            .settle_request(&charge("target-failure", 17), &record)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_delivery BEFORE UPDATE OF event_version ON request_log_applied_events
             BEGIN SELECT RAISE(ABORT, 'test target write failure'); END",
        ).execute(&target.pool).await.unwrap();
        let logs = target.request_logs();
        let worker = RequestLogDeliveryWorker::connect(&source.request_logs(), logs.clone())
            .await
            .unwrap();
        let mut observations = Vec::new();
        let batch = worker
            .deliver_batch_observed(10, LEASE, |event| observations.push(event))
            .await
            .unwrap();
        assert_eq!(
            observations,
            [
                LogDeliveryObservation::TargetFailed,
                LogDeliveryObservation::RetryScheduled
            ]
        );
        assert_eq!(
            batch,
            LogDeliveryBatch {
                retried: 1,
                ..Default::default()
            }
        );
        assert!(
            logs.list(&LogQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap()
            .is_empty()
        );
        let totals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hourly_usage")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(totals, 0);
        let deferred: bool = sqlx::query_scalar(
            "SELECT available_at >= created_at + 2 AND lease_token IS NULL
             FROM request_log_outbox",
        )
        .fetch_one(&source.pool)
        .await
        .unwrap();
        assert!(deferred);
        sqlx::query("DROP TRIGGER reject_delivery")
            .execute(&target.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE request_log_outbox SET available_at = 0")
            .execute(&source.pool)
            .await
            .unwrap();
        assert_eq!(
            worker.deliver_batch(10, LEASE).await.unwrap().acknowledged,
            1
        );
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
    }
}
