//! Platform payment orders, exception queues and cash movement export.

use std::{collections::HashMap, fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use fastllm_core::{
    access::{Area, PlatformRole},
    clock::unix_secs,
};
use fastllm_store::{PaymentAlertCounts, PaymentCashTotal, PaymentOpsFilter, PaymentOpsOrder};
use serde::Serialize;
use uuid::Uuid;

use super::{Admin, AdminError, query_params, reports::csv_field, store_error};
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(super) struct PaymentOperationsOrder {
    id: String,
    account_id: i64,
    account_name: Option<String>,
    method: String,
    currency: String,
    status: String,
    amount_cents: i64,
    credit_amount: i64,
    package_name: Option<String>,
    created_at: i64,
    expires_at: i64,
    confirmed_at: Option<i64>,
    credited_at: Option<i64>,
    provider_reference: Option<String>,
    refund_status: Option<String>,
    refund_reference: Option<String>,
    refund_created_at: Option<i64>,
    refund_submitted_at: Option<i64>,
    refund_resolved_at: Option<i64>,
    refund_evidence: Option<String>,
}

impl From<PaymentOpsOrder> for PaymentOperationsOrder {
    fn from(row: PaymentOpsOrder) -> Self {
        Self {
            id: row.id,
            account_id: row.account_id,
            account_name: row.account_name,
            method: row.method,
            currency: row.currency,
            status: row.status,
            amount_cents: row.amount_cents,
            credit_amount: row.credit_amount,
            package_name: row.package_name,
            created_at: row.created_at,
            expires_at: row.expires_at,
            confirmed_at: row.confirmed_at,
            credited_at: row.credited_at,
            provider_reference: row.provider_reference,
            refund_status: row.refund_status,
            refund_reference: row.refund_reference,
            refund_created_at: row.refund_created_at,
            refund_submitted_at: row.refund_submitted_at,
            refund_resolved_at: row.refund_resolved_at,
            refund_evidence: row.refund_evidence,
        }
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(super) struct PaymentOperationsPage {
    orders: Vec<PaymentOperationsOrder>,
    has_more: bool,
    paid_uncredited: i64,
    stale_refunds: i64,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(super) struct PaymentOperationsDetail {
    order: PaymentOperationsOrder,
    can_refresh: bool,
    can_refund: bool,
    can_check_refund: bool,
    can_resolve_refund: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(super) struct PaymentCashSummary {
    currency: String,
    collected_cents: i64,
    refunded_cents: i64,
    pending_orders: i64,
    pending_refunds: i64,
}

impl From<PaymentCashTotal> for PaymentCashSummary {
    fn from(row: PaymentCashTotal) -> Self {
        Self {
            currency: row.currency,
            collected_cents: row.collected_cents,
            refunded_cents: row.refunded_cents,
            pending_orders: row.pending_orders,
            pending_refunds: row.pending_refunds,
        }
    }
}

fn get_num(params: &HashMap<String, String>, name: &str) -> Result<Option<i64>, AdminError> {
    params
        .get(name)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .parse::<i64>()
                .ok()
                .filter(|value| *value >= 0)
                .ok_or_else(|| AdminError::BadRequest(format!("invalid {name}")))
        })
        .transpose()
}

fn field<'a>(
    params: &'a HashMap<String, String>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<&'a str>, AdminError> {
    let value = params
        .get(name)
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    if value.is_some_and(|value| !allowed.contains(&value)) {
        return Err(AdminError::BadRequest(format!("invalid {name}")));
    }
    Ok(value)
}

fn no_store() -> HeaderMap {
    HeaderMap::from_iter([(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))])
}

pub(super) async fn orders(
    who: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(raw): RawQuery,
) -> Result<(HeaderMap, Json<PaymentOperationsPage>), AdminError> {
    who.require(Area::Accounts, true)?;
    let params = query_params(raw.as_deref());
    let keyword = params
        .get("q")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());
    if keyword.is_some_and(|value| value.len() > 255) {
        return Err(AdminError::BadRequest(
            "the order search is too long".into(),
        ));
    }
    let filter = PaymentOpsFilter {
        keyword,
        account: get_num(&params, "account")?,
        method: field(&params, "method", &["stripe", "alipay", "wxpay"])?,
        status: field(
            &params,
            "status",
            &["pending", "credited", "expired", "paid_uncredited"],
        )?,
        issue: field(&params, "issue", &["paid_uncredited", "stale_refund"])?,
        offset: get_num(&params, "offset")?.unwrap_or(0),
    };
    let accounts = st.accounts();
    let (
        (orders, has_more),
        PaymentAlertCounts {
            paid_uncredited,
            stale_refunds,
        },
    ) = tokio::try_join!(
        accounts.payment_ops_orders(&filter),
        accounts.payment_alert_counts()
    )
    .map_err(store_error)?;
    Ok((
        no_store(),
        Json(PaymentOperationsPage {
            orders: orders
                .into_iter()
                .map(|mut row| {
                    row.refund_evidence = None;
                    row.into()
                })
                .collect(),
            has_more,
            paid_uncredited,
            stale_refunds,
        }),
    ))
}

pub(super) async fn order(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<(HeaderMap, Json<PaymentOperationsDetail>), AdminError> {
    who.require(Area::Accounts, true)?;
    let id = Uuid::parse_str(&id)
        .map_err(|_| AdminError::BadRequest("invalid payment order ID".into()))?
        .to_string();
    let accounts = st.accounts();
    let mut row = accounts.payment_ops_order(&id).await.map_err(store_error)?;
    let order = accounts
        .payment_order(row.account_id, &id)
        .await
        .map_err(store_error)?;
    let (can_refresh, can_refund, can_check_refund) =
        crate::payments::payment_ops_actions(&st, &order, row.refund_submitted_at.is_some());
    let owner = who.role == PlatformRole::Owner;
    if !owner {
        row.refund_evidence = None;
    }
    let can_resolve_refund = if owner && row.refund_status.as_deref() == Some("pending") {
        (order.provider != "stripe" || st.stripe().is_some())
            && accounts
                .wallet_refund(&id)
                .await
                .map_err(store_error)?
                .is_some_and(|refund| refund.can_manually_resolve(&order.provider, unix_secs()))
    } else {
        false
    };
    Ok((
        no_store(),
        Json(PaymentOperationsDetail {
            order: row.into(),
            can_refresh,
            can_refund: owner && can_refund,
            can_check_refund: owner && can_check_refund,
            can_resolve_refund,
        }),
    ))
}

pub(super) async fn cash(
    who: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(raw): RawQuery,
) -> Result<Response, AdminError> {
    who.require(Area::Accounts, true)?;
    let params = query_params(raw.as_deref());
    let to = get_num(&params, "to")?.unwrap_or_else(unix_secs);
    let from = get_num(&params, "from")?.unwrap_or_else(|| to.saturating_sub(30 * 86_400));
    if from >= to {
        return Err(AdminError::BadRequest(
            "the report start must precede its end".into(),
        ));
    }
    let accounts = st.accounts();
    if params.get("format").is_some_and(|format| format == "csv") {
        let rows = accounts
            .payment_cash_export(from, to)
            .await
            .map_err(store_error)?;
        let mut csv = String::from(
            "\u{feff}order_id,account_id,method,currency,activity,amount_minor,timestamp_utc,provider_reference,date_inferred\r\n",
        );
        for row in rows {
            let _ = writeln!(
                &mut csv,
                "{},{},{},{},{},{},{},{},{}\r",
                csv_field(&row.order_id),
                row.account_id,
                csv_field(&row.method),
                csv_field(&row.currency),
                csv_field(&row.kind),
                row.amount_cents,
                row.at,
                csv_field(row.reference.as_deref().unwrap_or_default()),
                row.date_inferred,
            );
        }
        let mut headers = no_store();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/csv; charset=utf-8"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"payment-cash.csv\""),
        );
        return Ok((headers, csv).into_response());
    }
    let rows: Vec<PaymentCashSummary> = accounts
        .payment_cash_totals(from, to)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok((no_store(), Json(rows)).into_response())
}
