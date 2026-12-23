//! Billing storage: users and their balances, model prices, and settling
//! charges (SQLite migration 0009).
//!
//! Money is `i64` micro-USD throughout. Local gateways settle in batches
//! with [`Billing::settle`]. Shared gateways settle each request and its
//! log with [`Billing::settle_request`].

use std::sync::Arc;

use sqlx::Connection;
use sqlx::{Row, SqlitePool};

pub use fastllm_core::access::AccountKind;
pub use fastllm_core::ledger::{
    AccountState, ApiKeyState, BillingMode, BillingSnapshot, MemberState, Settlement,
};
pub use fastllm_core::pricing::{Extras, MICRO_USD, Price, PriceTier, ServiceTierPrice};
pub use fastllm_core::quota::{Period, Quota};
pub use fastllm_protocol::relay::ServiceTier;

use crate::error::StoreError;

pub(crate) mod account_store;
mod accounts;
mod payment_operations;
mod payment_orders;
pub use payment_operations::{
    PaymentAlertCounts, PaymentCashRow, PaymentCashTotal, PaymentOpsFilter, PaymentOpsOrder,
};
pub use payment_orders::{
    CheckoutChannel, PaymentOrder, PaymentProvider, PaymentSelection, PaymentState, PaymentUpdate,
    valid_payment_amount,
};

pub use account_store::Accounts;
pub(crate) use account_store::insert_account_in;
pub(crate) mod catalog;
pub(crate) mod dispatch_record;
pub(crate) mod prices;
pub use catalog::{CatalogState, CatalogVersion, OfficialCatalogState};
pub use prices::Pricing;
pub(crate) mod recovery;
mod relay;
pub use relay::RelayBilling;
mod shared;
pub(crate) mod snapshot;
mod top_up_packages;
pub use top_up_packages::{TopUpPackage, TopUpPackageInput};
pub(crate) mod usage_passes;
pub use usage_passes::UsagePass;
mod wallet;
mod wallet_refunds;
mod wallet_subscriptions;
pub use wallet::{BalanceEntry, IssuedRedeemCode, RedeemCode};
pub use wallet_refunds::{RefundState, WalletRefund};
pub use wallet_subscriptions::{SubscriptionInvoice, SubscriptionUpdate, WalletSubscription};

pub(crate) use accounts::{
    admin_account_name, personal_account_name, usable_groups_query, valid_account_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    User,
}

impl Role {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(Self::Admin),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

/// An account: who pays (the `users` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub id: i64,
    /// Short public id, `acc_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub name: String,
    pub role: Role,
    /// One person's, or a team's.
    pub kind: AccountKind,
    pub enabled: bool,
    pub billing: BillingMode,
    /// micro-USD; may be slightly negative after concurrent requests.
    /// Only checked for prepaid accounts.
    pub balance: i64,
    /// Lifetime spend, micro-USD.
    pub spent: i64,
    /// Caps and the current period's spend, as stored.
    pub quota: Quota,
    /// Percent of the period quota at which the console flags it.
    pub alert_at: u8,
    pub remark: Option<String>,
    /// Most requests per minute across the account's API keys.
    pub rpm_limit: Option<u32>,
    /// Most tokens (input plus output) per minute across its API keys.
    pub tpm_limit: Option<u64>,
    /// Most members the account may have; `None`: no limit.
    pub member_limit: Option<u32>,
    /// The platform admin (identity) whose own account this is, billed
    /// for the API keys they use; `None` for a customer's.
    pub admin_id: Option<i64>,
    /// The organization a team account is in, if any.
    pub org_id: Option<i64>,
    pub created_at: i64,
}

/// An account's settings, as an admin edits them. `None` leaves a field
/// unchanged; `Some(None)` clears an optional one.
#[derive(Debug, Clone, Default)]
pub struct AccountUpdate {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub billing: Option<BillingMode>,
    pub quota: Option<Option<i64>>,
    /// Period and its cap together: `Some(None)` removes the period quota.
    pub period_quota: Option<Option<(Period, i64)>>,
    pub alert_at: Option<u8>,
    pub remark: Option<Option<String>>,
    /// Requests per minute across the account's API keys; `Some(None)`
    /// removes the limit.
    pub rpm_limit: Option<Option<u32>>,
    /// Tokens per minute across the account's API keys.
    pub tpm_limit: Option<Option<u64>>,
    /// Most members; `Some(None)` removes the limit.
    pub member_limit: Option<Option<u32>>,
}

impl AccountUpdate {
    /// Whether the update leaves every field unchanged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.enabled.is_none()
            && self.billing.is_none()
            && self.quota.is_none()
            && self.period_quota.is_none()
            && self.alert_at.is_none()
            && self.remark.is_none()
            && self.rpm_limit.is_none()
            && self.tpm_limit.is_none()
            && self.member_limit.is_none()
    }
}

/// Billing storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct Billing {
    pool: SqlitePool,
    monitor: Arc<crate::pool::PoolMonitor>,
    accounts: Accounts,
}

impl Billing {
    pub(crate) fn new(
        pool: SqlitePool,
        monitor: Arc<crate::pool::PoolMonitor>,
        accounts: Accounts,
    ) -> Self {
        Self {
            pool,
            monitor,
            accounts,
        }
    }

    /// Everything request-time billing needs, for the in-memory snapshot.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn snapshot(&self) -> Result<BillingSnapshot, StoreError> {
        Self::snapshot_in(&mut *self.pool.acquire().await?, None).await
    }

    async fn snapshot_in(
        conn: &mut sqlx::SqliteConnection,
        request: Option<(fastllm_core::reservation::Payer, &str, &[i64])>,
    ) -> Result<BillingSnapshot, StoreError> {
        snapshot::sqlite(conn, request).await
    }

    /// Applies a batch of charges in one transaction: balances, totals,
    /// and period counts (in the period containing `batch.at`, in `tz`).
    /// Ids that no longer exist are skipped.
    ///
    /// # Errors
    /// Fails on a database error; then nothing is applied.
    pub async fn settle(
        &self,
        batch: &Settlement,
        tz: chrono::FixedOffset,
    ) -> Result<(), StoreError> {
        if batch.by_account.is_empty()
            && batch.by_member.is_empty()
            && batch.by_api_key.is_empty()
            && batch.by_project.is_empty()
        {
            return Ok(());
        }
        let mut connection = self.monitor.acquire(&self.pool).await?;
        let mut tx = connection.begin().await?;
        Self::settle_in(&mut tx, batch, tz, false).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Removes expired settlement receipts in bounded write transactions.
    ///
    /// # Errors
    /// Fails if a cleanup batch cannot be deleted.
    pub async fn prune_settlements(&self) -> Result<(), StoreError> {
        let cutoff = fastllm_core::clock::unix_secs() - SETTLEMENTS_KEPT;
        const BATCH: u32 = 1000;
        loop {
            let deleted = sqlx::query(
                "DELETE FROM settlements WHERE rowid IN
                   (SELECT rowid FROM settlements WHERE applied_at < ? ORDER BY applied_at LIMIT ?)",
            )
            .bind(cutoff)
            .bind(BATCH)
            .execute(&self.pool)
            .await?;
            if deleted.rows_affected() < u64::from(BATCH) {
                return Ok(());
            }
        }
    }

    async fn settle_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        batch: &Settlement,
        tz: chrono::FixedOffset,
        request: bool,
    ) -> Result<bool, StoreError> {
        let now = chrono::Utc::now().timestamp();
        let fresh = sqlx::query("INSERT OR IGNORE INTO settlements (id, applied_at) VALUES (?, ?)")
            .bind(&batch.id)
            .bind(now)
            .execute(&mut **tx)
            .await?
            .rows_affected()
            == 1;
        if !fresh {
            // Applied before: its answer was lost, and this is the resend.
            return Ok(false);
        }
        let next = |r: &sqlx::sqlite::SqliteRow, amount: i64| {
            fastllm_core::quota::add_to_period(
                period_of(r),
                r.get("period_spent"),
                r.get("period_start"),
                amount,
                batch.at,
                tz,
            )
        };
        for (id, amount) in &batch.by_account {
            let Some(r) =
                sqlx::query("SELECT period, period_spent, period_start FROM users WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut **tx)
                    .await?
            else {
                continue;
            };
            let (spent, start) = next(&r, *amount);
            let wallet = if request {
                usage_passes::charge_pass!(
                    sqlx::Sqlite,
                    &mut **tx,
                    crate::query::Dialect::Sqlite,
                    &batch.id,
                    id,
                    *amount
                )
            } else {
                *amount
            };
            sqlx::query(
                "UPDATE users SET balance = balance - ?1, spent = spent + ?2,
                   period_spent = ?3, period_start = ?4
                 WHERE id = ?5",
            )
            .bind(wallet)
            .bind(amount)
            .bind(spent)
            .bind(start)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        }
        for (id, amount) in &batch.by_member {
            let Some(r) =
                sqlx::query("SELECT period, period_spent, period_start FROM members WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut **tx)
                    .await?
            else {
                continue;
            };
            let (spent, start) = next(&r, *amount);
            sqlx::query(
                "UPDATE members SET spent = spent + ?1, period_spent = ?2, period_start = ?3
                 WHERE id = ?4",
            )
            .bind(amount)
            .bind(spent)
            .bind(start)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        }
        for (id, amount) in &batch.by_api_key {
            let Some(r) =
                sqlx::query("SELECT period, period_spent, period_start FROM api_keys WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut **tx)
                    .await?
            else {
                continue;
            };
            let (spent, start) = next(&r, *amount);
            sqlx::query(
                "UPDATE api_keys SET spent = spent + ?1, period_spent = ?2, period_start = ?3
                 WHERE id = ?4",
            )
            .bind(amount)
            .bind(spent)
            .bind(start)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        }
        for (id, amount) in &batch.by_project {
            let Some(r) =
                sqlx::query("SELECT period, period_spent, period_start FROM projects WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut **tx)
                    .await?
            else {
                continue;
            };
            let (spent, start) = next(&r, *amount);
            sqlx::query(
                "UPDATE projects SET spent = spent + ?1, period_spent = ?2, period_start = ?3
                 WHERE id = ?4",
            )
            .bind(amount)
            .bind(spent)
            .bind(start)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        }
        Ok(true)
    }
}

/// How long an in-flight reservation is valid after its last renewal.
pub(crate) const HOLD_SECS: i64 = 120;
/// How long a dispatched idempotency key prevents duplicate requests.
pub(crate) const IDEMPOTENCY_SECS: i64 = 86_400;
/// How long applied batch ids are kept, in seconds.
pub(crate) const SETTLEMENTS_KEPT: i64 = 7 * 86_400;

impl Billing {
    /// Makes every later settlement fail. For tests of the failure path.
    #[doc(hidden)]
    pub async fn break_for_test(&self) {
        let _ = sqlx::query(
            "CREATE TRIGGER fail_settle BEFORE UPDATE OF balance ON users
             BEGIN SELECT RAISE(ABORT, 'broken for test'); END",
        )
        .execute(&self.pool)
        .await;
    }
}

/// A row's `period` with its `period_quota`, when both are set.
/// A row's `period`, if set.
fn period_of(r: &sqlx::sqlite::SqliteRow) -> Option<Period> {
    r.try_get::<Option<String>, _>("period")
        .ok()
        .flatten()
        .and_then(|p| Period::from_name(&p))
}

impl fastllm_core::ledger::BillingStore for Billing {
    type Error = StoreError;

    async fn snapshot(&self) -> Result<BillingSnapshot, StoreError> {
        Billing::snapshot(self).await
    }

    async fn settle(&self, batch: &Settlement) -> Result<(), StoreError> {
        Billing::settle(self, batch, batch.tz).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::collections::HashMap;

    use crate::{ApiKeyScope, SecretKey, Store};

    pub(super) async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn users_balances_and_settlement() {
        let s = store().await;
        let b = s.billing();
        let alice = b.create_user("alice", Role::User).await.unwrap();
        assert!(matches!(
            b.create_user("alice", Role::User).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            b.create_user("42", Role::User).await,
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(b.resolve_user("alice").await.unwrap(), alice);
        assert_eq!(b.resolve_user(&alice.to_string()).await.unwrap(), alice);
        assert_eq!(
            b.adjust_balance(alice, 5 * MICRO_USD).await.unwrap(),
            5 * MICRO_USD
        );

        let t = s
            .api_keys()
            .create_for_test("t", None)
            .await
            .unwrap()
            .record
            .id;
        let ApiKeyScope::Groups(groups) = s.api_keys().list().await.unwrap()[0].scope.clone();
        // Not before the account may use the API key's group.
        assert!(matches!(
            b.set_api_key_owner(t, alice, None).await,
            Err(StoreError::Invalid(_))
        ));
        b.set_account_groups(alice, &groups).await.unwrap();
        b.set_api_key_owner(t, alice, Some(MICRO_USD))
            .await
            .unwrap();
        let snap = b.snapshot().await.unwrap();
        let a = &snap.accounts[&alice];
        assert_eq!(
            (a.enabled, a.balance, a.billing),
            (true, 5 * MICRO_USD, BillingMode::Prepaid)
        );
        assert_eq!(snap.api_keys[&t].account, alice);
        assert_eq!(snap.api_keys[&t].quota.total, Some(MICRO_USD));

        let utc = fastllm_core::ledger::utc();
        let batch = |amount: i64, at: i64| Settlement {
            id: format!("test-{at}"),
            by_account: [(alice, amount)].into(),
            by_member: HashMap::new(),
            by_api_key: [(t, amount)].into(),
            by_project: HashMap::new(),
            at,
            tz: utc,
        };
        b.settle(&batch(1_500_000, 1_000_000), utc).await.unwrap();
        // A resent batch (its first answer lost) is not charged again.
        b.settle(&batch(1_500_000, 1_000_000), utc).await.unwrap();
        let u = b.user(alice).await.unwrap();
        assert_eq!((u.balance, u.spent), (3_500_000, 1_500_000));
        assert_eq!(
            b.snapshot().await.unwrap().api_keys[&t].quota.spent,
            1_500_000
        );

        // Deleting the user deletes its API keys: none is left unbilled.
        b.delete_user(alice).await.unwrap();
        assert!(b.snapshot().await.unwrap().api_keys.is_empty());
        assert!(s.api_keys().list().await.unwrap().is_empty());
        // Nor can one be billed to nobody or to the platform.
        let t = s
            .api_keys()
            .create_for_test("u", None)
            .await
            .unwrap()
            .record
            .id;
        assert!(
            sqlx::query("UPDATE api_keys SET user_id = NULL WHERE id = ?")
                .bind(t)
                .execute(&b.pool)
                .await
                .is_err()
        );
        let platform: i64 = sqlx::query_scalar("SELECT id FROM users WHERE platform = 1")
            .fetch_one(&b.pool)
            .await
            .unwrap();
        assert!(matches!(
            s.api_keys()
                .set_scope_and_owner(t, None, Some((platform, None)))
                .await,
            Err(StoreError::Invalid(_))
        ));
    }
}
