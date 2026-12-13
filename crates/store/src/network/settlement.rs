//! Atomic settlement writes on PostgreSQL and MySQL.

use fastllm_core::quota::{Period, add_to_period};
use sqlx::Connection;

use super::{NetworkPool, NetworkStore};
use crate::billing::recovery::{RemovedRecovery, remove_source_recovery};
use crate::query::Dialect;
use crate::request_logs::capacity::{
    SettlementCapacity, adjust_log_capacity, take_log_reservation,
};
use crate::request_logs::outbox::LogDelivery;
use crate::{LogEventVersion, RequestLogRecord, Settlement, StoreError};

macro_rules! apply_charges {
    ($db:ty, $tx:ident, $batch:ident, $dialect:expr, $request:expr) => {
        for (table, charges) in [
            ("users", &$batch.by_account),
            ("members", &$batch.by_member),
            ("api_keys", &$batch.by_api_key),
            ("projects", &$batch.by_project),
        ] {
            // Period counters are computed in Rust. Lock each row before
            // reading it and take locks in a consistent order within the table.
            let mut charges: Vec<_> = charges.iter().collect();
            charges.sort_unstable_by_key(|&(&id, _)| id);
            for (&id, &amount) in charges {
                let mut read = sqlx::QueryBuilder::<$db>::new(
                    "SELECT period, period_spent, period_start FROM ",
                );
                read.push(table)
                    .push(" WHERE id = ")
                    .push_bind(id)
                    .push(" FOR UPDATE");
                let Some((period, spent, start)) = read
                    .build_query_as::<(Option<String>, i64, i64)>()
                    .fetch_optional(&mut *$tx)
                    .await?
                else {
                    continue;
                };
                let (spent, start) = add_to_period(
                    period.as_deref().and_then(Period::from_name),
                    spent,
                    start,
                    amount,
                    $batch.at,
                    $batch.tz,
                );
                let mut write = sqlx::QueryBuilder::<$db>::new("UPDATE ");
                write.push(table).push(" SET ");
                if table == "users" {
                    let wallet = if $request {
                        crate::billing::usage_passes::charge_pass!(
                            $db, &mut *$tx, $dialect, &$batch.id, id, amount
                        )
                    } else {
                        amount
                    };
                    write
                        .push("balance = balance - ")
                        .push_bind(wallet)
                        .push(", ");
                }
                write
                    .push("spent = spent + ")
                    .push_bind(amount)
                    .push(", period_spent = ")
                    .push_bind(spent)
                    .push(", period_start = ")
                    .push_bind(start)
                    .push(" WHERE id = ")
                    .push_bind(id);
                write.build().execute(&mut *$tx).await?;
            }
        }
    };
}

macro_rules! release_request {
    ($db:ty, $tx:ident, $dialect:ident, $id:expr, $sql:literal) => {{
        let released = sqlx::query($sql).bind($id).execute(&mut *$tx).await?;
        if released.rows_affected() == 0 {
            remove_source_recovery!($db, &mut *$tx, $dialect, $id)
        } else {
            RemovedRecovery::default()
        }
    }};
}

impl NetworkStore {
    /// Applies each settlement id once and atomically writes its request
    /// log, updates hourly counters, and releases its billing hold.
    ///
    /// # Errors
    /// A database error rolls back the entire batch. A replay of a committed
    /// batch succeeds without reapplying its charges.
    pub async fn settle_requests(
        &self,
        requests: &[(&Settlement, &RequestLogRecord)],
    ) -> Result<(), StoreError> {
        self.settle_requests_for(requests, LogDelivery::Local).await
    }

    pub(crate) async fn settle_requests_for(
        &self,
        requests: &[(&Settlement, &RequestLogRecord)],
        delivery: LogDelivery,
    ) -> Result<(), StoreError> {
        let logs = self.request_logs();
        let first_id = match delivery {
            LogDelivery::Local => {
                logs.prepare_log_writes(requests.iter().map(|&(_, row)| row))
                    .await?
            }
            LogDelivery::Outbox => logs.reserve_delivery_ids(requests.len()).await?,
        };
        self.write_settlements(
            requests.iter().map(|&(batch, log)| (batch, Some(log))),
            first_id,
            delivery.event(LogEventVersion::Settled),
        )
        .await
    }

    pub(crate) async fn settle_charges(&self, batch: &Settlement) -> Result<(), StoreError> {
        if batch.by_account.is_empty()
            && batch.by_member.is_empty()
            && batch.by_api_key.is_empty()
            && batch.by_project.is_empty()
        {
            return Ok(());
        }
        self.write_settlements(std::iter::once((batch, None)), None, None)
            .await
    }

    async fn write_settlements<'a>(
        &self,
        entries: impl ExactSizeIterator<Item = (&'a Settlement, Option<&'a RequestLogRecord>)> + Send,
        first_id: Option<i64>,
        event: Option<LogEventVersion>,
    ) -> Result<(), StoreError> {
        if entries.len() == 0 {
            return Ok(());
        }
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                let mut capacity = SettlementCapacity::default();
                let dialect = Dialect::Postgres;
                for (offset, (batch, row)) in entries.enumerate() {
                    let inserted = sqlx::query(
                        "INSERT INTO settlements (id, applied_at)
                         VALUES ($1, floor(extract(epoch FROM clock_timestamp()))::bigint)
                         ON CONFLICT (id) DO NOTHING",
                    )
                    .bind(&batch.id)
                    .execute(&mut *tx)
                    .await?;
                    if inserted.rows_affected() == 0 {
                        continue;
                    }
                    apply_charges!(sqlx::Postgres, tx, batch, dialect, row.is_some());
                    if let Some(row) = row {
                        crate::billing::usage_passes::remove_pass_hold!(
                            sqlx::Postgres,
                            &mut *tx,
                            &batch.id
                        );
                        let recovery = release_request!(
                            sqlx::Postgres,
                            tx,
                            dialect,
                            &batch.id,
                            "DELETE FROM billing_holds WHERE id = $1"
                        );
                        super::logs::insert_postgres(
                            &mut tx,
                            std::slice::from_ref(row),
                            Some((&batch.id, recovery.log_id)),
                            crate::request_logs::routing::reserved_id(first_id, offset)?,
                            event,
                        )
                        .await?;
                        if event.is_some() {
                            capacity.settled(
                                take_log_reservation!(sqlx::Postgres, &mut *tx, &batch.id),
                                recovery.local,
                            );
                        }
                    }
                }
                adjust_log_capacity!(sqlx::Postgres, &mut *tx, capacity.regular, true);
                adjust_log_capacity!(sqlx::Postgres, &mut *tx, capacity.legacy, false);
                tx.commit().await?;
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                let mut capacity = SettlementCapacity::default();
                let dialect = Dialect::Mysql;
                for (offset, (batch, row)) in entries.enumerate() {
                    let inserted = sqlx::query(
                        "INSERT INTO settlements (id, applied_at) VALUES (?, UNIX_TIMESTAMP())",
                    )
                    .bind(&batch.id)
                    .execute(&mut *tx)
                    .await;
                    match inserted {
                        Err(sqlx::Error::Database(ref err)) if err.is_unique_violation() => {
                            continue;
                        }
                        other => {
                            other?;
                        }
                    }
                    apply_charges!(sqlx::MySql, tx, batch, dialect, row.is_some());
                    if let Some(row) = row {
                        crate::billing::usage_passes::remove_pass_hold!(
                            sqlx::MySql,
                            &mut *tx,
                            &batch.id
                        );
                        let recovery = release_request!(
                            sqlx::MySql,
                            tx,
                            dialect,
                            &batch.id,
                            "DELETE FROM billing_holds WHERE id = ?"
                        );
                        super::logs::insert_mysql(
                            &mut tx,
                            std::slice::from_ref(row),
                            Some((&batch.id, recovery.log_id)),
                            crate::request_logs::routing::reserved_id(first_id, offset)?,
                            event,
                        )
                        .await?;
                        if event.is_some() {
                            capacity.settled(
                                take_log_reservation!(sqlx::MySql, &mut *tx, &batch.id),
                                recovery.local,
                            );
                        }
                    }
                }
                adjust_log_capacity!(sqlx::MySql, &mut *tx, capacity.regular, true);
                adjust_log_capacity!(sqlx::MySql, &mut *tx, capacity.legacy, false);
                tx.commit().await?;
            }
        }
        Ok(())
    }
}

impl NetworkStore {
    pub(crate) async fn prune_settlements(&self) -> Result<(), StoreError> {
        self.prune_billing_rows(
            crate::billing::SETTLEMENTS_KEPT,
            "WITH expired AS MATERIALIZED (
                SELECT id FROM settlements WHERE applied_at < floor(extract(epoch FROM statement_timestamp()))::bigint - $1
                ORDER BY applied_at, id LIMIT $2 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM settlements s USING expired WHERE s.id = expired.id",
            "DELETE FROM settlements WHERE applied_at < UNIX_TIMESTAMP() - ? ORDER BY applied_at, id LIMIT ?",
        )
        .await
    }

    pub(crate) async fn prune_idempotency_for(
        &self,
        delivery: LogDelivery,
    ) -> Result<(), StoreError> {
        self.prune_billing_rows(
            0,
            "WITH expired AS MATERIALIZED (
                SELECT api_key_id, key_hash FROM relay_idempotency WHERE expires_at <= floor(extract(epoch FROM statement_timestamp()))::bigint - $1
                ORDER BY expires_at, api_key_id, key_hash LIMIT $2 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM relay_idempotency r USING expired
             WHERE r.api_key_id = expired.api_key_id AND r.key_hash = expired.key_hash",
            "DELETE FROM relay_idempotency WHERE expires_at <= UNIX_TIMESTAMP() - ?
             ORDER BY expires_at, api_key_id, key_hash LIMIT ?",
        )
        .await?;
        if matches!(delivery, LogDelivery::Outbox) {
            return Ok(());
        }
        self.prune_billing_rows(
            crate::billing::SETTLEMENTS_KEPT,
            "WITH expired AS MATERIALIZED (
                SELECT operation_id FROM relay_reconciliation
                WHERE outbox_log_id IS NULL AND recovered_at < floor(extract(epoch FROM statement_timestamp()))::bigint - $1
                ORDER BY recovered_at, operation_id LIMIT $2 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM relay_reconciliation r USING expired WHERE r.operation_id = expired.operation_id",
            "DELETE FROM relay_reconciliation
             WHERE outbox_log_id IS NULL AND recovered_at < UNIX_TIMESTAMP() - ?
             ORDER BY recovered_at, operation_id LIMIT ?",
        ).await
    }

    async fn prune_billing_rows(
        &self,
        age_seconds: i64,
        postgres: &'static str,
        mysql: &'static str,
    ) -> Result<(), StoreError> {
        const BATCH: u32 = 1000;
        loop {
            let deleted = match &self.pool {
                NetworkPool::Postgres(pool) => {
                    let mut conn = self.monitor.acquire(pool).await?;
                    sqlx::query(postgres)
                        .bind(age_seconds)
                        .bind(i64::from(BATCH))
                        .execute(&mut *conn)
                        .await?
                        .rows_affected()
                }
                NetworkPool::Mysql(pool) => {
                    let mut conn = self.monitor.acquire(pool).await?;
                    sqlx::query(mysql)
                        .bind(age_seconds)
                        .bind(i64::from(BATCH))
                        .execute(&mut *conn)
                        .await?
                        .rows_affected()
                }
            };
            if deleted < u64::from(BATCH) {
                return Ok(());
            }
        }
    }
}
