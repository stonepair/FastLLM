//! `/api/admin/me/tokens`: the signed-in member's personal access tokens,
//! for scripts and the remote command line (`fastllm login`).
//!
//! A token acts as its owner: each request may do what both the owner's
//! role and the token's scopes allow (checked in [`super::Caller`]). A
//! scope the owner's role cannot use is refused when the token is made,
//! so the list shows what the token can really do. Tokens are made and
//! deleted only from a console session: one token cannot mint another.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_core::access::{Area, Scopes, allowed, customer_can};
use fastllm_store::AccessTokenRecord;
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{AdminError, Caller, audit};
use crate::state::AppState;

/// A personal access token. Never includes the secret.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccessToken {
    id: i64,
    name: String,
    /// `fl-pat-…` and the last four characters.
    hint: String,
    /// e.g. `["api_keys:write", "logs:read"]`.
    scopes: Vec<String>,
    /// Unix seconds; `null` never expires.
    expires_at: Option<i64>,
    /// Unix seconds.
    created_at: i64,
    /// Unix seconds; `null` for never.
    last_used_at: Option<i64>,
}

impl From<AccessTokenRecord> for AccessToken {
    fn from(r: AccessTokenRecord) -> Self {
        Self {
            id: r.id,
            name: r.name,
            hint: r.hint,
            scopes: r.scopes.split(',').map(str::to_owned).collect(),
            expires_at: r.expires_at,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
        }
    }
}

/// Body of `POST /api/admin/me/tokens`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAccessTokenRequest {
    name: String,
    /// e.g. `["api_keys:write", "logs:read"]`: an area (`upstreams`,
    /// `accounts`, `api_keys`, `prices`, `logs`, `members`) and `read` or
    /// `write`.
    scopes: Vec<String>,
    /// Unix seconds; omit or `null` for a token that never expires.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<i64>,
}

/// Response of `POST /api/admin/me/tokens`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CreatedAccessTokenResponse {
    token: AccessToken,
    /// The full secret. Shown only here.
    secret: String,
}

/// The signed-in member, from a console session only.
fn session_member(who: &Caller) -> Result<(i64, String), AdminError> {
    let by = who.audit_as();
    if !matches!(by.actor, fastllm_store::Actor::Session(_)) {
        return Err(AdminError::Forbidden(
            "access tokens are made and deleted from the console, not with a token".into(),
        ));
    }
    by.member
        .clone()
        .ok_or_else(|| AdminError::Forbidden("sign in as a member".into()))
}

/// Whether the caller's role may use `area` at all, so a token may be
/// given it.
fn role_can(who: &Caller, area: Area, write: bool) -> bool {
    match who {
        Caller::Platform(a) => allowed(a.role, area, write),
        Caller::Customer(c) => customer_can(c.role, c.kind, area, write),
        Caller::Person(_) => false,
    }
}

/// `GET /api/admin/me/tokens`.
pub(super) async fn list(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<AccessToken>>, AdminError> {
    let Some((id, _)) = who.member().cloned() else {
        return Ok(Json(Vec::new()));
    };
    let rows = st
        .store_access_tokens()
        .list(id)
        .await
        .map_err(store_error)?;
    Ok(Json(rows.into_iter().map(AccessToken::from).collect()))
}

/// `POST /api/admin/me/tokens`.
pub(super) async fn create(
    who: Caller,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateAccessTokenRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let (member, _) = session_member(&who)?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let scopes =
        Scopes::parse(&body.scopes.join(",")).map_err(|e| AdminError::BadRequest(e.to_string()))?;
    if let Some((area, write)) = scopes.iter().find(|(a, w)| !role_can(&who, *a, *w)) {
        return Err(AdminError::BadRequest(format!(
            "your role cannot {} {}, so a token of yours cannot either",
            if write { "change" } else { "see" },
            area.as_str()
        )));
    }
    let made = st
        .store_access_tokens()
        .create(member, &body.name, &scopes.to_text(), body.expires_at)
        .await
        .map_err(store_error)?;
    let view = AccessToken::from(made.record);
    tracing::info!(token = view.id, member, "access token created");
    audit(
        &st,
        who.audit_as(),
        "access_token.create",
        "access_token",
        Some(view.id),
        None,
        super::snapshot(&view),
    )
    .await;
    let body = CreatedAccessTokenResponse {
        token: view,
        secret: made.token,
    };
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// `DELETE /api/admin/me/tokens/{id}`.
pub(super) async fn delete(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let (member, _) = session_member(&who)?;
    st.store_access_tokens()
        .delete(member, id)
        .await
        .map_err(store_error)?;
    audit(
        &st,
        who.audit_as(),
        "access_token.delete",
        "access_token",
        Some(id),
        None,
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
