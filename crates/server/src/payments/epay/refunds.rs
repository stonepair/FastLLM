//! Full Epay refunds. Classic Epay does not promise a refund idempotency key.

use fastllm_store::{RefundState, WalletRefund};

use super::*;

#[derive(Clone, Copy)]
pub(super) enum RefundProtocol {
    Classic,
    Jianpay,
}

impl RefundProtocol {
    fn reservation_prefix(self) -> &'static str {
        match self {
            Self::Classic => "epay:classic:",
            Self::Jianpay => "epay:jianpay:",
        }
    }
}

impl Epay {
    pub(in crate::payments) fn refunds_enabled(&self, order: &PaymentOrder) -> bool {
        self.refund_protocol.is_some() && self.matches(order)
    }

    pub(in crate::payments) fn can_query_refund(&self) -> bool {
        matches!(self.refund_protocol, Some(RefundProtocol::Jianpay))
    }

    pub(in crate::payments) async fn begin_refund(
        &self,
        st: &AppState,
        order: &PaymentOrder,
    ) -> Result<WalletRefund, AdminError> {
        let Some(protocol) = self
            .refund_protocol
            .filter(|_| self.matches(order) && order.supports_wallet_refund())
        else {
            return Err(AdminError::BadRequest(
                "Epay refunds are unavailable for this order".into(),
            ));
        };
        let trade = self.paid_order(order).await?.ok_or_else(mismatch)?;
        if order.provider_reference.as_deref() != Some(trade.as_str()) {
            return Err(mismatch());
        }
        st.accounts()
            .begin_wallet_refund(
                order.account_id,
                &order.id,
                &format!("{}{trade}", protocol.reservation_prefix()),
            )
            .await
            .map_err(store_error)
    }

    async fn refund_request(
        &self,
        action: &str,
        fields: &[(&str, &str)],
    ) -> Result<Value, AdminError> {
        let failed = || {
            AdminError::BadGateway(
                "Epay refund result is unconfirmed. Check the merchant portal before resolving it."
                    .into(),
            )
        };
        let mut endpoint = self.base.join("api.php").map_err(AdminError::internal)?;
        endpoint.query_pairs_mut().append_pair("act", action);
        let mut form = vec![
            ("pid", self.merchant_id.as_str()),
            ("key", self.merchant_key.as_str()),
        ];
        form.extend_from_slice(fields);
        let mut response = self
            .client
            .post(endpoint)
            .form(&form)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| failed())?;
        read_json(&mut response).await.map_err(|_| failed())
    }

    pub(in crate::payments) async fn reconcile_refund(
        &self,
        st: &AppState,
        order: &PaymentOrder,
        refund: &WalletRefund,
    ) -> Result<(), AdminError> {
        if refund.status != "pending" || !self.refunds_enabled(order) {
            return Ok(());
        }
        let Some(protocol) = self.refund_protocol else {
            return Ok(());
        };
        let accounts = st.accounts();
        let trade = refund
            .payment_intent
            .strip_prefix(protocol.reservation_prefix())
            .or_else(|| {
                refund
                    .payment_intent
                    .strip_prefix("epay:")
                    .filter(|id| !id.contains(':'))
            })
            .filter(|trade| order.provider_reference.as_deref() == Some(*trade) && token(trade))
            .ok_or_else(mismatch)?;
        let merchant_order = order.id.replace('-', "");
        let amount = format!(
            "{}.{:02}",
            order.amount_cents / 100,
            order.amount_cents % 100
        );
        let submit = refund.submitted_at.is_none()
            && accounts
                .claim_epay_refund_submission(&order.id)
                .await
                .map_err(store_error)?;
        let (reference, status) = match (protocol, submit) {
            (RefundProtocol::Classic, false) => return Ok(()),
            (RefundProtocol::Classic, true) => {
                let result = self
                    .refund_request("refund", &[("trade_no", trade), ("money", &amount)])
                    .await?;
                if scalar(&result["code"]) != "1"
                    || result
                        .get("status")
                        .is_some_and(|status| scalar(status) != "REFUND_SUCCESS")
                {
                    return Err(AdminError::BadGateway("Epay refund result is unconfirmed. Check the merchant portal before resolving it.".into()));
                }
                (None, RefundState::Succeeded)
            }
            (RefundProtocol::Jianpay, submit) => {
                if !submit
                    && !accounts
                        .claim_wallet_refund(&order.id)
                        .await
                        .map_err(store_error)?
                {
                    return Ok(());
                }
                let result = if submit {
                    self.refund_request(
                        "refund_create",
                        &[
                            ("trade_no", trade),
                            ("refund_no", &merchant_order),
                            ("money", &amount),
                        ],
                    )
                    .await?
                } else {
                    self.refund_request("refund_query", &[("refund_no", &merchant_order)])
                        .await?
                };
                let (reference, status) = verify_jianpay_refund(
                    &result,
                    &self.merchant_id,
                    &merchant_order,
                    trade,
                    order.amount_cents,
                )?;
                (Some(reference), status)
            }
        };
        accounts
            .settle_wallet_refund(&order.id, reference.as_deref(), status, None)
            .await
            .map_err(store_error)?;
        Ok(())
    }
}

fn verify_jianpay_refund(
    result: &Value,
    merchant: &str,
    merchant_order: &str,
    trade: &str,
    amount: i64,
) -> Result<(String, RefundState), AdminError> {
    let reference = scalar(&result["refund_id"]);
    if scalar(&result["code"]) != "1"
        || !token(&reference)
        || scalar(&result["refund_no"]) != merchant_order
        || scalar(&result["out_trade_no"]) != merchant_order
        || scalar(&result["trade_no"]) != trade
        || scalar(&result["pid"]) != merchant
        || parse_money(&scalar(&result["money"])) != Some(amount)
    {
        return Err(AdminError::BadGateway(
            "Epay refund result could not be verified".into(),
        ));
    }
    let state = match scalar(&result["status"]).as_ref() {
        "REFUND_PROCESSING" => RefundState::Pending,
        "REFUND_SUCCESS" => RefundState::Succeeded,
        "REFUND_FAILED" => RefundState::Failed,
        _ => {
            return Err(AdminError::BadGateway(
                "Epay refund status is unknown".into(),
            ));
        }
    };
    Ok((reference.into_owned(), state))
}

pub(in crate::payments) async fn reconcile_pending(st: &AppState) -> anyhow::Result<()> {
    let Some(epay) = st.epay() else {
        return Ok(());
    };
    let Some(protocol) = epay.refund_protocol else {
        return Ok(());
    };
    let accounts = st.accounts();
    let due = accounts
        .due_wallet_refunds("epay", matches!(protocol, RefundProtocol::Jianpay))
        .await?;
    stream::iter(due)
        .for_each_concurrent(4, |(id, account)| {
            let accounts = &accounts;
            async move {
                let result = async {
                    let order = accounts
                        .payment_order(account, &id)
                        .await
                        .map_err(store_error)?;
                    if let Some(refund) = accounts.wallet_refund(&id).await.map_err(store_error)? {
                        epay.reconcile_refund(st, &order, &refund).await?;
                    }
                    Ok::<_, AdminError>(())
                }
                .await;
                if let Err(error) = result {
                    tracing::warn!(order = id, %error, "Epay refund reconciliation failed");
                }
            }
        })
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn jianpay_refund_requires_matching_identifiers_amount_and_status() {
        let mut response = json!({
            "code": 1, "refund_id": "RF1", "refund_no": "order1",
            "out_trade_no": "order1", "trade_no": "trade1", "pid": "merchant1",
            "money": "68.00", "status": "REFUND_PROCESSING"
        });
        let verify = |response: &Value| {
            verify_jianpay_refund(response, "merchant1", "order1", "trade1", 6800)
        };
        for (status, expected) in [
            ("REFUND_PROCESSING", RefundState::Pending),
            ("REFUND_SUCCESS", RefundState::Succeeded),
            ("REFUND_FAILED", RefundState::Failed),
        ] {
            response["status"] = json!(status);
            let (reference, state) = verify(&response).unwrap();
            assert_eq!(reference, "RF1");
            assert!(state == expected);
        }
        for (field, value) in [
            ("money", "68.01"),
            ("pid", "other"),
            ("trade_no", "other"),
            ("out_trade_no", "other"),
            ("refund_no", "other"),
            ("status", "UNKNOWN"),
        ] {
            let mut mismatch = response.clone();
            mismatch[field] = json!(value);
            assert!(verify(&mismatch).is_err(), "{field}");
        }
    }
}
