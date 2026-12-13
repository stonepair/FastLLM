//! Billing snapshots and transactionally reserved request budgets.

use fastllm_core::ledger::{Ask, Refusal};
use fastllm_core::reservation::Payer;
use sqlx::Connection;

use super::{NetworkPool, NetworkStore};
use crate::billing::HOLD_SECS;
use crate::billing::snapshot::{Request, load_snapshot};
use crate::request_logs::capacity::{abandon_billing_hold, reserve_log_capacity};
use crate::request_logs::outbox::LogDelivery;
use crate::{BillingSnapshot, StoreError};

async fn load_postgres(
    tx: &mut sqlx::PgConnection,
    request: Option<Request<'_>>,
) -> Result<BillingSnapshot, StoreError> {
    Ok(load_snapshot!(
        sqlx::Postgres,
        &mut *tx,
        request,
        "\"groups\"",
        "SELECT value::bigint FROM json_array_elements_text(CAST(",
        " AS json))"
    ))
}

async fn load_mysql(
    tx: &mut sqlx::MySqlConnection,
    request: Option<Request<'_>>,
) -> Result<BillingSnapshot, StoreError> {
    Ok(load_snapshot!(
        sqlx::MySql,
        &mut *tx,
        request,
        "`groups`",
        "SELECT j.value FROM JSON_TABLE(",
        ", '$[*]' COLUMNS(value BIGINT PATH '$')) AS j"
    ))
}

macro_rules! lock_payers {
    ($db:ty, $tx:ident, $payer:ident) => {
        // The settlement writer locks the same rows in this order. A
        // shared project is locked even across requests from different accounts.
        for (table, id) in [
            ("users", Some($payer.user)),
            ("members", $payer.member),
            ("api_keys", $payer.api_key),
            ("projects", $payer.project),
        ] {
            if let Some(id) = id {
                let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id FROM ");
                query
                    .push(table)
                    .push(" WHERE id = ")
                    .push_bind(id)
                    .push(" FOR UPDATE");
                query
                    .build_query_scalar::<i64>()
                    .fetch_optional(&mut *$tx)
                    .await?;
            }
        }
    };
}

macro_rules! reserve {
    ($db:ty, $tx:ident, $payer:ident, $ask:ident, $check:ident, $id:ident, $read:ident, $delivery:ident, $dialect:expr,
     $valid:literal, $holds:literal, $insert:literal) => {{
        if let Some(key) = $payer.api_key {
            let valid: bool = sqlx::query_scalar($valid)
                .bind(key)
                .bind($payer.user)
                .bind($payer.member)
                .bind($payer.project)
                .fetch_one(&mut *$tx)
                .await?;
            if !valid {
                return Ok(Err(Refusal::NoAccount));
            }
        }
        let mut snapshot = $read(&mut $tx, Some(($payer, $ask.model, $ask.groups))).await?;
        let pass =
            crate::billing::usage_passes::active_pass!($db, $tx, $dialect, snapshot, $payer.user);
        let holds: Vec<(i64, bool)> = sqlx::query_as($holds)
            .bind($payer.user)
            .bind($payer.member)
            .bind($payer.project)
            .bind($payer.api_key)
            .fetch_all(&mut *$tx)
            .await?;
        let holds: [(i64, bool); 4] = holds
            .try_into()
            .map_err(|_| StoreError::Invalid("missing billing hold totals".to_owned()))?;
        snapshot.account_funding_held = Some(crate::billing::usage_passes::account_funding_held!(
            $db,
            $tx,
            $dialect,
            pass,
            holds[0].0,
            $payer.user
        ));
        let amount = match $check(&snapshot, holds) {
            Ok(amount) => amount,
            Err(refused) => return Ok(Err(refused)),
        };
        crate::billing::usage_passes::reserve_pass!($db, $tx, $dialect, pass, amount, $id);
        sqlx::query($insert)
            .bind($id)
            .bind($payer.user)
            .bind($payer.member)
            .bind($payer.project)
            .bind($payer.api_key)
            .bind(amount)
            .bind(HOLD_SECS)
            .execute(&mut *$tx)
            .await?;
        if matches!($delivery, LogDelivery::Outbox) {
            reserve_log_capacity!($db, &mut *$tx, $id);
        }
        $tx.commit().await?;
        Ok(Ok(snapshot))
    }};
}

impl NetworkStore {
    /// Loads prices, balances, quotas and group ratios from one database snapshot.
    ///
    /// # Errors
    /// Returns an error if the transaction or one of its reads fails.
    pub async fn billing_snapshot(&self) -> Result<BillingSnapshot, StoreError> {
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn
                    .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                    .await?;
                let values = load_postgres(&mut tx, None).await?;
                tx.commit().await?;
                Ok(values)
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let dialect = crate::query::Dialect::Mysql;
                let mut tx = crate::repository::read_tx!(conn, dialect);
                let values = load_mysql(&mut tx, None).await?;
                tx.commit().await?;
                Ok(values)
            }
        }
    }

    /// Checks a request's current budgets and saves the reservation under the
    /// same locks used by settlement. The caller supplies the billing policy.
    ///
    /// # Errors
    /// Returns an error if the transaction, quota reads, or hold insert fails.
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
        match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                let mut tx = conn
                    .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
                    .await?;
                lock_payers!(sqlx::Postgres, tx, payer);
                // Price and ratio triggers update this row in the same
                // transaction as their data. Holding a shared lock keeps
                // those reads consistent without starting the snapshot
                // before a competing account writer has finished.
                sqlx::query_scalar::<_, i64>(
                    r#"SELECT auth FROM runtime_versions WHERE "only" = 1 FOR SHARE"#,
                )
                .fetch_one(&mut *tx)
                .await?;
                reserve!(
                    sqlx::Postgres, tx, payer, ask, check, id, load_postgres, delivery, crate::query::Dialect::Postgres,
                    "SELECT EXISTS(SELECT 1 FROM api_keys
                     WHERE id = $1 AND user_id = $2
                       AND member_id IS NOT DISTINCT FROM $3 AND project_id IS NOT DISTINCT FROM $4
                       AND enabled AND (expires_at IS NULL OR expires_at > extract(epoch FROM clock_timestamp())))",
                    "SELECT total, present FROM (
                     SELECT 1 AS pos, coalesce(sum(amount), 0)::bigint AS total, count(*) > 0 AS present FROM billing_holds
                     WHERE account_id = $1 AND amount IS NOT NULL AND expires_at > extract(epoch FROM clock_timestamp())
                     UNION ALL
                     SELECT 2, coalesce(sum(amount), 0)::bigint, count(*) > 0 FROM billing_holds
                     WHERE member_id = $2 AND amount IS NOT NULL AND expires_at > extract(epoch FROM clock_timestamp())
                     UNION ALL
                     SELECT 3, coalesce(sum(amount), 0)::bigint, count(*) > 0 FROM billing_holds
                     WHERE project_id = $3 AND amount IS NOT NULL AND expires_at > extract(epoch FROM clock_timestamp())
                     UNION ALL
                     SELECT 4, coalesce(sum(amount), 0)::bigint, count(*) > 0 FROM billing_holds
                     WHERE api_key_id = $4 AND amount IS NOT NULL AND expires_at > extract(epoch FROM clock_timestamp())
                     ) AS totals ORDER BY pos",
                    "INSERT INTO billing_holds (id, account_id, member_id, project_id, api_key_id, amount, expires_at)
                     VALUES ($1, $2, $3, $4, $5, $6, floor(extract(epoch FROM clock_timestamp()))::bigint + $7)"
                )
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                    .execute(&mut *conn)
                    .await?;
                let mut tx = conn.begin().await?;
                lock_payers!(sqlx::MySql, tx, payer);
                reserve!(
                    sqlx::MySql, tx, payer, ask, check, id, load_mysql, delivery, crate::query::Dialect::Mysql,
                    "SELECT EXISTS(SELECT 1 FROM api_keys
                     WHERE id = ? AND user_id = ? AND member_id <=> ? AND project_id <=> ?
                       AND enabled AND (expires_at IS NULL OR expires_at > UNIX_TIMESTAMP()))",
                    "SELECT total, present FROM (
                     SELECT 1 AS pos, CAST(coalesce(sum(amount), 0) AS SIGNED) AS total, count(*) > 0 AS present FROM billing_holds
                     WHERE account_id = ? AND amount IS NOT NULL AND expires_at > UNIX_TIMESTAMP()
                     UNION ALL
                     SELECT 2, CAST(coalesce(sum(amount), 0) AS SIGNED), count(*) > 0 FROM billing_holds
                     WHERE member_id = ? AND amount IS NOT NULL AND expires_at > UNIX_TIMESTAMP()
                     UNION ALL
                     SELECT 3, CAST(coalesce(sum(amount), 0) AS SIGNED), count(*) > 0 FROM billing_holds
                     WHERE project_id = ? AND amount IS NOT NULL AND expires_at > UNIX_TIMESTAMP()
                     UNION ALL
                     SELECT 4, CAST(coalesce(sum(amount), 0) AS SIGNED), count(*) > 0 FROM billing_holds
                     WHERE api_key_id = ? AND amount IS NOT NULL AND expires_at > UNIX_TIMESTAMP()
                     ) AS totals ORDER BY pos",
                    "INSERT INTO billing_holds (id, account_id, member_id, project_id, api_key_id, amount, expires_at)
                     VALUES (?, ?, ?, ?, ?, ?, UNIX_TIMESTAMP() + ?)"
                )
            }
        }
    }

    /// Extends a hold that is still live.
    ///
    /// # Errors
    /// Returns an error if the database cannot renew the hold.
    pub async fn renew_request(&self, id: &str) -> Result<bool, StoreError> {
        let affected = match &self.pool {
            NetworkPool::Postgres(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                sqlx::query(
                    "UPDATE billing_holds
                     SET expires_at = floor(extract(epoch FROM clock_timestamp()))::bigint + $1
                     WHERE id = $2 AND expires_at > extract(epoch FROM clock_timestamp())",
                )
                .bind(HOLD_SECS)
                .bind(id)
                .execute(&mut *conn)
                .await?
                .rows_affected()
            }
            NetworkPool::Mysql(pool) => {
                let mut conn = self.monitor.acquire(pool).await?;
                sqlx::query(
                    "UPDATE billing_holds SET expires_at = UNIX_TIMESTAMP() + ?
                     WHERE id = ? AND expires_at > UNIX_TIMESTAMP()",
                )
                .bind(HOLD_SECS)
                .bind(id)
                .execute(&mut *conn)
                .await?
                .rows_affected()
            }
        };
        Ok(affected != 0)
    }

    /// Releases a hold that has no recorded upstream attempt.
    ///
    /// # Errors
    /// Returns an error if the database cannot release the hold.
    pub async fn release_request(&self, id: &str) -> Result<(), StoreError> {
        self.release_request_for(id, LogDelivery::Local).await
    }

    pub(crate) async fn release_request_for(
        &self,
        id: &str,
        delivery: LogDelivery,
    ) -> Result<(), StoreError> {
        Box::pin(abandon_billing_hold(&self.repository_pool(), id, delivery)).await
    }
}
