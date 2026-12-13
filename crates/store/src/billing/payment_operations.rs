//! Cross-account payment operations and cash activity reports.

use sqlx::{FromRow, QueryBuilder};

use super::Accounts;
use crate::{StoreError, query::Dialect, repository::with_db};

const ORDER_PAGE: i64 = 50;
const CASH_EXPORT_LIMIT: usize = 10_000;

#[derive(Debug, Default)]
pub struct PaymentOpsFilter<'a> {
    pub keyword: Option<&'a str>,
    pub account: Option<i64>,
    pub method: Option<&'a str>,
    pub status: Option<&'a str>,
    pub issue: Option<&'a str>,
    pub offset: i64,
}

#[derive(Debug, FromRow)]
pub struct PaymentOpsOrder {
    pub id: String,
    pub account_id: i64,
    pub account_name: Option<String>,
    pub method: String,
    pub currency: String,
    pub status: String,
    pub amount_cents: i64,
    pub credit_amount: i64,
    pub package_name: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub confirmed_at: Option<i64>,
    pub credited_at: Option<i64>,
    pub provider_reference: Option<String>,
    pub refund_status: Option<String>,
    pub refund_reference: Option<String>,
    pub refund_created_at: Option<i64>,
    pub refund_submitted_at: Option<i64>,
    pub refund_resolved_at: Option<i64>,
    pub refund_evidence: Option<String>,
}

#[derive(Debug, FromRow)]
pub struct PaymentAlertCounts {
    pub paid_uncredited: i64,
    pub stale_refunds: i64,
}

#[derive(Debug, FromRow)]
pub struct PaymentCashRow {
    pub order_id: String,
    pub account_id: i64,
    pub method: String,
    pub currency: String,
    pub kind: String,
    pub amount_cents: i64,
    pub at: i64,
    pub reference: Option<String>,
    pub date_inferred: bool,
}

#[derive(Debug, FromRow)]
pub struct PaymentCashTotal {
    pub currency: String,
    pub collected_cents: i64,
    pub refunded_cents: i64,
    pub pending_orders: i64,
    pub pending_refunds: i64,
}

const ORDER_SELECT: &str =
    "SELECT p.id, p.account_id, u.name AS account_name, p.payment_method AS method,
        CASE WHEN p.charge_cny_cents IS NULL THEN p.currency ELSE 'cny' END AS currency,
        COALESCE(p.charge_cny_cents, p.amount_cents) AS amount_cents,
        COALESCE(p.credit_amount, p.amount_cents * 10000) AS credit_amount,
        p.package_name, p.created_at, p.expires_at, p.confirmed_at, p.credited_at,
        COALESCE(p.provider_reference, p.stripe_session) AS provider_reference,
        r.status AS refund_status, r.provider_reference AS refund_reference,
        r.created_at AS refund_created_at, r.submitted_at AS refund_submitted_at,
        r.resolved_at AS refund_resolved_at, r.resolution_evidence AS refund_evidence,
        CASE WHEN p.status <> 'credited' AND p.confirmed_at IS NOT NULL THEN 'paid_uncredited'
             WHEN p.status = 'pending' AND p.expires_at <= ";

macro_rules! order_rows {
    ($db:ty, $dialect:expr) => {{
        let mut rows = QueryBuilder::<$db>::new("WITH order_rows AS (");
        rows.push(ORDER_SELECT).push($dialect.unix_seconds()).push(
            " AND (p.provider = 'epay' OR COALESCE(p.provider_reference, p.stripe_session) IS NULL)
                THEN 'expired' ELSE p.status END AS status
             FROM payment_orders p LEFT JOIN users u ON p.account_id = u.id
             LEFT JOIN wallet_refunds r ON p.id = r.order_id) SELECT * FROM order_rows WHERE ",
        );
        rows
    }};
}

const CASH_ROWS: &str =
    "WITH cash_rows AS (
       SELECT p.id AS order_id, p.account_id, p.payment_method AS method,
          CASE WHEN p.charge_cny_cents IS NULL THEN p.currency ELSE 'cny' END AS currency,
          'payment' AS kind, COALESCE(p.charge_cny_cents, p.amount_cents) AS amount_cents,
          COALESCE(p.confirmed_at, p.credited_at) AS at,
          COALESCE(p.provider_reference, p.stripe_session) AS reference, FALSE AS date_inferred
       FROM payment_orders p
       WHERE NOT COALESCE(p.auto_renew, FALSE) AND (p.credited_at IS NOT NULL OR p.confirmed_at IS NOT NULL)
       UNION ALL
       SELECT p.id, p.account_id, p.payment_method, p.currency, 'subscription', p.amount_cents,
          COALESCE(i.paid_at, i.period_start), i.stripe_invoice,
          CASE WHEN i.paid_at IS NULL THEN TRUE ELSE FALSE END
       FROM wallet_subscription_invoices i JOIN wallet_subscriptions s ON s.stripe_id = i.stripe_subscription
       JOIN payment_orders p ON p.id = s.order_id
       UNION ALL
       SELECT p.id, p.account_id, p.payment_method,
          CASE WHEN p.charge_cny_cents IS NULL THEN p.currency ELSE 'cny' END, 'refund',
          COALESCE(p.charge_cny_cents, p.amount_cents), COALESCE(r.resolved_at, r.created_at),
          r.provider_reference, CASE WHEN r.resolved_at IS NULL THEN TRUE ELSE FALSE END
       FROM wallet_refunds r JOIN payment_orders p ON p.id = r.order_id WHERE r.status = 'succeeded'
       UNION ALL
       SELECT p.id, p.account_id, p.payment_method,
          CASE WHEN p.charge_cny_cents IS NULL THEN p.currency ELSE 'cny' END, 'pending_order',
          COALESCE(p.charge_cny_cents, p.amount_cents), p.created_at,
          COALESCE(p.provider_reference, p.stripe_session), FALSE
       FROM payment_orders p WHERE p.status = 'pending' AND p.confirmed_at IS NULL AND p.expires_at > ";

macro_rules! cash_rows {
    ($db:ty, $dialect:expr) => {{
        let mut rows = QueryBuilder::<$db>::new(CASH_ROWS);
        rows.push($dialect.unix_seconds()).push(
            " UNION ALL
            SELECT p.id, p.account_id, p.payment_method,
               CASE WHEN p.charge_cny_cents IS NULL THEN p.currency ELSE 'cny' END, 'pending_refund',
               COALESCE(p.charge_cny_cents, p.amount_cents), r.created_at, r.provider_reference, FALSE
            FROM wallet_refunds r JOIN payment_orders p ON p.id = r.order_id WHERE r.status = 'pending'
            ) ",
        );
        rows
    }};
}

impl Accounts {
    pub async fn payment_ops_orders(
        &self,
        filter: &PaymentOpsFilter<'_>,
    ) -> Result<(Vec<PaymentOpsOrder>, bool), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut rows = order_rows!(Db, dialect);
            rows.push("1 = 1");
            if let Some(keyword) = filter.keyword {
                let literal = format!(
                    "{}%",
                    keyword
                        .replace('!', "!!")
                        .replace('%', "!%")
                        .replace('_', "!_")
                );
                rows.push(" AND (id LIKE ")
                    .push_bind(literal.clone())
                    .push(" ESCAPE '!' OR provider_reference LIKE ")
                    .push_bind(literal)
                    .push(" ESCAPE '!' OR refund_reference = ")
                    .push_bind(keyword)
                    .push(
                        " OR EXISTS (SELECT 1 FROM wallet_subscription_invoices i
                       JOIN wallet_subscriptions s ON s.stripe_id = i.stripe_subscription
                       WHERE s.order_id = order_rows.id AND i.stripe_invoice = ",
                    )
                    .push_bind(keyword)
                    .push("))");
            }
            if let Some(account) = filter.account {
                rows.push(" AND account_id = ").push_bind(account);
            }
            if let Some(method) = filter.method {
                rows.push(" AND method = ").push_bind(method);
            }
            if let Some(status) = filter.status {
                rows.push(" AND status = ").push_bind(status);
            }
            match filter.issue {
                Some("paid_uncredited") => {
                    rows.push(" AND status = 'paid_uncredited'");
                }
                Some("stale_refund") => {
                    rows.push(" AND refund_status = 'pending' AND refund_created_at <= ")
                        .push(dialect.unix_seconds())
                        .push(" - 86400");
                }
                _ => {}
            }
            let mut page = rows
                .push(" ORDER BY created_at DESC, id DESC LIMIT ")
                .push_bind(ORDER_PAGE + 1)
                .push(" OFFSET ")
                .push_bind(filter.offset)
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?;
            let next = page.len() > ORDER_PAGE as usize;
            page.truncate(ORDER_PAGE as usize);
            Ok((page, next))
        })
    }

    pub async fn payment_ops_order(&self, id: &str) -> Result<PaymentOpsOrder, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut rows = order_rows!(Db, dialect);
            rows.push("id = ")
                .push_bind(id)
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| StoreError::NotFound("payment order".into()))
        })
    }

    pub async fn payment_alert_counts(&self) -> Result<PaymentAlertCounts, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT (SELECT COUNT(*) FROM payment_orders WHERE status <> 'credited' AND confirmed_at IS NOT NULL) AS paid_uncredited,
                    (SELECT COUNT(*) FROM wallet_refunds WHERE status = 'pending' AND created_at <= ",
            );
            Ok(query
                .push(dialect.unix_seconds())
                .push(" - 86400) AS stale_refunds")
                .build_query_as()
                .fetch_one(&mut *conn)
                .await?)
        })
    }

    pub async fn payment_cash_totals(
        &self,
        from: i64,
        to: i64,
    ) -> Result<Vec<PaymentCashTotal>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let amount_type = match dialect {
                Dialect::Mysql => "SIGNED",
                _ => "BIGINT",
            };
            let mut rows = cash_rows!(Db, dialect);
            Ok(rows.push("SELECT currency, CAST(SUM(CASE WHEN kind IN ('payment','subscription') THEN amount_cents ELSE 0 END) AS ")
                .push(amount_type).push(") AS collected_cents,
                CAST(SUM(CASE WHEN kind = 'refund' THEN amount_cents ELSE 0 END) AS ")
                .push(amount_type).push(") AS refunded_cents,
                COUNT(CASE WHEN kind = 'pending_order' THEN 1 END) AS pending_orders,
                COUNT(CASE WHEN kind = 'pending_refund' THEN 1 END) AS pending_refunds
                FROM cash_rows WHERE at >= ").push_bind(from).push(" AND at < ").push_bind(to)
                .push(" GROUP BY currency ORDER BY currency").build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    pub async fn payment_cash_export(
        &self,
        from: i64,
        to: i64,
    ) -> Result<Vec<PaymentCashRow>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut rows = cash_rows!(Db, dialect);
            let result: Vec<_> = rows
                .push("SELECT * FROM cash_rows WHERE at >= ")
                .push_bind(from)
                .push(" AND at < ")
                .push_bind(to)
                .push(" ORDER BY at DESC, order_id DESC, kind, reference LIMIT 10001")
                .build_query_as::<PaymentCashRow>()
                .fetch_all(&mut *conn)
                .await?;
            if result.len() > CASH_EXPORT_LIMIT {
                return Err(StoreError::Invalid(
                    "export exceeds 10000 rows; select a shorter date range".into(),
                ));
            }
            Ok(result)
        })
    }
}
