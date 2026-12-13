//! `/api/admin/sync-keys`: distribution keys, which give another site the
//! upstreams in their groups. Only platform owners can manage these keys
//! because any vendor credentials already shared stay with the recipient.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{SyncKeyRecord, SyncKeyUpdate};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// A distribution key, as listed. The key itself is shown once.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SyncKey {
    id: i64,
    /// Short public id (`syn_` and ten hex digits).
    sid: String,
    name: String,
    /// The key's start and end, e.g. `fl-sync-abc...wxyz`.
    hint: String,
    enabled: bool,
    /// Unix seconds; `null`: never.
    expires_at: Option<i64>,
    /// Unix seconds.
    created_at: i64,
    /// Unix seconds of its last read; `null`: never read.
    last_used_at: Option<i64>,
    /// Ids of the groups whose upstreams it reads, ascending.
    groups: Vec<i64>,
}

impl From<SyncKeyRecord> for SyncKey {
    fn from(r: SyncKeyRecord) -> Self {
        Self {
            id: r.id,
            sid: r.sid,
            name: r.name,
            hint: r.hint,
            enabled: r.enabled,
            expires_at: r.expires_at,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
            groups: r.groups,
        }
    }
}

/// A key just made, with the key itself: shown this once.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CreatedSyncKey {
    #[serde(flatten)]
    key: SyncKey,
    secret: String,
}

/// Body of `POST /api/admin/sync-keys`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSyncKeyRequest {
    name: String,
    /// Group ids whose upstreams it reads; at least one.
    groups: Vec<i64>,
    /// Unix seconds; left out: never expires.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<i64>,
}

/// Body of `PATCH /api/admin/sync-keys/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSyncKeyRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    /// `null` clears it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<Option<i64>>,
    /// Replaces the groups; at least one. A group taken off stops later
    /// reads of it; what was read stays with the reader.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    groups: Option<Vec<i64>>,
}

fn need_groups(groups: &[i64]) -> Result<(), AdminError> {
    if groups.is_empty() {
        return Err(AdminError::BadRequest(
            "a distribution key needs at least one group".into(),
        ));
    }
    Ok(())
}

pub(super) async fn list(
    who: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<SyncKey>>, AdminError> {
    who.require_owner()?;
    let keys = st.store().sync_keys().list().await.map_err(store_error)?;
    Ok(Json(keys.into_iter().map(SyncKey::from).collect()))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateSyncKeyRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    who.require_owner()?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    need_groups(&body.groups)?;
    let made = st
        .store()
        .sync_keys()
        .create(&body.name, &body.groups, body.expires_at)
        .await
        .map_err(store_error)?;
    let view = SyncKey::from(made.record);
    audit(
        &st,
        &who,
        "sync_key.create",
        "sync_key",
        Some(view.id),
        None,
        snapshot(&view),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(CreatedSyncKey {
            key: view,
            secret: made.key,
        }),
    )
        .into_response())
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateSyncKeyRequest>, JsonRejection>,
) -> Result<Json<SyncKey>, AdminError> {
    who.require_owner()?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if let Some(g) = &body.groups {
        need_groups(g)?;
    }
    let keys = st.store().sync_keys();
    let before = SyncKey::from(keys.get(id).await.map_err(store_error)?);
    let after = SyncKey::from(
        keys.update(
            id,
            &SyncKeyUpdate {
                name: body.name,
                enabled: body.enabled,
                expires_at: body.expires_at,
                groups: body.groups,
            },
        )
        .await
        .map_err(store_error)?,
    );
    audit(
        &st,
        &who,
        "sync_key.update",
        "sync_key",
        Some(id),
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
    who.require_owner()?;
    let keys = st.store().sync_keys();
    let before = SyncKey::from(keys.get(id).await.map_err(store_error)?);
    keys.delete(id).await.map_err(store_error)?;
    audit(
        &st,
        &who,
        "sync_key.delete",
        "sync_key",
        Some(id),
        snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
