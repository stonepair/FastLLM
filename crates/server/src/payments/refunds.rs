//! Platform refund operations and Stripe wallet refund reconciliation.

use std::collections::HashMap;

use fastllm_store::{RefundState, WalletRefund};

use super::{
    subscriptions::{request, valid_id},
    *,
};

const REFUND_ORDER_METADATA: &str = "fastllm_refund_order";
// Stripe may prune its idempotency keys after 24 hours.
const REFUND_RETRY_SECONDS: i64 = 23 * 3_600;

#[derive(Deserialize)]
struct Refund {
    id: String,
    payment_intent: Option<String>,
    amount: i64,
    currency: String,
    status: String,
    metadata: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct RefundList {
    data: Vec<Refund>,
    has_more: Option<bool>,
}

impl RefundList {
    fn confirms_no_refund(&self) -> bool {
        self.has_more == Some(false) && self.data.is_empty()
    }
}

impl Refund {
    fn order(&self) -> Option<&str> {
        self.metadata
            .as_ref()?
            .get(REFUND_ORDER_METADATA)
            .map(String::as_str)
    }

    fn belongs_to_another_refund(&self, order: &str) -> bool {
        self.order() != Some(order) && !matches!(self.status.as_str(), "failed" | "canceled")
    }
}

impl Stripe {
    async fn refunds(&self, intent: &str) -> Result<Vec<Refund>, AdminError> {
        Ok(self.refund_list(intent).await?.data)
    }

    async fn refund_list(&self, intent: &str) -> Result<RefundList, AdminError> {
        let mut endpoint = self
            .api_base
            .join("refunds")
            .map_err(AdminError::internal)?;
        endpoint
            .query_pairs_mut()
            .append_pair("payment_intent", intent)
            .append_pair("limit", "100");
        request(self, self.client.get(endpoint)).await
    }

    async fn refund(&self, reference: &str) -> Result<Refund, AdminError> {
        if !valid_id(reference, "re_") {
            return Err(AdminError::BadRequest(
                "invalid Stripe refund reference".into(),
            ));
        }
        let url = self
            .api_base
            .join(&format!("refunds/{reference}"))
            .map_err(AdminError::internal)?;
        let remote: Refund = request(self, self.client.get(url)).await?;
        if remote.id != reference {
            return Err(AdminError::BadGateway(
                "Stripe returned a different refund".into(),
            ));
        }
        Ok(remote)
    }
}

pub(crate) async fn admin_refund(
    admin: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, id)): Path<(i64, String)>,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    admin.require_owner()?;
    let accounts = st.accounts();
    let order = accounts
        .payment_order(account, &id)
        .await
        .map_err(store_error)?;
    if order.provider == "epay" {
        let epay = st
            .epay()
            .ok_or_else(|| AdminError::NotFound("Epay is disabled".into()))?;
        let refund = if let Some(refund) = accounts.wallet_refund(&id).await.map_err(store_error)? {
            refund
        } else {
            let refund = epay.begin_refund(&st, &order).await?;
            audit_refund(&st, &admin, &order).await;
            refund
        };
        epay.reconcile_refund(&st, &order, &refund).await?;
        let order = accounts
            .payment_order(account, &id)
            .await
            .map_err(store_error)?;
        return Ok((
            no_store(),
            Json(PaymentOrderView::from_order(order, false, false)),
        ));
    }
    let stripe = configured(&st)?;
    let refund = match accounts.wallet_refund(&id).await.map_err(store_error)? {
        Some(refund) => refund,
        None => {
            if !stripe.refunds_enabled {
                return Err(AdminError::NotFound("Stripe refunds are disabled".into()));
            }
            let reference = order
                .provider_reference
                .as_deref()
                .filter(|_| order.supports_wallet_refund())
                .ok_or_else(|| {
                    AdminError::BadRequest("only credited wallet top-ups can be refunded".into())
                })?;
            let session = stripe.session(reference).await?;
            let payment = session.update(stripe.livemode, &id)?;
            if payment.state != PaymentState::Paid
                || payment.provider_reference != reference
                || payment.is_package != order.package_id.is_some()
                || payment.is_timed
                || payment.is_subscription
                || payment.amount_cents != order.amount_cents
                || payment.currency != order.currency
            {
                return Err(AdminError::BadRequest(
                    "Stripe Checkout does not match the wallet top-up".into(),
                ));
            }
            let intent = session
                .payment_intent
                .as_deref()
                .filter(|id| valid_id(id, "pi_"))
                .ok_or_else(|| {
                    AdminError::BadGateway("Stripe Checkout is missing its payment intent".into())
                })?;
            if stripe
                .refunds(intent)
                .await?
                .iter()
                .any(|refund| refund.belongs_to_another_refund(&id))
            {
                return Err(AdminError::Conflict(
                    "this payment already has a refund in Stripe".into(),
                ));
            }
            let refund = accounts
                .begin_wallet_refund(account, &id, intent)
                .await
                .map_err(store_error)?;
            audit_refund(&st, &admin, &order).await;
            refund
        }
    };
    reconcile(&st, stripe, &order, refund).await?;
    let order = accounts
        .payment_order(account, &id)
        .await
        .map_err(store_error)?;
    Ok((
        no_store(),
        Json(PaymentOrderView::from_order(
            order,
            false,
            stripe.refunds_enabled,
        )),
    ))
}

async fn audit_refund(st: &AppState, admin: &Admin, order: &PaymentOrder) {
    crate::admin::audit(
        st, admin, "payment.refund", "payment_order", None, None,
        Some(serde_json::json!({"order_id": order.id, "account_id": order.account_id, "amount_cents": order.amount_cents, "currency": order.currency})),
    ).await;
}

pub(super) fn enabled(st: &AppState, order: &PaymentOrder) -> bool {
    match order.provider.as_str() {
        "stripe" => st.stripe().is_some_and(|stripe| stripe.refunds_enabled),
        "epay" => st.epay().is_some_and(|epay| epay.refunds_enabled(order)),
        _ => false,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveRefund {
    status: String,
    evidence: String,
}

pub(crate) async fn admin_resolve(
    admin: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, id)): Path<(i64, String)>,
    body: Result<Json<ResolveRefund>, JsonRejection>,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    admin.require_owner()?;
    let Json(body) = body.map_err(|error| AdminError::BadRequest(error.body_text()))?;
    let evidence = body.evidence.trim();
    if evidence.is_empty()
        || evidence.chars().count() > 240
        || evidence.chars().any(char::is_control)
    {
        return Err(AdminError::BadRequest(
            "provide the merchant refund record or verification note (1–240 characters)".into(),
        ));
    }
    let status = match body.status.as_str() {
        "succeeded" => RefundState::Succeeded,
        "failed" => RefundState::Failed,
        _ => return Err(AdminError::BadRequest("invalid refund resolution".into())),
    };
    let accounts = st.accounts();
    let order = accounts
        .payment_order(account, &id)
        .await
        .map_err(store_error)?;
    let refund = accounts
        .wallet_refund(&id)
        .await
        .map_err(store_error)?
        .filter(|refund| refund.can_manually_resolve(&order.provider, unix_secs()))
        .ok_or_else(|| AdminError::Conflict("this refund cannot be resolved manually".into()))?;
    if order.provider == "stripe" {
        if status != RefundState::Failed {
            return Err(AdminError::BadRequest(
                "a Stripe refund must be confirmed by Stripe".into(),
            ));
        }
        let stripe = configured(&st)?;
        let remote = stripe.refund_list(&refund.payment_intent).await?;
        if !remote.confirms_no_refund() {
            return Err(AdminError::Conflict(
                "Stripe did not confirm an empty refund history. Check the refund status.".into(),
            ));
        }
    }
    accounts
        .settle_wallet_refund(&id, None, status, Some(evidence))
        .await
        .map_err(store_error)?;
    crate::admin::audit(
        &st, &admin, "payment.refund.resolve", "payment_order", None, None,
        Some(serde_json::json!({"order_id": id, "account_id": account, "status": body.status, "evidence": evidence})),
    ).await;
    let order = accounts
        .payment_order(account, &id)
        .await
        .map_err(store_error)?;
    Ok((
        no_store(),
        Json(PaymentOrderView::from_order(order, false, false)),
    ))
}

async fn reconcile(
    st: &AppState,
    stripe: &Stripe,
    order: &PaymentOrder,
    refund: WalletRefund,
) -> Result<(), AdminError> {
    if refund.status != "pending"
        || !st
            .accounts()
            .claim_wallet_refund(&order.id)
            .await
            .map_err(store_error)?
    {
        return Ok(());
    }
    let endpoint = stripe
        .api_base
        .join("refunds")
        .map_err(AdminError::internal)?;
    let remote: Refund = if let Some(reference) = refund.provider_reference.as_deref() {
        stripe.refund(reference).await?
    } else {
        let mut refunds = stripe.refunds(&refund.payment_intent).await?;
        if let Some(index) = refunds
            .iter()
            .position(|remote| remote.order() == Some(&order.id))
        {
            refunds.swap_remove(index)
        } else {
            if refunds
                .iter()
                .any(|remote| remote.belongs_to_another_refund(&order.id))
            {
                return Err(AdminError::Conflict(
                    "this payment already has a refund in Stripe".into(),
                ));
            }
            if unix_secs().saturating_sub(refund.created_at) >= REFUND_RETRY_SECONDS {
                return Err(AdminError::Conflict(
                    "Stripe refund is still unconfirmed; verify the payment in Stripe".into(),
                ));
            }
            let key = format!("fastllm-wallet-refund-{}", order.id);
            let amount = order.amount_cents.to_string();
            request(
                stripe,
                stripe
                    .client
                    .post(endpoint)
                    .header("Idempotency-Key", key)
                    .form(&[
                        ("payment_intent", refund.payment_intent.as_str()),
                        ("amount", &amount),
                        ("metadata[fastllm_refund_order]", order.id.as_str()),
                    ]),
            )
            .await?
        }
    };
    apply(st, order, &refund, remote).await
}

async fn apply(
    st: &AppState,
    order: &PaymentOrder,
    refund: &WalletRefund,
    remote: Refund,
) -> Result<(), AdminError> {
    if !valid_id(&remote.id, "re_")
        || remote.order() != Some(order.id.as_str())
        || remote.payment_intent.as_deref() != Some(&refund.payment_intent)
        || remote.amount != order.amount_cents
        || remote.currency != order.currency
    {
        return Err(AdminError::BadGateway(
            "Stripe refund does not match the payment order".into(),
        ));
    }
    let state = match remote.status.as_str() {
        "pending" | "requires_action" => RefundState::Pending,
        "succeeded" => RefundState::Succeeded,
        "failed" | "canceled" => RefundState::Failed,
        _ => {
            return Err(AdminError::BadGateway(
                "Stripe returned an unknown refund status".into(),
            ));
        }
    };
    st.accounts()
        .finish_wallet_refund(&order.id, &remote.id, state)
        .await
        .map_err(store_error)?;
    Ok(())
}

pub(super) async fn webhook(
    st: &AppState,
    stripe: &Stripe,
    object: &serde_json::Value,
) -> Result<(), AdminError> {
    let Some(id) = object.get("metadata").and_then(|metadata| {
        metadata
            .get(REFUND_ORDER_METADATA)
            .and_then(serde_json::Value::as_str)
    }) else {
        return Ok(());
    };
    let accounts = st.accounts();
    let Some(refund) = accounts.wallet_refund(id).await.map_err(store_error)? else {
        return Ok(());
    };
    let order = accounts
        .payment_order(refund.account_id, id)
        .await
        .map_err(store_error)?;
    let reference = object
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| AdminError::BadRequest("missing Stripe refund reference".into()))?;
    let remote = stripe.refund(reference).await?;
    apply(st, &order, &refund, remote).await
}

pub(super) async fn reconcile_pending(st: &AppState) -> anyhow::Result<()> {
    let Some(stripe) = st.stripe() else {
        return Ok(());
    };
    let accounts = st.accounts();
    let orders = accounts.due_wallet_refunds("stripe", true).await?;
    stream::iter(orders)
        .for_each_concurrent(4, |(id, account)| {
            let accounts = &accounts;
            async move {
                let check = async {
                    if let Some(refund) = accounts.wallet_refund(&id).await.map_err(store_error)? {
                        let order = accounts
                            .payment_order(account, &id)
                            .await
                            .map_err(store_error)?;
                        reconcile(st, stripe, &order, refund).await?;
                    }
                    Ok::<(), AdminError>(())
                };
                match tokio::time::timeout(Duration::from_secs(90), check).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(order = id, %error, "refund reconciliation failed")
                    }
                    Err(_) => tracing::warn!(order = id, "refund reconciliation timed out"),
                }
            }
        })
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stripe_release_requires_a_complete_empty_refund_list() {
        for (response, empty) in [
            (json!({"data": [], "has_more": false}), true),
            (json!({"data": [], "has_more": true}), false),
            (json!({"data": []}), false),
            (
                json!({
                    "has_more": false,
                    "data": [{"id": "re_existing", "amount": 125, "currency": "usd", "status": "pending"}]
                }),
                false,
            ),
        ] {
            let list: RefundList = serde_json::from_value(response).unwrap();
            assert_eq!(list.confirms_no_refund(), empty);
        }
    }
}
