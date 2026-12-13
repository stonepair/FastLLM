//! `/api/admin/me/sessions`: where the signed-in person is signed in to
//! the console, and ending those logins (one, or all but this one).
//!
//! Only from a console session: an access token is not a login and has
//! its own list (`/me/tokens`). Ending a login stops its refresh token
//! and, on every instance, its access tokens at the next request.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use fastllm_store::{LoginRecord, identity_subject};
use serde::Serialize;

use super::error::store_error;
use super::{AdminError, Caller, audit};
use crate::state::AppState;

/// A console login of the signed-in person.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct LoginSession {
    id: i64,
    /// The address it was last used from, when known.
    ip: Option<String>,
    /// The browser's User-Agent, when known.
    user_agent: Option<String>,
    /// Unix seconds: when it signed in.
    created_at: i64,
    /// Unix seconds: when it was last refreshed (about every 15 minutes
    /// while in use).
    last_used_at: i64,
    /// Unix seconds: when it ends however often it is used.
    expires_at: i64,
    /// This is the login making the request.
    current: bool,
}

/// The identity and login of a console session; refuses access tokens.
fn signed_in(who: &Caller) -> Result<(i64, String), AdminError> {
    let by = who.audit_as();
    match (&by.login, who.identity()) {
        (Some(login), Ok(id)) => Ok((id, login.clone())),
        _ => Err(AdminError::Forbidden(
            "sign-ins are seen and ended from the console, not with a token".into(),
        )),
    }
}

/// `GET /api/admin/me/sessions`: most recently used first.
pub(super) async fn list(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<LoginSession>>, AdminError> {
    let (identity, mine) = signed_in(&who)?;
    let rows = st
        .refresh_tokens
        .list(&identity_subject(identity))
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|r: LoginRecord| LoginSession {
                current: r.family == mine,
                id: r.id,
                ip: r.device.ip,
                user_agent: r.device.user_agent,
                created_at: r.created_at,
                last_used_at: r.last_used_at,
                expires_at: r.expires_at,
            })
            .collect(),
    ))
}

/// `DELETE /api/admin/me/sessions/{id}`: signs that device out. Ending
/// the current login is allowed; it is the same as signing out.
pub(super) async fn delete(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let (identity, _) = signed_in(&who)?;
    let family = st
        .refresh_tokens
        .revoke_login(&identity_subject(identity), id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| AdminError::NotFound("no such sign-in".into()))?;
    st.end_logins(std::slice::from_ref(&family));
    audit(
        &st,
        who.audit_as(),
        "session.revoke",
        "session",
        Some(id),
        None,
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/admin/me/sessions`: signs out every other device.
pub(super) async fn delete_others(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let (identity, mine) = signed_in(&who)?;
    let ended = st
        .refresh_tokens
        .revoke_subject(&identity_subject(identity), Some(&mine))
        .await
        .map_err(store_error)?;
    st.end_logins(&ended);
    if !ended.is_empty() {
        audit(
            &st,
            who.audit_as(),
            "session.revoke_others",
            "session",
            None,
            None,
            Some(serde_json::json!({ "ended": ended.len() })),
        )
        .await;
    }
    Ok(Json(serde_json::json!({ "ended": ended.len() })))
}
