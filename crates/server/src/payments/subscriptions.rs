//! Stripe Billing lifecycle and invoice-backed usage grants.

use std::collections::HashMap;

use fastllm_store::{SubscriptionInvoice, SubscriptionUpdate, WalletSubscription};
use serde::de::DeserializeOwned;

use super::*;

pub(super) const SESSION_METADATA: &str = "fastllm_wallet_subscription_order";
pub(super) const ORDER_METADATA: &str = "fastllm_subscription_order";
const STRIPE_VERSION: &str = "2025-06-30.basil";

#[derive(Deserialize)]
struct Subscription {
    id: String,
    livemode: bool,
    status: String,
    cancel_at_period_end: bool,
    latest_invoice: Option<String>,
    metadata: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Invoice {
    id: String,
    livemode: bool,
    currency: String,
    amount_due: i64,
    amount_paid: i64,
    status: String,
    billing_reason: Option<String>,
    status_transitions: Option<InvoiceTransitions>,
    parent: Option<InvoiceParent>,
    lines: InvoiceLines,
}

#[derive(Deserialize)]
struct InvoiceTransitions {
    paid_at: Option<i64>,
}

#[derive(Deserialize)]
struct InvoiceParent {
    subscription_details: Option<InvoiceSubscription>,
}

#[derive(Deserialize)]
struct InvoiceSubscription {
    subscription: String,
    #[serde(default)]
    metadata: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct InvoiceLines {
    data: Vec<InvoiceLine>,
    has_more: bool,
}

#[derive(Deserialize)]
struct InvoiceLine {
    amount: i64,
    period: InvoicePeriod,
}

#[derive(Deserialize)]
struct InvoicePeriod {
    start: i64,
    end: i64,
}

pub(super) fn valid_id(id: &str, prefix: &str) -> bool {
    id.len() <= 255
        && id.strip_prefix(prefix).is_some_and(|tail| {
            !tail.is_empty()
                && tail
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
        })
}

fn mismatch() -> AdminError {
    AdminError::BadRequest("Stripe Billing data does not match the subscription".into())
}

enum SubscriptionAction {
    Read,
    EndOfCycle,
    CancelNow,
}

pub(super) async fn request<T: DeserializeOwned>(
    stripe: &Stripe,
    request: reqwest::RequestBuilder,
) -> Result<T, AdminError> {
    let response = request
        .bearer_auth(&stripe.secret_key)
        .header("Stripe-Version", STRIPE_VERSION)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| {
            tracing::warn!(status = ?error.status(), "Stripe API request failed");
            AdminError::BadGateway("could not complete the Stripe request".into())
        })?;
    response
        .json()
        .await
        .map_err(|_| AdminError::BadGateway("Stripe returned an invalid API response".into()))
}

async fn subscription(
    stripe: &Stripe,
    id: &str,
    action: SubscriptionAction,
) -> Result<Subscription, AdminError> {
    if !valid_id(id, "sub_") {
        return Err(mismatch());
    }
    let endpoint = stripe
        .api_base
        .join(&format!("subscriptions/{id}"))
        .map_err(AdminError::internal)?;
    let query = match action {
        SubscriptionAction::Read => stripe.client.get(endpoint),
        SubscriptionAction::EndOfCycle => stripe
            .client
            .post(endpoint)
            .form(&[("cancel_at_period_end", "true")]),
        SubscriptionAction::CancelNow => stripe.client.delete(endpoint),
    };
    let sub: Subscription = request(stripe, query).await?;
    if sub.id != id || sub.livemode != stripe.livemode {
        return Err(mismatch());
    }
    Ok(sub)
}

async fn invoice(stripe: &Stripe, id: &str) -> Result<Invoice, AdminError> {
    if !valid_id(id, "in_") {
        return Err(mismatch());
    }
    let endpoint = stripe
        .api_base
        .join(&format!("invoices/{id}"))
        .map_err(AdminError::internal)?;
    let invoice: Invoice = request(stripe, stripe.client.get(endpoint)).await?;
    if invoice.id != id || invoice.livemode != stripe.livemode {
        return Err(mismatch());
    }
    Ok(invoice)
}

impl Invoice {
    fn reference(&self) -> Option<(&str, &str)> {
        let details = self.parent.as_ref()?.subscription_details.as_ref()?;
        let order = details.metadata.as_ref()?.get(ORDER_METADATA)?;
        Some((&details.subscription, order))
    }

    fn cycle(&self, sub: &Subscription, order: &str) -> Result<Option<&InvoiceLine>, AdminError> {
        if self.reference() != Some((&sub.id, order)) {
            return Err(mismatch());
        }
        if !matches!(
            self.billing_reason.as_deref(),
            Some("subscription_create" | "subscription_cycle")
        ) {
            return Ok(None);
        }
        let [line] = self.lines.data.as_slice() else {
            return Err(mismatch());
        };
        if self.lines.has_more || line.amount <= 0 || line.amount != self.amount_due {
            return Err(mismatch());
        }
        Ok(Some(line))
    }
}

async fn persist(
    st: &AppState,
    sub: &Subscription,
    order: &str,
    bill: Option<&Invoice>,
    failed: bool,
) -> Result<(), AdminError> {
    if sub.metadata.get(ORDER_METADATA).map(String::as_str) != Some(order) {
        return Err(mismatch());
    }
    let mut grant = None;
    let mut failed_cycle = None;
    if let Some(bill) = bill
        && let Some(line) = bill.cycle(sub, order)?
    {
        if bill.status == "paid" {
            if bill.amount_paid != line.amount {
                return Err(mismatch());
            }
            grant = Some(SubscriptionInvoice {
                id: &bill.id,
                amount_cents: bill.amount_paid,
                currency: &bill.currency,
                period_start: line.period.start,
                period_end: line.period.end,
                paid_at: bill
                    .status_transitions
                    .as_ref()
                    .and_then(|state| state.paid_at),
            });
        } else if failed && bill.status == "open" {
            failed_cycle = Some(line.period.start);
        }
    }
    st.accounts()
        .sync_wallet_subscription(
            &SubscriptionUpdate {
                order_id: order,
                stripe_id: &sub.id,
                status: &sub.status,
                cancel_at_period_end: sub.cancel_at_period_end,
                failed_cycle,
            },
            grant.as_ref(),
        )
        .await
        .map_err(|error| match error {
            StoreError::PaymentOrderMismatch => mismatch(),
            StoreError::NotFound(ref target) if target != "payment order" => {
                AdminError::internal(error)
            }
            other => store_error(other),
        })
}

async fn sync_latest(
    st: &AppState,
    stripe: &Stripe,
    sub: &Subscription,
    order: &str,
) -> Result<(), AdminError> {
    let latest = match &sub.latest_invoice {
        Some(id) => Some(invoice(stripe, id).await?),
        None => None,
    };
    persist(st, sub, order, latest.as_ref(), false).await
}

pub(super) async fn reconcile(
    st: &AppState,
    stripe: &Stripe,
    order: &str,
    id: &str,
) -> Result<(), AdminError> {
    let sub = subscription(stripe, id, SubscriptionAction::Read).await?;
    sync_latest(st, stripe, &sub, order).await
}

pub(super) async fn webhook(
    st: &AppState,
    stripe: &Stripe,
    kind: &str,
    object: &serde_json::Value,
) -> Result<(), AdminError> {
    let id = || {
        object
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(mismatch)
    };
    match kind {
        "invoice.paid" | "invoice.payment_failed" => {
            let bill = invoice(stripe, id()?).await?;
            let Some((subscription_id, order)) = bill.reference() else {
                return Ok(());
            };
            let sub = subscription(stripe, subscription_id, SubscriptionAction::Read).await?;
            persist(
                st,
                &sub,
                order,
                Some(&bill),
                kind == "invoice.payment_failed",
            )
            .await
        }
        "customer.subscription.created"
        | "customer.subscription.updated"
        | "customer.subscription.deleted"
            if object
                .get("metadata")
                .and_then(|m| m.get(ORDER_METADATA))
                .is_some() =>
        {
            let sub = subscription(stripe, id()?, SubscriptionAction::Read).await?;
            if let Some(order) = sub.metadata.get(ORDER_METADATA) {
                sync_latest(st, stripe, &sub, order).await?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SubscriptionView {
    order_id: String,
    package_name: String,
    amount_cents: i64,
    valid_days: i64,
    status: String,
    cancel_at_period_end: bool,
    paid_through: i64,
    failed_since: Option<i64>,
}

impl From<WalletSubscription> for SubscriptionView {
    fn from(sub: WalletSubscription) -> Self {
        Self {
            order_id: sub.order_id,
            package_name: sub.package_name,
            amount_cents: sub.amount_cents,
            valid_days: sub.valid_days,
            status: sub.status,
            cancel_at_period_end: sub.cancel_at_period_end,
            paid_through: sub.paid_through,
            failed_since: sub.failed_since,
        }
    }
}

pub(crate) async fn wallet_cancel(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(order): Path<String>,
) -> Result<(HeaderMap, Json<SubscriptionView>), AdminError> {
    me.require(PortalAction::ManageSettings)?;
    cancel(&st, me.account, &order).await
}

pub(crate) async fn admin_cancel(
    admin: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, order)): Path<(i64, String)>,
) -> Result<(HeaderMap, Json<SubscriptionView>), AdminError> {
    admin.require_owner()?;
    cancel(&st, account, &order).await
}

pub(super) async fn cancel(
    st: &AppState,
    account: i64,
    order: &str,
) -> Result<(HeaderMap, Json<SubscriptionView>), AdminError> {
    let stripe = configured(st)?;
    let find = || async {
        st.accounts()
            .wallet_subscription(account, order)
            .await
            .map_err(store_error)?
            .ok_or_else(|| AdminError::NotFound("subscription not found".into()))
    };
    let current = find().await?;
    let remote = subscription(stripe, &current.stripe_id, SubscriptionAction::Read).await?;
    if remote.metadata.get(ORDER_METADATA).map(String::as_str) != Some(order) {
        return Err(mismatch());
    }
    let remote = if matches!(remote.status.as_str(), "canceled" | "incomplete_expired") {
        remote
    } else if current.paid_through <= unix_secs()
        && matches!(remote.status.as_str(), "past_due" | "unpaid" | "incomplete")
    {
        subscription(stripe, &current.stripe_id, SubscriptionAction::CancelNow).await?
    } else if !remote.cancel_at_period_end {
        subscription(stripe, &current.stripe_id, SubscriptionAction::EndOfCycle).await?
    } else {
        remote
    };
    sync_latest(st, stripe, &remote, order).await?;
    Ok((no_store(), Json(find().await?.into())))
}
