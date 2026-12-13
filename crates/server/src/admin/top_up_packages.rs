//! Platform configuration for the wallet's fixed-price packages.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State, rejection::JsonRejection};
use axum::http::StatusCode;
use fastllm_store::{TopUpPackage, TopUpPackageInput};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Admin, AdminError, audit, snapshot, store_error};
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct TopUpPackageView {
    id: String,
    name: String,
    price_cents: i64,
    price_cny_cents: Option<i64>,
    credit_amount: i64,
    enabled: bool,
    valid_days: Option<i64>,
    wallet_fallback: Option<bool>,
    quota_reset: Option<String>,
    auto_renew: Option<bool>,
    revision: i64,
}

impl From<TopUpPackage> for TopUpPackageView {
    fn from(package: TopUpPackage) -> Self {
        Self {
            id: package.id,
            name: package.name,
            price_cents: package.price_cents,
            price_cny_cents: package.price_cny_cents,
            credit_amount: package.credit_amount,
            enabled: package.enabled,
            valid_days: package.valid_days,
            wallet_fallback: package.wallet_fallback,
            quota_reset: package.quota_reset,
            auto_renew: package.auto_renew,
            revision: package.revision,
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct TopUpPackageRequest {
    name: String,
    price_cents: i64,
    #[serde(default, deserialize_with = "optional_price_edit")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number | null"))]
    price_cny_cents: Option<Option<i64>>,
    credit_amount: i64,
    enabled: bool,
    valid_days: Option<i64>,
    wallet_fallback: Option<bool>,
    quota_reset: Option<String>,
    auto_renew: Option<bool>,
}

fn optional_price_edit<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(d).map(Some)
}

impl From<TopUpPackageRequest> for TopUpPackageInput {
    fn from(request: TopUpPackageRequest) -> Self {
        Self {
            name: request.name,
            price_cents: request.price_cents,
            price_cny_cents: request.price_cny_cents,
            credit_amount: request.credit_amount,
            enabled: request.enabled,
            valid_days: request.valid_days,
            wallet_fallback: request.wallet_fallback,
            quota_reset: request.quota_reset,
            auto_renew: request.auto_renew,
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTopUpPackageRequest {
    revision: i64,
    package: TopUpPackageRequest,
}

pub(super) async fn list(
    who: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<TopUpPackageView>>, AdminError> {
    who.require_owner()?;
    let packages = st
        .accounts()
        .top_up_packages(true)
        .await
        .map_err(store_error)?;
    Ok(Json(packages.into_iter().map(Into::into).collect()))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<TopUpPackageRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<TopUpPackageView>), AdminError> {
    who.require_owner()?;
    let Json(request) = body.map_err(|error| AdminError::BadRequest(error.body_text()))?;
    let saved = save(&st, &who, None, request, "top_up_package.create").await?;
    Ok((StatusCode::CREATED, Json(saved)))
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Result<Json<UpdateTopUpPackageRequest>, JsonRejection>,
) -> Result<Json<TopUpPackageView>, AdminError> {
    who.require_owner()?;
    let id = Uuid::parse_str(&id)
        .map_err(|_| AdminError::BadRequest("invalid top-up package ID".into()))?
        .to_string();
    let Json(request) = body.map_err(|error| AdminError::BadRequest(error.body_text()))?;
    save(
        &st,
        &who,
        Some((&id, request.revision)),
        request.package,
        "top_up_package.update",
    )
    .await
    .map(Json)
}

async fn save(
    st: &AppState,
    who: &Admin,
    existing: Option<(&str, i64)>,
    request: TopUpPackageRequest,
    action: &'static str,
) -> Result<TopUpPackageView, AdminError> {
    let package = st
        .accounts()
        .save_top_up_package(existing, &request.into())
        .await
        .map_err(store_error)?;
    let view = TopUpPackageView::from(package);
    audit(
        st,
        who,
        action,
        "top_up_package",
        None,
        None,
        snapshot(&view),
    )
    .await;
    Ok(view)
}
