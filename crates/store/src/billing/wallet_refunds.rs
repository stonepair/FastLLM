//! Durable reservations and settlement for full refunds of wallet top-ups.

use sqlx::{Connection, FromRow, QueryBuilder};
use uuid::Uuid;

use super::{
    Accounts, BalanceEntry, PaymentOrder, payment_orders::order_query, wallet::update_balance_in,
};
use crate::{
    StoreError,
    repository::{database_seconds, with_db, write_tx},
};

#[derive(Debug, FromRow)]
pub struct WalletRefund {
    pub order_id: String,
    pub account_id: i64,
    pub payment_intent: String,
    pub provider_reference: Option<String>,
    pub status: String,
    pub created_at: i64,
    pub submitted_at: Option<i64>,
}

impl WalletRefund {
    pub fn can_manually_resolve(&self, provider: &str, now: i64) -> bool {
        self.status == "pending"
            && self.provider_reference.is_none()
            && match provider {
                "epay" => {
                    self.payment_intent.starts_with("epay:classic:")
                        && self
                            .submitted_at
                            .is_some_and(|at| at.saturating_add(30) <= now)
                }
                "stripe" => self.created_at.saturating_add(86_400) <= now,
                _ => false,
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundState {
    Pending,
    Succeeded,
    Failed,
}

impl RefundState {
    fn key(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }
}

const REFUND_SELECT: &str =
    "SELECT order_id, (SELECT account_id FROM payment_orders WHERE id = wallet_refunds.order_id) AS account_id,
            payment_intent, provider_reference, status, created_at, submitted_at FROM wallet_refunds WHERE order_id = ";

impl Accounts {
    pub async fn wallet_refund(&self, order: &str) -> Result<Option<WalletRefund>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(REFUND_SELECT);
            Ok(query
                .push_bind(order)
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?)
        })
    }

    /// Debits wallet credit and records the refund before the provider call.
    pub async fn begin_wallet_refund(
        &self,
        account: i64,
        order_id: &str,
        payment_intent: &str,
    ) -> Result<WalletRefund, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let order: PaymentOrder = order_query!(Db, order_id)
                .push(" AND account_id = ")
                .push_bind(account)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
            if !order.supports_wallet_refund() {
                return Err(StoreError::Invalid(
                    "only credited wallet top-ups can be refunded".into(),
                ));
            }
            let mut find = QueryBuilder::<Db>::new(REFUND_SELECT);
            if let Some(refund) = find
                .push_bind(order_id)
                .build_query_as::<WalletRefund>()
                .fetch_optional(&mut *tx)
                .await?
            {
                if refund.payment_intent != payment_intent {
                    return Err(StoreError::PaymentOrderMismatch);
                }
                tx.commit().await?;
                return Ok(refund);
            }
            let mut owner =
                QueryBuilder::<Db>::new("SELECT balance FROM users WHERE NOT platform AND id = ");
            let balance = owner
                .push_bind(account)
                .push(dialect.for_update())
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account {account}")))?;
            let mut holds = QueryBuilder::<Db>::new(
                "SELECT h.amount, p.amount, p.wallet_fallback
                 FROM billing_holds h LEFT JOIN usage_pass_holds p ON p.request_id = h.id
                 WHERE h.amount IS NOT NULL AND h.account_id = ",
            );
            let held = holds
                .push_bind(account)
                .push(" AND h.expires_at > ")
                .push(dialect.unix_seconds())
                .build_query_as::<(i64, Option<i64>, Option<bool>)>()
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .filter(|(_, _, fallback)| *fallback != Some(false))
                .map(|(amount, pass_amount, _)| {
                    amount.saturating_sub(pass_amount.unwrap_or(0)).max(0)
                })
                .fold(0_i64, i64::saturating_add);
            if balance.saturating_sub(held) < order.credit_amount {
                return Err(StoreError::Invalid(
                    "available wallet balance is too low to refund this order".into(),
                ));
            }
            let now = database_seconds!(Db, &mut *tx, dialect);
            let entry = BalanceEntry {
                id: Uuid::now_v7().to_string(),
                source: "refund_hold".into(),
                amount: -order.credit_amount,
                balance_after: 0,
                created_at: now,
            };
            update_balance_in!(Db, tx, dialect, account, entry, false);
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO wallet_refunds (order_id, payment_intent, status, created_at) ",
            );
            insert
                .push_values([()], |mut row, ()| {
                    row.push_bind(order_id)
                        .push_bind(payment_intent)
                        .push_bind("pending")
                        .push_bind(now);
                })
                .build()
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(WalletRefund {
                order_id: order.id,
                account_id: account,
                payment_intent: payment_intent.to_owned(),
                provider_reference: None,
                status: "pending".into(),
                created_at: now,
                submitted_at: None,
            })
        })
    }

    /// Records a verified provider response. A failed refund restores credit once.
    pub async fn finish_wallet_refund(
        &self,
        order_id: &str,
        reference: &str,
        state: RefundState,
    ) -> Result<WalletRefund, StoreError> {
        self.settle_wallet_refund(order_id, Some(reference), state, None)
            .await
    }

    /// Finalizes or updates a provider refund. Evidence accompanies a
    /// merchant-verified classic Epay resolution or a verified Stripe release.
    pub async fn settle_wallet_refund(
        &self,
        order_id: &str,
        reference: Option<&str>,
        state: RefundState,
        evidence: Option<&str>,
    ) -> Result<WalletRefund, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let order: PaymentOrder = order_query!(Db, order_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
            let mut find = QueryBuilder::<Db>::new(REFUND_SELECT);
            let mut refund: WalletRefund = find
                .push_bind(order_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("wallet refund".into()))?;
            if refund
                .provider_reference
                .as_deref()
                .zip(reference)
                .is_some_and(|(current, received)| current != received)
            {
                return Err(StoreError::PaymentOrderMismatch);
            }
            if evidence.is_some() {
                let now = database_seconds!(Db, &mut *tx, dialect);
                if !refund.can_manually_resolve(&order.provider, now)
                    || reference.is_some()
                    || state == RefundState::Pending
                    || order.provider == "stripe" && state != RefundState::Failed
                {
                    return Err(StoreError::Invalid(
                        "this refund is not awaiting merchant verification".into(),
                    ));
                }
            }
            if refund.status == "pending"
                || order.provider == "stripe"
                    && refund.status == "succeeded"
                    && state == RefundState::Failed
            {
                if state == RefundState::Failed {
                    let entry = BalanceEntry {
                        id: Uuid::now_v7().to_string(),
                        source: "refund_release".into(),
                        amount: order.credit_amount,
                        balance_after: 0,
                        created_at: database_seconds!(Db, &mut *tx, dialect),
                    };
                    update_balance_in!(Db, tx, dialect, order.account_id, entry, false);
                }
                let mut update = QueryBuilder::<Db>::new("UPDATE wallet_refunds SET status = ");
                let reference = reference.or(refund.provider_reference.as_deref());
                update
                    .push_bind(state.key())
                    .push(", provider_reference = ")
                    .push_bind(reference)
                    .push(", resolution_evidence = ")
                    .push_bind(evidence)
                    .push(", resolved_at = ");
                if state == RefundState::Pending {
                    update.push("NULL");
                } else {
                    update.push(dialect.unix_seconds());
                }
                update
                    .push(" WHERE order_id = ")
                    .push_bind(order_id)
                    .build()
                    .execute(&mut *tx)
                    .await?;
                refund.status = state.key().to_owned();
                refund.provider_reference = reference.map(str::to_owned);
            }
            tx.commit().await?;
            Ok(refund)
        })
    }

    pub async fn due_wallet_refunds(
        &self,
        provider: &str,
        include_submitted: bool,
    ) -> Result<Vec<(String, i64)>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT r.order_id, p.account_id FROM wallet_refunds r JOIN payment_orders p ON p.id = r.order_id
                 WHERE r.status = 'pending' AND p.provider = ",
            );
            query
                .push_bind(provider)
                .push(" AND r.reconcile_after <= ")
                .push(dialect.unix_seconds());
            if !include_submitted {
                query.push(" AND r.submitted_at IS NULL");
            }
            Ok(query
                .push(" ORDER BY r.reconcile_after, r.order_id LIMIT 12")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    pub async fn claim_wallet_refund(&self, order: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE wallet_refunds SET reconcile_after = ");
            Ok(query
                .push(dialect.unix_seconds())
                .push(" + 120 WHERE status = 'pending' AND order_id = ")
                .push_bind(order)
                .push(" AND reconcile_after <= ")
                .push(dialect.unix_seconds())
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 1)
        })
    }

    /// Only one worker may send a non-idempotent Epay refund request.
    pub async fn claim_epay_refund_submission(&self, order: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE wallet_refunds SET submitted_at = ");
            Ok(query
                .push(dialect.unix_seconds())
                .push(", reconcile_after = ")
                .push(dialect.unix_seconds())
                .push(" + 20 WHERE status = 'pending' AND submitted_at IS NULL AND order_id = ")
                .push_bind(order)
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 1)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_classic_epay_and_aged_unsubmitted_stripe_refunds_allow_manual_resolution() {
        let mut refund = WalletRefund {
            order_id: "fixture".into(),
            account_id: 1,
            payment_intent: "epay:jianpay:trade".into(),
            provider_reference: None,
            status: "pending".into(),
            created_at: 10,
            submitted_at: Some(10),
        };
        assert!(!refund.can_manually_resolve("epay", 86_411));
        refund.provider_reference = Some("RF1".into());
        assert!(!refund.can_manually_resolve("epay", 86_411));
        refund.provider_reference = None;
        refund.payment_intent = "epay:classic:trade".into();
        assert!(!refund.can_manually_resolve("epay", 39));
        assert!(refund.can_manually_resolve("epay", 40));
        refund.payment_intent = "pi_test".into();
        refund.submitted_at = None;
        assert!(!refund.can_manually_resolve("stripe", 86_409));
        assert!(refund.can_manually_resolve("stripe", 86_410));
        refund.provider_reference = Some("re_exists".into());
        assert!(!refund.can_manually_resolve("stripe", 86_411));
    }
}
