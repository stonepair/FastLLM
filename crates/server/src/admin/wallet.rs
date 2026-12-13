//! Credit code management and the customer wallet.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use fastllm_core::access::PortalAction;
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, Customer, audit};
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct WalletEntry {
    id: String,
    source: String,
    amount: i64,
    balance_after: i64,
    created_at: i64,
}

impl From<fastllm_store::BalanceEntry> for WalletEntry {
    fn from(row: fastllm_store::BalanceEntry) -> Self {
        Self {
            id: row.id,
            source: row.source,
            amount: row.amount,
            balance_after: row.balance_after,
            created_at: row.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CreditCode {
    id: String,
    hint: String,
    amount: i64,
    created_at: i64,
    expires_at: Option<i64>,
    revoked_at: Option<i64>,
    redeemed_at: Option<i64>,
    redeemed_by: Option<i64>,
}

impl From<fastllm_store::RedeemCode> for CreditCode {
    fn from(row: fastllm_store::RedeemCode) -> Self {
        Self {
            id: row.id,
            hint: row.hint,
            amount: row.amount,
            created_at: row.created_at,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
            redeemed_at: row.redeemed_at,
            redeemed_by: row.redeemed_by,
        }
    }
}

#[derive(Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct IssuedCreditCode {
    record: CreditCode,
    secret: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct IssueCodesRequest {
    amount: i64,
    count: u16,
    expires_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RedeemRequest {
    code: String,
}

pub(super) async fn list_codes(
    who: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<CreditCode>>, AdminError> {
    who.require_owner()?;
    let rows = st.accounts().redeem_codes().await.map_err(store_error)?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

pub(super) async fn issue_codes(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<IssueCodesRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    who.require_owner()?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let issued: Vec<_> = st
        .accounts()
        .issue_redeem_codes(body.amount, body.count, body.expires_at)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|code| IssuedCreditCode {
            record: code.record.into(),
            secret: code.secret,
        })
        .collect();
    audit(
        &st,
        &who,
        "redeem_code.issue",
        "redeem_code",
        None,
        None,
        Some(serde_json::json!({
            "ids": issued.iter().map(|code| &code.record.id).collect::<Vec<_>>(),
            "amount": body.amount,
            "count": body.count,
            "expires_at": body.expires_at,
        })),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(issued),
    )
        .into_response())
}

pub(super) async fn revoke_code(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, AdminError> {
    who.require_owner()?;
    if !st
        .accounts()
        .revoke_redeem_code(&id)
        .await
        .map_err(store_error)?
    {
        return Err(AdminError::Conflict(
            "only an unused, unrevoked code can be revoked".into(),
        ));
    }
    audit(
        &st,
        &who,
        "redeem_code.revoke",
        "redeem_code",
        None,
        None,
        Some(serde_json::json!({ "id": id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn history(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<WalletEntry>>, AdminError> {
    me.require(PortalAction::ManageSettings)?;
    let rows = st
        .accounts()
        .balance_entries(me.account)
        .await
        .map_err(store_error)?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

pub(super) async fn redeem(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<RedeemRequest>, JsonRejection>,
) -> Result<Json<WalletEntry>, AdminError> {
    me.require(PortalAction::ManageSettings)?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let entry = st
        .accounts()
        .redeem_balance_code(me.account, &body.code)
        .await
        .map_err(store_error)?;
    super::reload_billing(&st).await?;
    Ok(Json(entry.into()))
}
