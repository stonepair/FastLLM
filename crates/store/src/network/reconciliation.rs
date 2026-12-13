//! Durable dispatch evidence and recovery of expired holds.

use sqlx::Connection;

use super::{NetworkPool, NetworkStore};
use crate::billing::recovery::{ExpiredHold, recover_holds};
use crate::billing::{IDEMPOTENCY_SECS, dispatch_record};
use crate::query::Dialect;
use crate::request_logs::outbox::LogDelivery;
use crate::{LogEventVersion, RequestLogRecord, StoreError};

impl NetworkStore {
    /// Reports whether a client idempotency key has already been dispatched.
    ///
    /// # Errors
    /// Returns an error when the database cannot read the record.
    pub async fn was_dispatched(&self, api_key_id: i64, hash: &str) -> Result<bool, StoreError> {
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                Ok(sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM relay_idempotency
                     WHERE api_key_id = $1 AND key_hash = $2
                       AND expires_at > extract(epoch FROM clock_timestamp()))",
                )
                .bind(api_key_id)
                .bind(hash)
                .fetch_one(&mut *conn)
                .await?)
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                Ok(sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM relay_idempotency
                     WHERE api_key_id = ? AND key_hash = ? AND expires_at > UNIX_TIMESTAMP())",
                )
                .bind(api_key_id)
                .bind(hash)
                .fetch_one(&mut *conn)
                .await?)
            }
        }
    }

    /// Records the evidence needed to reconcile a request before dispatch.
    /// Returns false if another operation already owns the idempotency key.
    ///
    /// # Errors
    /// Returns an error if the hold has expired or the database cannot commit.
    pub async fn note_upstream_attempt(
        &self,
        id: &str,
        idempotency_key_hash: Option<&str>,
        row: &RequestLogRecord,
    ) -> Result<bool, StoreError> {
        let evidence = dispatch_record::encode(row)?;
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                if let (Some(key), Some(hash)) = (row.api_key_id, idempotency_key_hash) {
                    let owner: Option<String> = sqlx::query_scalar(
                        "INSERT INTO relay_idempotency (api_key_id, key_hash, owner, expires_at)
                         VALUES ($1, $2, $3, floor(extract(epoch FROM clock_timestamp()))::bigint + $4)
                         ON CONFLICT (api_key_id, key_hash) DO UPDATE SET
                            owner = excluded.owner,
                            expires_at = floor(extract(epoch FROM clock_timestamp()))::bigint + $4
                         WHERE relay_idempotency.expires_at <= extract(epoch FROM clock_timestamp())
                            OR relay_idempotency.owner = $3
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
                let done = sqlx::query(
                    "UPDATE billing_holds SET upstream_attempt = $1
                     WHERE id = $2 AND expires_at > extract(epoch FROM clock_timestamp())",
                )
                .bind(evidence)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                check_written(done.rows_affected())?;
                tx.commit().await?;
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                if let (Some(key), Some(hash)) = (row.api_key_id, idempotency_key_hash) {
                    sqlx::query(
                        "INSERT INTO relay_idempotency (api_key_id, key_hash, owner, expires_at)
                         VALUES (?, ?, ?, UNIX_TIMESTAMP() + ?)
                         ON DUPLICATE KEY UPDATE owner = relay_idempotency.owner",
                    )
                    .bind(key)
                    .bind(hash)
                    .bind(id)
                    .bind(IDEMPOTENCY_SECS)
                    .execute(&mut *tx)
                    .await?;
                    let done = sqlx::query(
                        "UPDATE relay_idempotency SET owner = ?, expires_at = UNIX_TIMESTAMP() + ?
                         WHERE api_key_id = ? AND key_hash = ? AND (expires_at <= UNIX_TIMESTAMP() OR owner = ?)",
                    )
                    .bind(id)
                    .bind(IDEMPOTENCY_SECS)
                    .bind(key)
                    .bind(hash)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                    if done.rows_affected() == 0 {
                        return Ok(false);
                    }
                }
                let done = sqlx::query(
                    "UPDATE billing_holds SET upstream_attempt = ?
                     WHERE id = ? AND expires_at > UNIX_TIMESTAMP()",
                )
                .bind(evidence)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                check_written(done.rows_affected())?;
                tx.commit().await?;
            }
        }
        Ok(true)
    }

    /// Turns expired holds with dispatch evidence into reconciliation logs.
    /// Multiple replicas can recover expired holds without double logging.
    /// Stores unreadable records for manual review. Returns the number of logs.
    ///
    /// # Errors
    /// Returns an error if the selected batch cannot be recovered.
    pub async fn recover_request_holds(&self) -> Result<u64, StoreError> {
        self.recover_request_holds_for(LogDelivery::Local).await
    }

    pub(crate) async fn recover_request_holds_for(
        &self,
        delivery: LogDelivery,
    ) -> Result<u64, StoreError> {
        let logs = self.request_logs();
        let first_id = match delivery {
            LogDelivery::Local => logs.reserve_recovery_ids(500).await?,
            LogDelivery::Outbox => logs.reserve_delivery_ids(500).await?,
        };
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                let expired: Vec<ExpiredHold> = sqlx::query_as(
                    "WITH expired AS (
                        SELECT id FROM billing_holds
                        WHERE expires_at <= extract(epoch FROM clock_timestamp())
                        ORDER BY expires_at, id LIMIT 500 FOR UPDATE SKIP LOCKED
                     )
                     DELETE FROM billing_holds h USING expired
                     WHERE h.id = expired.id
                     RETURNING h.id, h.account_id, h.member_id, h.project_id, h.api_key_id,
                               h.amount, h.expires_at, h.upstream_attempt",
                )
                .fetch_all(&mut *tx)
                .await?;
                recover_holds!(
                    sqlx::Postgres,
                    tx,
                    expired,
                    Dialect::Postgres,
                    first_id,
                    delivery,
                    |id, row, reserved| {
                        super::logs::insert_postgres(
                            &mut tx,
                            std::slice::from_ref(&row),
                            Some((id, None)),
                            reserved,
                            delivery.event(LogEventVersion::Recovered),
                        )
                        .await?;
                    }
                )
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn.begin().await?;
                let expired: Vec<ExpiredHold> = sqlx::query_as(
                    "SELECT id, account_id, member_id, project_id, api_key_id, amount, expires_at, upstream_attempt
                     FROM billing_holds WHERE expires_at <= UNIX_TIMESTAMP()
                     ORDER BY expires_at, id LIMIT 500 FOR UPDATE SKIP LOCKED",
                ).fetch_all(&mut *tx).await?;
                if !expired.is_empty() {
                    let mut query = sqlx::QueryBuilder::<sqlx::MySql>::new(
                        "DELETE FROM billing_holds WHERE id IN (",
                    );
                    let mut ids = query.separated(", ");
                    for hold in &expired {
                        ids.push_bind(&hold.id);
                    }
                    ids.push_unseparated(")");
                    query.build().execute(&mut *tx).await?;
                }
                recover_holds!(
                    sqlx::MySql,
                    tx,
                    expired,
                    Dialect::Mysql,
                    first_id,
                    delivery,
                    |id, row, reserved| {
                        super::logs::insert_mysql(
                            &mut tx,
                            std::slice::from_ref(&row),
                            Some((id, None)),
                            reserved,
                            delivery.event(LogEventVersion::Recovered),
                        )
                        .await?;
                    }
                )
            }
        }
    }
}

fn check_written(affected: u64) -> Result<(), StoreError> {
    if affected == 0 {
        return Err(StoreError::Invalid(
            "billing hold expired before upstream dispatch".to_owned(),
        ));
    }
    Ok(())
}
