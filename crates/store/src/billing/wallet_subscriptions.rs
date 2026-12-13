//! Stripe subscription state and idempotent grants from paid recurring invoices.

use sqlx::{Connection, FromRow, QueryBuilder};
use uuid::Uuid;

use super::{Accounts, PaymentOrder, PaymentProvider, payment_orders::ORDER_FIELDS};
use crate::{
    StoreError,
    repository::{database_seconds, with_db, write_tx},
};

#[derive(Debug, FromRow)]
pub struct WalletSubscription {
    pub order_id: String,
    pub stripe_id: String,
    pub package_name: String,
    pub amount_cents: i64,
    pub valid_days: i64,
    pub status: String,
    pub cancel_at_period_end: bool,
    pub paid_through: i64,
    pub failed_since: Option<i64>,
}

#[derive(Debug)]
pub struct SubscriptionUpdate<'a> {
    pub order_id: &'a str,
    pub stripe_id: &'a str,
    pub status: &'a str,
    pub cancel_at_period_end: bool,
    pub failed_cycle: Option<i64>,
}

#[derive(Debug)]
pub struct SubscriptionInvoice<'a> {
    pub id: &'a str,
    pub amount_cents: i64,
    pub currency: &'a str,
    pub period_start: i64,
    pub period_end: i64,
    pub paid_at: Option<i64>,
}

const SUB_QUERY: &str =
    "SELECT s.order_id, s.stripe_id, p.package_name, p.amount_cents, p.valid_days,
        s.status, s.cancel_at_period_end, s.paid_through, s.failed_since
     FROM wallet_subscriptions s JOIN payment_orders p ON p.id = s.order_id
     WHERE s.account_id = ";

macro_rules! original_order {
    ($db:ty, $tx:ident, $dialect:ident, $state:ident) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT ");
        let order: PaymentOrder = query
            .push(ORDER_FIELDS)
            .push(" FROM payment_orders WHERE id = ")
            .push_bind($state.order_id)
            .push($dialect.for_update())
            .build_query_as()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
        if order.provider != PaymentProvider::Stripe.key() || order.auto_renew != Some(true) {
            return Err(StoreError::PaymentOrderMismatch);
        }
        order
    }};
}

macro_rules! sync_state {
    ($db:ty, $tx:ident, $dialect:ident, $order:ident, $state:ident) => {{
        let mut find = QueryBuilder::<$db>::new(
            "SELECT stripe_id, status, paid_through FROM wallet_subscriptions WHERE order_id = ",
        );
        if let Some((stripe_id, status, paid_through)) = find.push_bind(&$order.id)
            .push($dialect.for_update()).build_query_as::<(String, String, i64)>()
            .fetch_optional(&mut *$tx).await?
        {
            if stripe_id != $state.stripe_id {
                return Err(StoreError::PaymentOrderMismatch);
            }
            // A delayed webhook cannot reopen a terminal Stripe subscription.
            if !matches!(status.as_str(), "canceled" | "incomplete_expired") {
                let mut update = QueryBuilder::<$db>::new("UPDATE wallet_subscriptions SET status = ");
                update.push_bind($state.status).push(", cancel_at_period_end = ")
                    .push_bind($state.cancel_at_period_end);
                if let Some(cycle) = $state.failed_cycle.filter(|cycle| *cycle >= paid_through) {
                    // A late failure for an older cycle must not hide a newer unpaid cycle.
                    update.push(", failed_since = CASE WHEN failed_since IS NULL OR failed_since < ")
                        .push_bind(cycle).push(" THEN ").push_bind(cycle).push(" ELSE failed_since END");
                }
                update.push(" WHERE order_id = ").push_bind(&$order.id)
                    .build().execute(&mut *$tx).await?;
            }
        } else {
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO wallet_subscriptions (order_id, account_id, stripe_id, status, cancel_at_period_end, failed_since) ",
            );
            insert.push_values([()], |mut row, ()| {
                row.push_bind(&$order.id).push_bind($order.account_id)
                    .push_bind($state.stripe_id).push_bind($state.status)
                    .push_bind($state.cancel_at_period_end).push_bind($state.failed_cycle);
            }).build().execute(&mut *$tx).await?;
        }
    }};
}

impl Accounts {
    /// Lists subscriptions associated with the account.
    pub async fn wallet_subscriptions(
        &self,
        account: i64,
    ) -> Result<Vec<WalletSubscription>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(SUB_QUERY);
            Ok(query
                .push_bind(account)
                .push(" ORDER BY p.created_at DESC, p.id DESC LIMIT 100")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Reads an account's subscription by its original checkout order.
    pub async fn wallet_subscription(
        &self,
        account: i64,
        order: &str,
    ) -> Result<Option<WalletSubscription>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(SUB_QUERY);
            Ok(query
                .push_bind(account)
                .push(" AND s.order_id = ")
                .push_bind(order)
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?)
        })
    }

    /// Saves provider state and, if supplied, atomically issues a paid cycle.
    /// Stripe invoice IDs and the subscription's billing window both deduplicate fulfillment.
    pub async fn sync_wallet_subscription(
        &self,
        state: &SubscriptionUpdate<'_>,
        invoice: Option<&SubscriptionInvoice<'_>>,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let order = original_order!(Db, tx, dialect, state);
            let mut owner =
                QueryBuilder::<Db>::new("SELECT id FROM users WHERE NOT platform AND id = ");
            owner
                .push_bind(order.account_id)
                .push(dialect.for_update())
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account {}", order.account_id)))?;
            sync_state!(Db, tx, dialect, order, state);
            let Some(invoice) = invoice else {
                if matches!(state.status, "canceled" | "incomplete_expired")
                    && order.status == "pending"
                {
                    let mut expire = QueryBuilder::<Db>::new(
                        "UPDATE payment_orders SET status = 'expired', checkout_url = NULL WHERE id = ",
                    );
                    expire
                        .push_bind(&order.id)
                        .build()
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                return Ok(());
            };
            let days = order.valid_days.ok_or(StoreError::PaymentOrderMismatch)?;
            if invoice.currency != order.currency
                || invoice.amount_cents != order.amount_cents
                || invoice.period_start < order.created_at
                || invoice.period_end.checked_sub(invoice.period_start) != Some(days * 86_400)
            {
                return Err(StoreError::PaymentOrderMismatch);
            }
            let mut seen = QueryBuilder::<Db>::new(
                "SELECT stripe_invoice, stripe_subscription, period_start FROM wallet_subscription_invoices WHERE stripe_invoice = ",
            );
            if let Some((id, subscription, start)) = seen
                .push_bind(invoice.id)
                .push(" OR (stripe_subscription = ")
                .push_bind(state.stripe_id)
                .push(" AND period_start = ")
                .push_bind(invoice.period_start)
                .push(")")
                .build_query_as::<(String, String, i64)>()
                .fetch_optional(&mut *tx)
                .await?
            {
                if id != invoice.id
                    || subscription != state.stripe_id
                    || start != invoice.period_start
                {
                    return Err(StoreError::PaymentOrderMismatch);
                }
                tx.commit().await?;
                return Ok(());
            }
            let id = Uuid::now_v7().to_string();
            let mut grant = QueryBuilder::<Db>::new(
                "INSERT INTO usage_passes (id, account_id, name, credit_amount, remaining, wallet_fallback, expires_at, starts_at, quota_reset) ",
            );
            grant
                .push_values([()], |mut row, ()| {
                    row.push_bind(&id)
                        .push_bind(order.account_id)
                        .push_bind(order.package_name.as_deref().unwrap_or("Usage pass"))
                        .push_bind(order.credit_amount)
                        .push_bind(order.credit_amount)
                        .push_bind(order.wallet_fallback.unwrap_or(false))
                        .push_bind(invoice.period_end)
                        .push_bind(invoice.period_start)
                        .push_bind(order.quota_reset.as_deref());
                })
                .build()
                .execute(&mut *tx)
                .await?;
            let now = database_seconds!(Db, &mut *tx, dialect);
            let mut receipt = QueryBuilder::<Db>::new(
                "INSERT INTO wallet_subscription_invoices (stripe_invoice, stripe_subscription, pass_id, period_start, period_end, paid_at) ",
            );
            receipt
                .push_values([()], |mut row, ()| {
                    row.push_bind(invoice.id)
                        .push_bind(state.stripe_id)
                        .push_bind(&id)
                        .push_bind(invoice.period_start)
                        .push_bind(invoice.period_end)
                        .push_bind(invoice.paid_at.unwrap_or(now));
                })
                .build()
                .execute(&mut *tx)
                .await?;
            let mut update = QueryBuilder::<Db>::new(
                "UPDATE wallet_subscriptions SET paid_through = CASE WHEN paid_through < ",
            );
            update
                .push_bind(invoice.period_end)
                .push(" THEN ")
                .push_bind(invoice.period_end)
                .push(" ELSE paid_through END, failed_since = CASE WHEN failed_since < ")
                .push_bind(invoice.period_end)
                .push(" THEN NULL ELSE failed_since END WHERE order_id = ")
                .push_bind(&order.id)
                .build()
                .execute(&mut *tx)
                .await?;
            let mut order_update = QueryBuilder::<Db>::new(
                "UPDATE payment_orders SET status = 'credited', checkout_url = NULL, credited_at = ",
            );
            order_update
                .push_bind(now)
                .push(" WHERE status <> 'credited' AND id = ")
                .push_bind(&order.id)
                .build()
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{
        AccountKind, NetworkStore, PaymentSelection, Role, SecretKey, Store, TopUpPackageInput,
    };

    async fn exercise_subscriptions(writer: Accounts, peer: Accounts) {
        let account = writer
            .create_account(
                "wallet-subscription-test",
                Role::User,
                AccountKind::Personal,
            )
            .await
            .unwrap();
        let package = writer
            .save_top_up_package(
                None,
                &TopUpPackageInput {
                    name: "Recurring pass".into(),
                    price_cents: 125,
                    price_cny_cents: None,
                    credit_amount: 2_000_000,
                    enabled: true,
                    valid_days: Some(1),
                    wallet_fallback: Some(false),
                    quota_reset: Some("day".into()),
                    auto_renew: Some(true),
                },
            )
            .await
            .unwrap();
        let order = writer
            .open_payment_order(
                account,
                Uuid::now_v7(),
                PaymentSelection::Package {
                    id: &package.id,
                    revision: package.revision,
                },
            )
            .await
            .unwrap();
        let stripe_id = format!("sub_{}", order.id);
        let invoice = |id, start| SubscriptionInvoice {
            id,
            amount_cents: order.amount_cents,
            currency: &order.currency,
            period_start: start,
            period_end: start + 86_400,
            paid_at: None,
        };
        let active = SubscriptionUpdate {
            order_id: &order.id,
            stripe_id: &stripe_id,
            status: "active",
            cancel_at_period_end: false,
            failed_cycle: None,
        };
        let first = invoice("in_first", order.created_at);
        let (a, b) = tokio::join!(
            writer.sync_wallet_subscription(&active, Some(&first)),
            peer.sync_wallet_subscription(&active, Some(&first)),
        );
        a.unwrap();
        b.unwrap();
        assert_eq!(peer.usage_passes(account).await.unwrap().len(), 1);
        assert_eq!(
            peer.payment_order(account, &order.id).await.unwrap().status,
            "credited"
        );
        assert!(matches!(
            writer
                .sync_wallet_subscription(&active, Some(&invoice("in_duplicate", order.created_at)))
                .await,
            Err(StoreError::PaymentOrderMismatch)
        ));

        let renewal = invoice("in_renewal", first.period_end);
        for cycle in [renewal.period_end, renewal.period_start] {
            writer
                .sync_wallet_subscription(
                    &SubscriptionUpdate {
                        status: "past_due",
                        failed_cycle: Some(cycle),
                        ..active
                    },
                    None,
                )
                .await
                .unwrap();
        }
        peer.sync_wallet_subscription(&active, Some(&renewal))
            .await
            .unwrap();
        let sub = writer
            .wallet_subscriptions(account)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(sub.paid_through, renewal.period_end);
        assert_eq!(sub.failed_since, Some(renewal.period_end));
        assert_eq!(writer.usage_passes(account).await.unwrap().len(), 2);
        assert!(writer.delete_user(account).await.is_err());
    }

    #[tokio::test]
    async fn sqlite_wallet_subscriptions() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        exercise_subscriptions(store.accounts(), store.accounts()).await;
    }

    async fn network_subscriptions(env: &str) {
        let url = std::env::var(env).unwrap();
        NetworkStore::migrate(&url).await.unwrap();
        let writer = NetworkStore::open(&url).await.unwrap();
        let peer = NetworkStore::open(&url).await.unwrap();
        exercise_subscriptions(writer.accounts(), peer.accounts()).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn postgres_wallet_subscriptions() {
        network_subscriptions("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable MySQL database"]
    async fn mysql_wallet_subscriptions() {
        network_subscriptions("FASTLLM_TEST_MYSQL_URL").await;
    }
}
