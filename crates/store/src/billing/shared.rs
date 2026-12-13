use sqlx::Connection;

use fastllm_core::{
    ledger::{Ask, Refusal},
    reservation::Payer,
};

use crate::query::Dialect;
use crate::request_logs::capacity::{
    SettlementCapacity, abandon_billing_hold, adjust_log_capacity, reserve_log_capacity,
    take_log_reservation,
};
use crate::request_logs::outbox::LogDelivery;
use crate::{LogEventVersion, RequestLogRecord, RequestLogs};

use super::recovery::{ExpiredHold, RemovedRecovery, recover_holds, remove_source_recovery};
use super::{
    Billing, BillingSnapshot, HOLD_SECS, IDEMPOTENCY_SECS, SETTLEMENTS_KEPT, Settlement,
    StoreError, dispatch_record,
};

impl Billing {
    /// Checks for an already dispatched client operation without claiming it.
    ///
    /// # Errors
    /// Returns a store error if the operation cannot be read.
    pub async fn was_dispatched(&self, api_key_id: i64, hash: &str) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM relay_idempotency
             WHERE api_key_id = ? AND key_hash = ? AND expires_at > unixepoch())",
        )
        .bind(api_key_id)
        .bind(hash)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Checks a request and registers any in-flight amount while holding
    /// the database's write lock. The returned pricing snapshot stays with
    /// the request through settlement.
    ///
    /// # Errors
    /// Returns a store error if the transaction fails.
    pub async fn admit_request(
        &self,
        id: &str,
        payer: Payer,
        ask: Ask<'_>,
        check: impl FnOnce(&BillingSnapshot, [(i64, bool); 4]) -> Result<Option<i64>, Refusal> + Send,
    ) -> Result<Result<BillingSnapshot, Refusal>, StoreError> {
        Box::pin(self.admit_request_for(id, payer, ask, check, LogDelivery::Local)).await
    }

    pub(crate) async fn admit_request_for(
        &self,
        id: &str,
        payer: Payer,
        ask: Ask<'_>,
        check: impl FnOnce(&BillingSnapshot, [(i64, bool); 4]) -> Result<Option<i64>, Refusal> + Send,
        delivery: LogDelivery,
    ) -> Result<Result<BillingSnapshot, Refusal>, StoreError> {
        let mut connection = self.monitor.acquire(&self.pool).await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let mut snapshot = Self::snapshot_in(&mut tx, Some((payer, ask.model, ask.groups))).await?;
        let pass = super::usage_passes::active_pass!(
            sqlx::Sqlite,
            tx,
            Dialect::Sqlite,
            snapshot,
            payer.user
        );
        if let Some(key) = payer.api_key {
            let valid: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM api_keys
                 WHERE id = ?1 AND user_id = ?2 AND member_id IS ?3 AND project_id IS ?4
                     AND enabled AND (expires_at IS NULL OR expires_at > unixepoch()))",
            )
            .bind(key)
            .bind(payer.user)
            .bind(payer.member)
            .bind(payer.project)
            .fetch_one(&mut *tx)
            .await?;
            if !valid {
                return Ok(Err(Refusal::NoAccount));
            }
        }
        let holds: Vec<(i64, bool)> = sqlx::query_as(
            "SELECT coalesce(sum(amount), 0), count(*) > 0 FROM billing_holds
             WHERE account_id = ?1 AND amount IS NOT NULL AND expires_at > unixepoch()
             UNION ALL
             SELECT coalesce(sum(amount), 0), count(*) > 0 FROM billing_holds
             WHERE member_id = ?2 AND amount IS NOT NULL AND expires_at > unixepoch()
             UNION ALL
             SELECT coalesce(sum(amount), 0), count(*) > 0 FROM billing_holds
             WHERE project_id = ?3 AND amount IS NOT NULL AND expires_at > unixepoch()
             UNION ALL
             SELECT coalesce(sum(amount), 0), count(*) > 0 FROM billing_holds
             WHERE api_key_id = ?4 AND amount IS NOT NULL AND expires_at > unixepoch()",
        )
        .bind(payer.user)
        .bind(payer.member)
        .bind(payer.project)
        .bind(payer.api_key)
        .fetch_all(&mut *tx)
        .await?;
        let holds: [(i64, bool); 4] = holds
            .try_into()
            .map_err(|_| StoreError::Invalid("missing billing hold totals".to_owned()))?;
        snapshot.account_funding_held = Some(super::usage_passes::account_funding_held!(
            sqlx::Sqlite,
            tx,
            Dialect::Sqlite,
            pass,
            holds[0].0,
            payer.user
        ));
        let amount = match check(&snapshot, holds) {
            Ok(amount) => amount,
            Err(refused) => return Ok(Err(refused)),
        };
        super::usage_passes::reserve_pass!(sqlx::Sqlite, tx, Dialect::Sqlite, pass, amount, id);
        sqlx::query(
            "INSERT INTO billing_holds (id, account_id, member_id, project_id, api_key_id, amount, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, unixepoch() + ?)",
        )
        .bind(id)
        .bind(payer.user)
        .bind(payer.member)
        .bind(payer.project)
        .bind(payer.api_key)
        .bind(amount)
        .bind(HOLD_SECS)
        .execute(&mut *tx)
        .await?;
        if matches!(delivery, LogDelivery::Outbox) {
            reserve_log_capacity!(sqlx::Sqlite, &mut *tx, id);
        }
        tx.commit().await?;
        Ok(Ok(snapshot))
    }

    /// Renews a live billing hold. An expired hold cannot be resurrected.
    ///
    /// # Errors
    /// Returns a store error if the update fails.
    pub async fn renew_request(&self, id: &str) -> Result<bool, StoreError> {
        let updated = sqlx::query(
            "UPDATE billing_holds SET expires_at = unixepoch() + ?
             WHERE id = ? AND expires_at > unixepoch()",
        )
        .bind(HOLD_SECS)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() != 0)
    }

    /// Removes an abandoned hold that has no upstream dispatch to reconcile.
    ///
    /// # Errors
    /// Returns a store error if the deletion fails.
    pub async fn release_request(&self, id: &str) -> Result<(), StoreError> {
        self.release_request_for(id, LogDelivery::Local).await
    }

    pub(crate) async fn release_request_for(
        &self,
        id: &str,
        delivery: LogDelivery,
    ) -> Result<(), StoreError> {
        Box::pin(abandon_billing_hold(
            &crate::repository::RepositoryPool::Sqlite(self.pool.clone(), self.monitor.clone()),
            id,
            delivery,
        ))
        .await
    }

    /// Persists evidence before contacting an upstream. Returns false when
    /// a separate request already used this API key's idempotency key.
    ///
    /// # Errors
    /// Returns a store error if recording the attempt fails.
    pub async fn note_upstream_attempt(
        &self,
        id: &str,
        idempotency_key_hash: Option<&str>,
        row: &RequestLogRecord,
    ) -> Result<bool, StoreError> {
        let mut connection = self.monitor.acquire(&self.pool).await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        if let (Some(hash), Some(key)) = (idempotency_key_hash, row.api_key_id) {
            let owner: Option<String> = sqlx::query_scalar(
                "INSERT INTO relay_idempotency(api_key_id, key_hash, owner, expires_at)
                 VALUES (?1, ?2, ?3, unixepoch() + ?4)
                 ON CONFLICT (api_key_id, key_hash) DO UPDATE SET
                   owner = excluded.owner, expires_at = excluded.expires_at
                 WHERE relay_idempotency.expires_at <= unixepoch() OR relay_idempotency.owner = ?3
                 RETURNING owner",
            )
            .bind(key)
            .bind(hash)
            .bind(id)
            .bind(IDEMPOTENCY_SECS)
            .fetch_optional(&mut *tx)
            .await?;
            if owner.is_none() {
                return Ok(false);
            }
        }
        let evidence = dispatch_record::encode(row)?;
        let done = sqlx::query(
            "UPDATE billing_holds SET upstream_attempt = ? WHERE id = ? AND expires_at > unixepoch()",
        ).bind(evidence).bind(id).execute(&mut *tx).await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::Invalid(
                "billing hold expired before upstream dispatch".to_owned(),
            ));
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Turns expired holds with an upstream attempt into uncharged logs
    /// for reconciliation. Stores unreadable records for manual review and
    /// discards holds abandoned before dispatch. Returns the number of logs.
    ///
    /// # Errors
    /// Returns a store error if recovering the batch fails.
    pub async fn recover_request_holds(&self) -> Result<u64, StoreError> {
        self.recover_request_holds_for(LogDelivery::Local).await
    }

    pub(crate) async fn recover_request_holds_for(
        &self,
        delivery: LogDelivery,
    ) -> Result<u64, StoreError> {
        let any: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM billing_holds WHERE expires_at <= unixepoch())",
        )
        .fetch_one(&self.pool)
        .await?;
        if !any {
            return Ok(0);
        }
        let logs = RequestLogs::new(crate::repository::RepositoryPool::Sqlite(
            self.pool.clone(),
            self.monitor.clone(),
        ));
        let first_id = match delivery {
            LogDelivery::Local => logs.reserve_recovery_ids(500).await?,
            LogDelivery::Outbox => logs.reserve_delivery_ids(500).await?,
        };
        let mut connection = self.monitor.acquire(&self.pool).await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let expired: Vec<ExpiredHold> = sqlx::query_as(
            "DELETE FROM billing_holds WHERE id IN
               (SELECT id FROM billing_holds WHERE expires_at <= unixepoch() ORDER BY expires_at LIMIT 500)
             RETURNING id, account_id, member_id, project_id, api_key_id, amount, expires_at, upstream_attempt",
        ).fetch_all(&mut *tx).await?;
        recover_holds!(
            sqlx::Sqlite,
            tx,
            expired,
            Dialect::Sqlite,
            first_id,
            delivery,
            |id, row, reserved| {
                RequestLogs::insert_operation_in(
                    &mut tx,
                    &row,
                    id,
                    None,
                    reserved,
                    delivery.event(LogEventVersion::Recovered),
                )
                .await?;
            }
        )
    }

    /// Removes expired idempotency keys and retired recovery metadata.
    ///
    /// # Errors
    /// Returns a store error if cleanup fails.
    pub async fn prune_idempotency(&self) -> Result<(), StoreError> {
        self.prune_idempotency_for(LogDelivery::Local).await
    }

    pub(crate) async fn prune_idempotency_for(
        &self,
        delivery: LogDelivery,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM relay_idempotency WHERE expires_at <= unixepoch()")
            .execute(&self.pool)
            .await?;
        if matches!(delivery, LogDelivery::Local) {
            sqlx::query(
                "DELETE FROM relay_reconciliation
                     WHERE outbox_log_id IS NULL AND recovered_at < unixepoch() - ?",
            )
            .bind(SETTLEMENTS_KEPT)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Atomically writes the charge and its request log, then releases
    /// the hold. The settlement id makes retries safe.
    ///
    /// # Errors
    /// Returns a store error if the transaction fails.
    pub async fn settle_request(
        &self,
        batch: &Settlement,
        row: &RequestLogRecord,
    ) -> Result<(), StoreError> {
        self.settle_requests(&[(batch, row)]).await
    }

    /// Settles multiple requests atomically, preserving per-request deduplication.
    ///
    /// # Errors
    /// Returns a store error if the batch cannot be committed.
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
        let logs = RequestLogs::new(crate::repository::RepositoryPool::Sqlite(
            self.pool.clone(),
            self.monitor.clone(),
        ));
        let first_id = match delivery {
            LogDelivery::Local => {
                logs.prepare_log_writes(requests.iter().map(|&(_, row)| row))
                    .await?
            }
            LogDelivery::Outbox => logs.reserve_delivery_ids(requests.len()).await?,
        };
        let mut connection = self.monitor.acquire(&self.pool).await?;
        let mut tx = connection.begin().await?;
        let mut capacity = SettlementCapacity::default();
        let dialect = Dialect::Sqlite;
        for (offset, &(batch, row)) in requests.iter().enumerate() {
            if !Self::settle_in(&mut tx, batch, batch.tz, true).await? {
                continue;
            }
            super::usage_passes::remove_pass_hold!(sqlx::Sqlite, &mut *tx, &batch.id);
            let released = sqlx::query("DELETE FROM billing_holds WHERE id = ?")
                .bind(&batch.id)
                .execute(&mut *tx)
                .await?;
            let recovery = if released.rows_affected() == 0 {
                remove_source_recovery!(sqlx::Sqlite, &mut *tx, dialect, &batch.id)
            } else {
                RemovedRecovery::default()
            };
            let reserved = crate::request_logs::routing::reserved_id(first_id, offset)?;
            RequestLogs::insert_operation_in(
                &mut tx,
                row,
                &batch.id,
                recovery.log_id,
                reserved,
                delivery.event(LogEventVersion::Settled),
            )
            .await?;
            if matches!(delivery, LogDelivery::Outbox) {
                capacity.settled(
                    take_log_reservation!(sqlx::Sqlite, &mut *tx, &batch.id),
                    recovery.local,
                );
            }
        }
        adjust_log_capacity!(sqlx::Sqlite, &mut *tx, capacity.regular, true);
        adjust_log_capacity!(sqlx::Sqlite, &mut *tx, capacity.legacy, false);
        tx.commit().await?;
        Ok(())
    }
}
