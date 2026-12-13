//! `/api/admin/subscriptions`: local groups following a supplier's group
//! on a schedule.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::SubscriptionRecord;
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::suppliers::{Remote, call};
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;
use crate::sync::feed::FeedGroups;
use crate::sync::follow;

/// A subscription, as listed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Subscription {
    id: i64,
    group_id: i64,
    supplier_id: i64,
    supplier_name: String,
    remote_group_uid: String,
    remote_group_name: String,
    /// Seconds between runs: one of 900, 3600, 21600, 86400.
    interval_secs: i64,
    enabled: bool,
    /// Unix seconds; `null`: not run yet.
    last_run_at: Option<i64>,
    /// Unix seconds.
    next_run_at: i64,
    last_error: Option<String>,
    /// The supplier no longer shares the group: it waits until resumed.
    stopped: bool,
    created_at: i64,
}

impl From<SubscriptionRecord> for Subscription {
    fn from(r: SubscriptionRecord) -> Self {
        Self {
            id: r.id,
            group_id: r.group_id,
            supplier_id: r.supplier_id,
            supplier_name: r.supplier_name,
            remote_group_uid: r.remote_group_uid,
            remote_group_name: r.remote_group_name,
            interval_secs: r.interval_secs,
            enabled: r.enabled,
            last_run_at: r.last_run_at,
            next_run_at: r.next_run_at,
            last_error: r.last_error,
            stopped: r.stopped,
            created_at: r.created_at,
        }
    }
}

/// Body of `POST /api/admin/subscriptions`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSubscriptionRequest {
    group_id: i64,
    supplier_id: i64,
    remote_group_uid: String,
    interval_secs: i64,
}

/// Body of `PATCH /api/admin/subscriptions/{id}`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSubscriptionRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    interval_secs: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
}

/// What `POST /api/admin/subscriptions/{id}/run` did.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RunResult {
    created: usize,
    updated: usize,
    /// No longer given out by the supplier; kept here.
    gone: usize,
    failed: usize,
    error: Option<String>,
    subscription: Subscription,
}

/// `GET /api/admin/subscriptions?group=`.
pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<Subscription>>, AdminError> {
    let p = super::query_params(q.as_deref());
    let group = match p.get("group") {
        None => None,
        Some(g) => Some(
            g.parse::<i64>()
                .map_err(|_| AdminError::BadRequest("`group` must be a group id".into()))?,
        ),
    };
    let list = st
        .store()
        .subscriptions()
        .list(group)
        .await
        .map_err(store_error)?;
    Ok(Json(list.into_iter().map(Subscription::from).collect()))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateSubscriptionRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let s = st
        .store()
        .suppliers()
        .get(body.supplier_id)
        .await
        .map_err(store_error)?;
    // The group must be one it shares now; its name is kept for showing.
    let shared: FeedGroups = call(&st, &s, reqwest::Method::GET, "/groups", None).await?;
    let remote = shared
        .groups
        .into_iter()
        .find(|g| g.uid == body.remote_group_uid)
        .ok_or_else(|| AdminError::from(Remote::Gone))?;
    let made = st
        .store()
        .subscriptions()
        .create(
            body.group_id,
            s.id,
            &remote.uid,
            &remote.name,
            body.interval_secs,
        )
        .await
        .map_err(store_error)?;
    let view = Subscription::from(made);
    audit(
        &st,
        &who,
        "subscription.create",
        "group",
        Some(view.group_id),
        None,
        snapshot(&view),
    )
    .await;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateSubscriptionRequest>, JsonRejection>,
) -> Result<Json<Subscription>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let subs = st.store().subscriptions();
    let before = Subscription::from(subs.get(id).await.map_err(store_error)?);
    let after = Subscription::from(
        subs.update(id, body.interval_secs, body.enabled)
            .await
            .map_err(store_error)?,
    );
    audit(
        &st,
        &who,
        "subscription.update",
        "group",
        Some(after.group_id),
        snapshot(&before),
        snapshot(&after),
    )
    .await;
    Ok(Json(after))
}

pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let subs = st.store().subscriptions();
    let before = Subscription::from(subs.get(id).await.map_err(store_error)?);
    subs.delete(id).await.map_err(store_error)?;
    audit(
        &st,
        &who,
        "subscription.delete",
        "group",
        Some(before.group_id),
        snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/admin/subscriptions/{id}/run`: runs it now.
pub(super) async fn run(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<RunResult>, AdminError> {
    let subs = st.store().subscriptions();
    let r = follow::run(&st, id, false)
        .await?
        .ok_or_else(|| AdminError::Conflict("subscription is already running".to_owned()))?;
    let after = Subscription::from(subs.get(id).await.map_err(store_error)?);
    audit(
        &st,
        &who,
        "subscription.run",
        "group",
        Some(after.group_id),
        None,
        Some(serde_json::json!({
            "subscription": id,
            "created": r.created,
            "updated": r.updated,
            "gone": r.gone,
            "failed": r.failed.len(),
        })),
    )
    .await;
    Ok(Json(RunResult {
        created: r.created,
        updated: r.updated,
        gone: r.gone,
        failed: r.failed.len(),
        error: r.error,
        subscription: after,
    }))
}
