//! Durable payment orders. Verified payments can be retried until fulfillment succeeds.

use sqlx::{Connection, FromRow, QueryBuilder};
use uuid::Uuid;

use super::top_up_packages::PACKAGE_FIELDS;
use super::wallet::update_balance_in;
use super::{Accounts, BalanceEntry, MICRO_USD, TopUpPackage};
use crate::StoreError;
use crate::repository::{database_seconds, with_db, write_tx};

const ORDER_LIFETIME_SECS: i64 = 2 * 3_600;
const MAX_PENDING_ORDERS: i64 = 5;
// The legacy Stripe column stays readable and writable during rolling upgrades.
pub(super) const ORDER_FIELDS: &str = "id, account_id, COALESCE(charge_cny_cents, amount_cents) AS amount_cents, CASE WHEN charge_cny_cents IS NOT NULL THEN 'cny' ELSE currency END AS currency, status, provider, payment_method, provider_merchant, COALESCE(provider_reference, stripe_session) AS provider_reference, checkout_url, created_at, expires_at, credited_at, package_id, package_revision, package_name, COALESCE(credit_amount, amount_cents * 10000) AS credit_amount, valid_days, wallet_fallback, quota_reset, auto_renew, (SELECT status FROM wallet_refunds WHERE order_id = payment_orders.id) AS refund_status, confirmed_at";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentProvider {
    Stripe,
    Epay,
}

impl PaymentProvider {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Stripe => "stripe",
            Self::Epay => "epay",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CheckoutChannel<'a> {
    Stripe,
    Alipay(&'a str),
    Wechat(&'a str),
}

impl<'a> CheckoutChannel<'a> {
    fn provider(self) -> PaymentProvider {
        match self {
            Self::Stripe => PaymentProvider::Stripe,
            Self::Alipay(_) | Self::Wechat(_) => PaymentProvider::Epay,
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Stripe => "stripe",
            Self::Alipay(_) => "alipay",
            Self::Wechat(_) => "wxpay",
        }
    }

    fn merchant(self) -> Option<&'a str> {
        match self {
            Self::Stripe => None,
            Self::Alipay(merchant) | Self::Wechat(merchant) => Some(merchant),
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct PaymentOrder {
    pub id: String,
    pub account_id: i64,
    pub amount_cents: i64,
    pub credit_amount: i64,
    pub package_id: Option<String>,
    pub package_revision: Option<i64>,
    pub package_name: Option<String>,
    pub valid_days: Option<i64>,
    pub wallet_fallback: Option<bool>,
    pub quota_reset: Option<String>,
    pub auto_renew: Option<bool>,
    pub currency: String,
    pub status: String,
    pub provider: String,
    pub payment_method: String,
    pub provider_merchant: Option<String>,
    pub provider_reference: Option<String>,
    pub checkout_url: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub credited_at: Option<i64>,
    pub refund_status: Option<String>,
    pub confirmed_at: Option<i64>,
}

impl PaymentOrder {
    #[must_use]
    pub fn supports_wallet_refund(&self) -> bool {
        matches!(self.provider.as_str(), "stripe" | "epay")
            && self.status == "credited"
            && self.valid_days.is_none()
            && self.provider_reference.is_some()
    }

    fn validate_update(&self, payment: &PaymentUpdate<'_>) -> Result<(), StoreError> {
        if self.provider != payment.provider.key()
            || self.amount_cents != payment.amount_cents
            || self.package_id.is_some() != payment.is_package
            || self.valid_days.is_some() != payment.is_timed
            || self.auto_renew.unwrap_or(false) != payment.is_subscription
            || payment.is_subscription && payment.state == PaymentState::Paid
            || self.currency != payment.currency
            || self
                .provider_reference
                .as_deref()
                .is_some_and(|reference| reference != payment.provider_reference)
        {
            return Err(StoreError::PaymentOrderMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PaymentSelection<'a> {
    Custom(i64),
    Package { id: &'a str, revision: i64 },
}

impl PaymentSelection<'_> {
    fn matches(self, order: &PaymentOrder) -> bool {
        match self {
            Self::Custom(cents) => order.package_id.is_none() && cents == order.amount_cents,
            Self::Package { id, revision } => {
                order.package_id.as_deref() == Some(id) && order.package_revision == Some(revision)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentState {
    Open,
    Processing,
    Paid,
    Expired,
}

#[derive(Debug)]
pub struct PaymentUpdate<'a> {
    pub order_id: &'a str,
    pub provider: PaymentProvider,
    pub is_package: bool,
    pub is_timed: bool,
    pub is_subscription: bool,
    pub provider_reference: &'a str,
    pub amount_cents: i64,
    pub currency: &'a str,
    pub checkout_url: Option<&'a str>,
    pub state: PaymentState,
}

#[must_use]
pub fn valid_payment_amount(cents: i64) -> bool {
    (50..=99_999_999).contains(&cents)
}

macro_rules! order_query {
    ($db:ty, $id:expr) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT ");
        query
            .push($crate::billing::payment_orders::ORDER_FIELDS)
            .push(" FROM payment_orders WHERE id = ")
            .push_bind($id);
        query
    }};
}
pub(super) use order_query;

impl Accounts {
    /// Opens or replays an order under a client-generated UUID. Locking the
    /// account makes the pending-order limit consistent across service replicas.
    pub async fn open_payment_order(
        &self,
        account: i64,
        request_id: Uuid,
        selection: PaymentSelection<'_>,
    ) -> Result<PaymentOrder, StoreError> {
        self.open_checkout_order(account, request_id, selection, CheckoutChannel::Stripe)
            .await
    }

    /// Opens a checkout under the chosen provider without changing the wallet's currency.
    pub async fn open_checkout_order(
        &self,
        account: i64,
        request_id: Uuid,
        selection: PaymentSelection<'_>,
        channel: CheckoutChannel<'_>,
    ) -> Result<PaymentOrder, StoreError> {
        if let PaymentSelection::Custom(cents) = selection {
            if channel.provider() != PaymentProvider::Stripe {
                return Err(StoreError::Invalid(
                    "Alipay and WeChat Pay require a CNY package".into(),
                ));
            }
            if !valid_payment_amount(cents) {
                return Err(StoreError::Invalid(
                    "amount must be between 50 and 99999999 USD cents".into(),
                ));
            }
        }
        let request_id = request_id.to_string();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut owner = QueryBuilder::<Db>::new(
                "SELECT id FROM users WHERE NOT platform AND enabled AND id = ",
            );
            owner
                .push_bind(account)
                .push(dialect.for_update())
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account {account}")))?;

            let mut find = QueryBuilder::<Db>::new("SELECT ");
            let found: Option<PaymentOrder> = find
                .push(ORDER_FIELDS)
                .push(" FROM payment_orders WHERE account_id = ")
                .push_bind(account)
                .push(" AND request_id = ")
                .push_bind(&request_id)
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?;
            if let Some(found) = found {
                if !selection.matches(&found)
                    || found.payment_method != channel.method()
                    || found.provider_merchant.as_deref() != channel.merchant()
                {
                    return Err(StoreError::Invalid(
                        "order request is already in use with a different selection".into(),
                    ));
                }
                tx.commit().await?;
                return Ok(found);
            }

            let now = database_seconds!(Db, &mut *tx, dialect);
            let mut active = QueryBuilder::<Db>::new(
                "SELECT COUNT(*) FROM payment_orders WHERE status = 'pending' AND account_id = ",
            );
            let count = active
                .push_bind(account)
                .push(" AND expires_at > ")
                .push_bind(now)
                .build_query_scalar::<i64>()
                .fetch_one(&mut *tx)
                .await?;
            if count >= MAX_PENDING_ORDERS {
                return Err(StoreError::Invalid(
                    "finish an existing checkout before starting another one".into(),
                ));
            }
            let (cents, credit, package) = match selection {
                PaymentSelection::Custom(cents) => (cents, cents * (MICRO_USD / 100), None),
                PaymentSelection::Package { id, revision } => {
                    let mut query = QueryBuilder::<Db>::new("SELECT ");
                    let package: TopUpPackage = query
                        .push(PACKAGE_FIELDS)
                        .push(" FROM top_up_packages WHERE enabled AND id = ")
                        .push_bind(id)
                        .push(" AND revision = ")
                        .push_bind(revision)
                        .push(dialect.for_update())
                        .build_query_as()
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or(StoreError::TopUpPackageChanged)?;
                    (package.price_cents, package.credit_amount, Some(package))
                }
            };
            let charge_cny_cents = if channel.provider() == PaymentProvider::Epay {
                Some(
                    package
                        .as_ref()
                        .filter(|package| package.auto_renew != Some(true))
                        .and_then(|package| package.price_cny_cents)
                        .ok_or_else(|| {
                            StoreError::Invalid(
                                "this package is not available for a CNY payment".into(),
                            )
                        })?,
                )
            } else {
                None
            };
            let expires_at = now + ORDER_LIFETIME_SECS;
            let id = Uuid::now_v7().to_string();
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO payment_orders (id, request_id, account_id, amount_cents, currency, status, created_at, expires_at, credit_amount, package_id, package_revision, package_name, valid_days, wallet_fallback, quota_reset, auto_renew, provider, payment_method, provider_merchant, charge_cny_cents) ",
            );
            insert
                .push_values([()], |mut row, ()| {
                    row.push_bind(&id)
                        .push_bind(&request_id)
                        .push_bind(account)
                        .push_bind(cents)
                        .push_bind("usd")
                        .push_bind("pending")
                        .push_bind(now)
                        .push_bind(expires_at)
                        .push_bind(credit)
                        .push_bind(package.as_ref().map(|p| p.id.as_str()))
                        .push_bind(package.as_ref().map(|p| p.revision))
                        .push_bind(package.as_ref().map(|p| p.name.as_str()))
                        .push_bind(package.as_ref().and_then(|p| p.valid_days))
                        .push_bind(package.as_ref().and_then(|p| p.wallet_fallback))
                        .push_bind(package.as_ref().and_then(|p| p.quota_reset.as_deref()))
                        .push_bind(package.as_ref().and_then(|p| p.auto_renew))
                        .push_bind(channel.provider().key())
                        .push_bind(channel.method())
                        .push_bind(channel.merchant())
                        .push_bind(charge_cny_cents);
                })
                .build()
                .execute(&mut *tx)
                .await
                .map_err(|error| match &error {
                    sqlx::Error::Database(db) if db.is_unique_violation() => {
                        StoreError::Invalid("order ID is already in use".into())
                    }
                    _ => error.into(),
                })?;
            let order = order_query!(Db, &id)
                .build_query_as()
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(order)
        })
    }

    /// Reads a single order within its account.
    pub async fn payment_order(&self, account: i64, id: &str) -> Result<PaymentOrder, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            order_query!(Db, id)
                .push(" AND account_id = ")
                .push_bind(account)
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))
        })
    }

    /// Resolves a merchant reference under the selected provider.
    pub async fn provider_payment_order(
        &self,
        provider: PaymentProvider,
        id: &str,
    ) -> Result<PaymentOrder, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            order_query!(Db, id)
                .push(" AND provider = ")
                .push_bind(provider.key())
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))
        })
    }

    /// Hosted Epay checkouts return the provider's trade number after payment.
    pub async fn attach_epay_checkout(
        &self,
        account: i64,
        id: &str,
        url: &str,
    ) -> Result<PaymentOrder, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut update = QueryBuilder::<Db>::new("UPDATE payment_orders SET checkout_url = ");
            update
                .push_bind(url)
                .push(
                    " WHERE status = 'pending' AND provider = 'epay' AND checkout_url IS NULL
                    AND confirmed_at IS NULL
                    AND account_id = ",
                )
                .push_bind(account)
                .push(" AND id = ")
                .push_bind(id)
                .push(" AND expires_at > ")
                .push(dialect.unix_seconds())
                .build()
                .execute(&mut *tx)
                .await?;
            let order = order_query!(Db, id)
                .push(" AND account_id = ")
                .push_bind(account)
                .push(" AND provider = 'epay'")
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
            tx.commit().await?;
            Ok(order)
        })
    }

    /// Lists an account's most recent payment orders.
    pub async fn payment_orders(&self, account: i64) -> Result<Vec<PaymentOrder>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            Ok(query
                .push(ORDER_FIELDS)
                .push(" FROM payment_orders WHERE account_id = ")
                .push_bind(account)
                .push(" ORDER BY created_at DESC, id DESC LIMIT 100")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Records authoritative payment verification before attempting fulfillment.
    /// A failed credit transaction leaves a visible order for reconciliation.
    pub async fn record_confirmed_payment(
        &self,
        payment: &PaymentUpdate<'_>,
    ) -> Result<(), StoreError> {
        if payment.state != PaymentState::Paid {
            return Ok(());
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let order: PaymentOrder = order_query!(Db, payment.order_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
            order.validate_update(payment)?;
            if order.status != "credited" && order.confirmed_at.is_none() {
                let mut query =
                    QueryBuilder::<Db>::new("UPDATE payment_orders SET confirmed_at = ");
                query
                    .push(dialect.unix_seconds())
                    .push(", status = 'pending', checkout_url = NULL, provider_reference = ")
                    .push_bind(payment.provider_reference)
                    .push(", stripe_session = ")
                    .push_bind(
                        (payment.provider == PaymentProvider::Stripe)
                            .then_some(payment.provider_reference),
                    )
                    .push(" WHERE id = ")
                    .push_bind(&order.id)
                    .build()
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Applies a payment result already authenticated by its provider adapter.
    /// The order, wallet balance and receipt are updated in one transaction.
    pub async fn apply_payment_update(
        &self,
        payment: PaymentUpdate<'_>,
    ) -> Result<PaymentOrder, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let order: PaymentOrder = order_query!(Db, payment.order_id)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))?;
            order.validate_update(&payment)?;
            if order.status == "credited"
                || order.status == "expired" && payment.state != PaymentState::Paid
                || order.confirmed_at.is_some() && payment.state != PaymentState::Paid
                // Processing clears the URL. A stale open response must not restore it.
                || payment.state == PaymentState::Open
                    && order.provider_reference.is_some()
                    && order.checkout_url.is_none()
            {
                tx.commit().await?;
                return Ok(order);
            }

            let (status, credited_at) = match payment.state {
                PaymentState::Paid => {
                    let now = database_seconds!(Db, &mut *tx, dialect);
                    if let Some(days) = order.valid_days {
                        let mut owner = QueryBuilder::<Db>::new(
                            "SELECT id FROM users WHERE NOT platform AND id = ",
                        );
                        owner
                            .push_bind(order.account_id)
                            .push(dialect.for_update())
                            .build_query_scalar::<i64>()
                            .fetch_optional(&mut *tx)
                            .await?
                            .ok_or_else(|| {
                                StoreError::NotFound(format!("account {}", order.account_id))
                            })?;
                        let mut grant = QueryBuilder::<Db>::new(
                            "INSERT INTO usage_passes (id, account_id, name, credit_amount, remaining, wallet_fallback, expires_at, starts_at, quota_reset) ",
                        );
                        grant
                            .push_values([()], |mut row, ()| {
                                row.push_bind(&order.id)
                                    .push_bind(order.account_id)
                                    .push_bind(
                                        order.package_name.as_deref().unwrap_or("Usage pass"),
                                    )
                                    .push_bind(order.credit_amount)
                                    .push_bind(order.credit_amount)
                                    .push_bind(order.wallet_fallback.unwrap_or(false))
                                    .push_bind(now + days * 86_400)
                                    .push_bind(now)
                                    .push_bind(order.quota_reset.as_deref());
                            })
                            .build()
                            .execute(&mut *tx)
                            .await?;
                    } else {
                        let entry = BalanceEntry {
                            id: order.id.clone(),
                            source: "payment".into(),
                            amount: order.credit_amount,
                            balance_after: 0,
                            created_at: now,
                        };
                        update_balance_in!(Db, tx, dialect, order.account_id, entry, false);
                    }
                    ("credited", Some(now))
                }
                PaymentState::Expired => ("expired", None),
                PaymentState::Open | PaymentState::Processing => ("pending", None),
            };
            let url = if payment.state == PaymentState::Open {
                payment.checkout_url.or(order.checkout_url.as_deref())
            } else {
                None
            };
            let mut update = QueryBuilder::<Db>::new("UPDATE payment_orders SET status = ");
            update
                .push_bind(status)
                .push(", credited_at = ")
                .push_bind(credited_at)
                .push(", provider_reference = ")
                .push_bind(payment.provider_reference)
                .push(", stripe_session = ")
                .push_bind(
                    (payment.provider == PaymentProvider::Stripe)
                        .then_some(payment.provider_reference),
                )
                .push(", checkout_url = ")
                .push_bind(url)
                .push(" WHERE id = ")
                .push_bind(&order.id)
                .build()
                .execute(&mut *tx)
                .await?;
            let order = order_query!(Db, &order.id)
                .build_query_as()
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(order)
        })
    }

    /// Pending orders with an upstream object that can be checked without opening a checkout.
    pub async fn due_payment_orders(
        &self,
        provider: PaymentProvider,
    ) -> Result<Vec<(String, i64)>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, account_id FROM payment_orders WHERE status = 'pending' AND provider = ",
            );
            query
                .push_bind(provider.key())
                .push(" AND reconcile_after <= ")
                .push(dialect.unix_seconds());
            if provider == PaymentProvider::Epay {
                // Old hosted links have no upstream expiry API. Callbacks and manual checks
                // can still settle them after they leave the automatic polling window.
                query
                    .push(" AND (confirmed_at IS NOT NULL OR expires_at > ")
                    .push(dialect.unix_seconds())
                    .push(" - 86400)");
            }
            Ok(query
                .push(
                    " AND (provider_reference IS NOT NULL OR stripe_session IS NOT NULL OR checkout_url IS NOT NULL OR EXISTS (
                    SELECT 1 FROM wallet_subscriptions WHERE order_id = payment_orders.id
                )) ORDER BY reconcile_after, id LIMIT 24",
                )
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Claims a polling slot using database time. If the worker exits, the slot becomes due again.
    pub async fn claim_payment_reconciliation(&self, id: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE payment_orders SET reconcile_after = ");
            Ok(query
                .push(dialect.unix_seconds())
                .push(" + CASE WHEN provider = 'epay' AND expires_at <= ")
                .push(dialect.unix_seconds())
                .push(" THEN 3600 ELSE 120 END WHERE status = 'pending' AND id = ")
                .push_bind(id)
                .push(" AND reconcile_after <= ")
                .push(dialect.unix_seconds())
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
    #![allow(clippy::unwrap_used)]

    use super::super::RefundState;
    use super::*;
    use crate::{AccountKind, NetworkStore, Role, SecretKey, Store};

    async fn restore_legacy_order_shape(accounts: &Accounts, id: &str) -> Result<(), StoreError> {
        with_db!(&accounts.pool, |Db, conn, _dialect| {
            let mut update = QueryBuilder::<Db>::new(
                "UPDATE payment_orders SET credit_amount = NULL, provider_reference = NULL WHERE id = ",
            );
            update.push_bind(id).build().execute(&mut *conn).await?;
            Ok(())
        })
    }

    async fn set_refund_test_hold(
        accounts: &Accounts,
        account: i64,
        live: bool,
    ) -> Result<(), StoreError> {
        with_db!(&accounts.pool, |Db, conn, dialect| {
            let mut clear = QueryBuilder::<Db>::new("DELETE FROM billing_holds WHERE id = ");
            clear
                .push_bind("refund-test")
                .build()
                .execute(&mut *conn)
                .await?;
            if live {
                let mut hold = QueryBuilder::<Db>::new(
                    "INSERT INTO billing_holds (id, account_id, amount, expires_at) ",
                );
                hold.push_values([()], |mut row, ()| {
                    row.push_bind("refund-test")
                        .push_bind(account)
                        .push_bind(2_000_001_i64)
                        .push(dialect.unix_seconds())
                        .push_unseparated(" + 120");
                })
                .build()
                .execute(&mut *conn)
                .await?;
            }
            Ok(())
        })
    }

    async fn exercise_orders(writer: Accounts, peer: Accounts) {
        let account = writer
            .create_account("payment-test", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        let id = Uuid::now_v7();
        let (a, b) = tokio::join!(
            writer.open_payment_order(account, id, PaymentSelection::Custom(125)),
            peer.open_payment_order(account, id, PaymentSelection::Custom(125)),
        );
        let order = a.unwrap();
        assert_eq!(order.id, b.unwrap().id);
        assert_ne!(order.id, id.to_string());
        assert!(
            writer
                .open_payment_order(account, id, PaymentSelection::Custom(150))
                .await
                .is_err()
        );
        assert!(writer.delete_user(account).await.is_err());
        assert!(
            peer.due_payment_orders(PaymentProvider::Stripe)
                .await
                .unwrap()
                .is_empty()
        );
        restore_legacy_order_shape(&writer, &order.id)
            .await
            .unwrap();
        assert_eq!(
            peer.payment_order(account, &order.id)
                .await
                .unwrap()
                .credit_amount,
            1_250_000
        );
        let session = |state, amount, sid| PaymentUpdate {
            order_id: &order.id,
            is_package: false,
            is_timed: false,
            is_subscription: false,
            provider: PaymentProvider::Stripe,
            provider_reference: sid,
            amount_cents: amount,
            currency: "usd",
            checkout_url: None,
            state,
        };
        assert!(
            writer
                .apply_payment_update(session(PaymentState::Paid, 124, "cs_one"))
                .await
                .is_err()
        );
        assert_eq!(
            writer
                .payment_order(account, &order.id)
                .await
                .unwrap()
                .status,
            "pending"
        );
        writer
            .apply_payment_update(session(PaymentState::Open, 125, "cs_one"))
            .await
            .unwrap();
        // A replica on the previous version only populates stripe_session.
        restore_legacy_order_shape(&writer, &order.id)
            .await
            .unwrap();
        assert_eq!(
            peer.due_payment_orders(PaymentProvider::Stripe)
                .await
                .unwrap(),
            vec![(order.id.clone(), account)]
        );
        let (a, b) = tokio::join!(
            writer.claim_payment_reconciliation(&order.id),
            peer.claim_payment_reconciliation(&order.id),
        );
        assert_ne!(a.unwrap(), b.unwrap());
        assert!(
            peer.due_payment_orders(PaymentProvider::Stripe)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            peer.apply_payment_update(session(PaymentState::Paid, 125, "cs_different"))
                .await
                .is_err()
        );
        let (a, b) = tokio::join!(
            writer.apply_payment_update(session(PaymentState::Paid, 125, "cs_one")),
            peer.apply_payment_update(session(PaymentState::Paid, 125, "cs_one")),
        );
        assert_eq!(a.unwrap().status, "credited");
        assert_eq!(b.unwrap().status, "credited");
        assert_eq!(
            writer
                .apply_payment_update(session(PaymentState::Expired, 125, "cs_one"))
                .await
                .unwrap()
                .status,
            "credited"
        );
        let balances = peer.balance_entries(account).await.unwrap();
        assert_eq!(balances.len(), 1);
        assert_eq!(balances[0].id, order.id);
        assert_eq!(balances[0].source, "payment");
        assert_eq!(balances[0].balance_after, 1_250_000);
        assert_eq!(peer.payment_orders(account).await.unwrap().len(), 1);

        let input = super::super::TopUpPackageInput {
            name: "Starter".into(),
            price_cents: 125,
            price_cny_cents: None,
            credit_amount: 2_000_000,
            enabled: true,
            valid_days: None,
            wallet_fallback: None,
            quota_reset: None,
            auto_renew: None,
        };
        let offer = writer.save_top_up_package(None, &input).await.unwrap();
        assert!(
            peer.top_up_packages(false)
                .await
                .unwrap()
                .iter()
                .any(|package| package.id == offer.id)
        );
        let choice = PaymentSelection::Package {
            id: &offer.id,
            revision: offer.revision,
        };
        let request = Uuid::now_v7();
        let order = peer
            .open_payment_order(account, request, choice)
            .await
            .unwrap();
        let changed = super::super::TopUpPackageInput {
            name: "Replacement".into(),
            price_cents: 300,
            price_cny_cents: None,
            credit_amount: 4_000_000,
            enabled: false,
            valid_days: None,
            wallet_fallback: None,
            quota_reset: None,
            auto_renew: None,
        };
        let saved = writer
            .save_top_up_package(Some((&offer.id, offer.revision)), &changed)
            .await
            .unwrap();
        assert_eq!(saved.revision, offer.revision + 1);
        assert!(
            peer.top_up_packages(false)
                .await
                .unwrap()
                .iter()
                .all(|package| package.id != offer.id)
        );
        assert!(matches!(
            writer
                .open_payment_order(account, Uuid::now_v7(), choice)
                .await,
            Err(StoreError::TopUpPackageChanged)
        ));
        assert!(matches!(
            writer
                .open_payment_order(
                    account,
                    Uuid::now_v7(),
                    PaymentSelection::Package {
                        id: &offer.id,
                        revision: saved.revision,
                    }
                )
                .await,
            Err(StoreError::TopUpPackageChanged)
        ));
        let replay = writer
            .open_payment_order(account, request, choice)
            .await
            .unwrap();
        assert_eq!(replay.id, order.id);
        assert_eq!(
            (replay.amount_cents, replay.credit_amount),
            (125, 2_000_000)
        );
        assert_eq!(replay.package_name.as_deref(), Some("Starter"));
        assert!(matches!(
            writer
                .apply_payment_update(PaymentUpdate {
                    order_id: &order.id,
                    is_package: false,
                    is_timed: false,
                    is_subscription: false,
                    provider: PaymentProvider::Stripe,
                    provider_reference: "cs_package",
                    amount_cents: 125,
                    currency: "usd",
                    checkout_url: None,
                    state: PaymentState::Paid,
                })
                .await,
            Err(StoreError::PaymentOrderMismatch)
        ));
        for db in [&writer, &peer] {
            assert_eq!(
                db.apply_payment_update(PaymentUpdate {
                    order_id: &order.id,
                    is_package: true,
                    is_timed: false,
                    is_subscription: false,
                    provider: PaymentProvider::Stripe,
                    provider_reference: "cs_package",
                    amount_cents: 125,
                    currency: "usd",
                    checkout_url: None,
                    state: PaymentState::Paid,
                })
                .await
                .unwrap()
                .status,
                "credited"
            );
        }
        let entries = peer.balance_entries(account).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].amount, entries[0].balance_after),
            (2_000_000, 3_250_000)
        );
        let first_order = &entries[1].id;
        set_refund_test_hold(&writer, account, true).await.unwrap();
        assert!(matches!(
            writer
                .begin_wallet_refund(account, first_order, "pi_first")
                .await,
            Err(StoreError::Invalid(_))
        ));
        assert!(peer.wallet_refund(first_order).await.unwrap().is_none());
        set_refund_test_hold(&writer, account, false).await.unwrap();
        let (a, b) = tokio::join!(
            writer.begin_wallet_refund(account, first_order, "pi_first"),
            peer.begin_wallet_refund(account, first_order, "pi_first"),
        );
        assert_eq!(a.unwrap().order_id, b.unwrap().order_id);
        assert_eq!(peer.user(account).await.unwrap().balance, 2_000_000);
        assert!(writer.delete_user(account).await.is_err());
        let (a, b) = tokio::join!(
            writer.finish_wallet_refund(first_order, "re_first", RefundState::Failed),
            peer.finish_wallet_refund(first_order, "re_first", RefundState::Failed),
        );
        assert_eq!(a.unwrap().status, "failed");
        assert_eq!(b.unwrap().status, "failed");
        assert_eq!(peer.user(account).await.unwrap().balance, 3_250_000);
        writer
            .begin_wallet_refund(account, &order.id, "pi_package")
            .await
            .unwrap();
        writer
            .finish_wallet_refund(&order.id, "re_package", RefundState::Succeeded)
            .await
            .unwrap();
        assert_eq!(peer.user(account).await.unwrap().balance, 1_250_000);
        assert_eq!(
            peer.payment_order(account, &order.id)
                .await
                .unwrap()
                .refund_status
                .as_deref(),
            Some("succeeded")
        );

        let cny_input = super::super::TopUpPackageInput {
            price_cny_cents: Some(Some(6800)),
            ..input
        };
        let cny_offer = writer.save_top_up_package(None, &cny_input).await.unwrap();
        let choice = PaymentSelection::Package {
            id: &cny_offer.id,
            revision: cny_offer.revision,
        };
        let request = Uuid::now_v7();
        let order = writer
            .open_checkout_order(account, request, choice, CheckoutChannel::Alipay("fixture"))
            .await
            .unwrap();
        assert_eq!((order.amount_cents, order.credit_amount), (6800, 2_000_000));
        assert_eq!(order.currency, "cny");
        assert!(matches!(
            peer.open_checkout_order(account, request, choice, CheckoutChannel::Wechat("fixture"))
                .await,
            Err(StoreError::Invalid(_))
        ));
        writer
            .attach_epay_checkout(account, &order.id, "https://fixture.example/submit.php")
            .await
            .unwrap();
        assert_eq!(
            peer.due_payment_orders(PaymentProvider::Epay)
                .await
                .unwrap(),
            vec![(order.id.clone(), account)]
        );
        let payment = |currency| PaymentUpdate {
            order_id: &order.id,
            provider: PaymentProvider::Epay,
            is_package: true,
            is_timed: false,
            is_subscription: false,
            provider_reference: "epay_fixture_trade",
            amount_cents: 6800,
            currency,
            checkout_url: None,
            state: PaymentState::Paid,
        };
        assert!(matches!(
            peer.apply_payment_update(payment("usd")).await,
            Err(StoreError::PaymentOrderMismatch)
        ));
        writer
            .record_confirmed_payment(&payment("cny"))
            .await
            .unwrap();
        let pending = peer.payment_ops_order(&order.id).await.unwrap();
        assert_eq!(pending.status, "paid_uncredited");
        assert!(
            peer.attach_epay_checkout(account, &order.id, "https://fixture.example/submit.php")
                .await
                .unwrap()
                .checkout_url
                .is_none()
        );
        assert_eq!(
            peer.payment_alert_counts().await.unwrap().paid_uncredited,
            1
        );
        let (matches, more) = peer
            .payment_ops_orders(&crate::PaymentOpsFilter {
                account: Some(account),
                method: Some("alipay"),
                issue: Some("paid_uncredited"),
                keyword: Some("epay_fixture"),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!more);
        assert_eq!(matches[0].id, order.id);
        let (a, b) = tokio::join!(
            writer.apply_payment_update(payment("cny")),
            peer.apply_payment_update(payment("cny")),
        );
        assert_eq!(a.unwrap().status, "credited");
        assert_eq!(b.unwrap().status, "credited");
        assert_eq!(peer.user(account).await.unwrap().balance, 3_250_000);
        assert_eq!(
            peer.payment_alert_counts().await.unwrap().paid_uncredited,
            0
        );
        writer
            .begin_wallet_refund(account, &order.id, "epay:classic:epay_fixture_trade")
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            writer.claim_epay_refund_submission(&order.id),
            peer.claim_epay_refund_submission(&order.id)
        );
        assert_ne!(a.unwrap(), b.unwrap());
        assert!(matches!(
            writer
                .settle_wallet_refund(&order.id, None, RefundState::Failed, Some("too soon"))
                .await,
            Err(StoreError::Invalid(_))
        ));
        let aged: Result<(), StoreError> = Box::pin(async {
            with_db!(&writer.pool, |Db, conn, dialect| {
                let mut query = QueryBuilder::<Db>::new("UPDATE wallet_refunds SET created_at = ");
                query
                    .push(dialect.unix_seconds())
                    .push(" - 86401, submitted_at = ")
                    .push(dialect.unix_seconds())
                    .push(" - 31 WHERE order_id = ")
                    .push_bind(&order.id)
                    .build()
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .await;
        aged.unwrap();
        assert_eq!(peer.payment_alert_counts().await.unwrap().stale_refunds, 1);
        writer
            .settle_wallet_refund(
                &order.id,
                None,
                RefundState::Succeeded,
                Some("Merchant refund receipt RF1"),
            )
            .await
            .unwrap();
        assert_eq!(peer.payment_alert_counts().await.unwrap().stale_refunds, 0);
        let settled = peer.payment_ops_order(&order.id).await.unwrap();
        assert_eq!(
            settled.refund_evidence.as_deref(),
            Some("Merchant refund receipt RF1")
        );
        assert!(matches!(
            peer.settle_wallet_refund(&order.id, None, RefundState::Failed, Some("duplicate"))
                .await,
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(peer.user(account).await.unwrap().balance, 1_250_000);
        let now = fastllm_core::clock::unix_secs();
        let totals = peer
            .payment_cash_totals(now - 120, now + 120)
            .await
            .unwrap();
        assert_eq!(totals.len(), 2);
        assert_eq!(
            (
                &*totals[0].currency,
                totals[0].collected_cents,
                totals[0].refunded_cents
            ),
            ("cny", 6800, 6800)
        );
        assert_eq!(
            (
                &*totals[1].currency,
                totals[1].collected_cents,
                totals[1].refunded_cents
            ),
            ("usd", 250, 125)
        );
        let export = peer
            .payment_cash_export(now - 120, now + 120)
            .await
            .unwrap();
        assert_eq!(export.len(), 5);
        assert!(
            export
                .iter()
                .any(|row| row.order_id == order.id && row.kind == "refund" && !row.date_inferred)
        );
        let held = writer
            .open_payment_order(account, Uuid::now_v7(), PaymentSelection::Custom(125))
            .await
            .unwrap();
        writer
            .apply_payment_update(PaymentUpdate {
                order_id: &held.id,
                provider: PaymentProvider::Stripe,
                is_package: false,
                is_timed: false,
                is_subscription: false,
                provider_reference: "cs_release",
                amount_cents: 125,
                currency: "usd",
                checkout_url: None,
                state: PaymentState::Paid,
            })
            .await
            .unwrap();
        writer
            .begin_wallet_refund(account, &held.id, "pi_release")
            .await
            .unwrap();
        let age_stripe: Result<(), StoreError> = Box::pin(async {
            with_db!(&writer.pool, |Db, conn, dialect| {
                let mut query = QueryBuilder::<Db>::new("UPDATE wallet_refunds SET created_at = ");
                query
                    .push(dialect.unix_seconds())
                    .push(" - 86401 WHERE order_id = ")
                    .push_bind(&held.id)
                    .build()
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .await;
        age_stripe.unwrap();
        assert!(matches!(
            writer
                .settle_wallet_refund(&held.id, None, RefundState::Succeeded, Some("invalid"))
                .await,
            Err(StoreError::Invalid(_))
        ));
        let proof = Some("Verified no refund record in Stripe");
        let (a, b) = tokio::join!(
            writer.settle_wallet_refund(&held.id, None, RefundState::Failed, proof),
            peer.settle_wallet_refund(&held.id, None, RefundState::Failed, proof)
        );
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(peer.user(account).await.unwrap().balance, 2_500_000);
        assert_eq!(peer.payment_alert_counts().await.unwrap().stale_refunds, 0);
        writer.delete_user(account).await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_payment_orders() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        Box::pin(exercise_orders(store.accounts(), store.accounts())).await;
    }

    async fn network_orders(env: &str) {
        let url = std::env::var(env).unwrap();
        NetworkStore::migrate(&url).await.unwrap();
        let a = NetworkStore::open(&url).await.unwrap();
        let b = NetworkStore::open(&url).await.unwrap();
        Box::pin(exercise_orders(a.accounts(), b.accounts())).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn postgres_payment_orders() {
        network_orders("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable MySQL database"]
    async fn mysql_payment_orders() {
        network_orders("FASTLLM_TEST_MYSQL_URL").await;
    }
}
