//! `/api/admin/members`: the platform's own members. A customer
//! account's members are in [`super::account_members`], the signed-in
//! member's own view in [`super::me`].
//!
//! Passwords arrive in plaintext over the same connection as the admin
//! token does (serve the console over HTTPS), are hashed with argon2id in
//! `fastllm_core::password`, and are never returned or logged.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{MemberRecord, MemberRole};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// A platform member as listed. Never includes the password.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Member {
    pub(super) id: i64,
    pub(super) username: String,
    pub(super) display_name: Option<String>,
    /// `owner`, `operator` or `viewer`.
    pub(super) role: &'static str,
    pub(super) enabled: bool,
    /// Unix seconds.
    pub(super) created_at: i64,
    /// Unix seconds; `null` for never.
    pub(super) last_login_at: Option<i64>,
}

impl From<MemberRecord> for Member {
    fn from(m: MemberRecord) -> Self {
        Self {
            id: m.id,
            username: m.username,
            display_name: m.display_name,
            role: m.role.as_str(),
            enabled: m.enabled,
            created_at: m.created_at,
            last_login_at: m.last_login_at,
        }
    }
}

/// Body of `POST /api/admin/members`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateMemberRequest {
    username: String,
    /// The new login's password. Left out: `username` names an existing
    /// login in no account, which joins the platform as it is.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    password: Option<String>,
    /// `owner`, `operator` or `viewer`.
    role: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
}

/// Body of `PATCH /api/admin/members/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMemberRequest {
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<Option<String>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    role: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    /// A new password, set by an owner (e.g. after a member forgot theirs).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    password: Option<String>,
}

fn role_of(s: &str) -> Result<MemberRole, AdminError> {
    MemberRole::from_name(s)
        .filter(|r| r.fits(true))
        .ok_or_else(|| {
            AdminError::BadRequest(format!("role must be owner, operator or viewer, not `{s}`"))
        })
}

pub(super) fn hash(password: &str) -> Result<String, AdminError> {
    fastllm_core::password::hash(password).map_err(|e| match e {
        fastllm_core::password::PasswordError::Length => AdminError::BadRequest(e.to_string()),
        fastllm_core::password::PasswordError::Hash => AdminError::internal(e),
    })
}

/// Platform members only: customer members are managed with their account.
async fn platform_member(st: &AppState, id: i64) -> Result<MemberRecord, AdminError> {
    let m = st.members().get(id).await.map_err(store_error)?;
    if m.platform {
        Ok(m)
    } else {
        Err(AdminError::NotFound(format!("member {id} not found")))
    }
}

pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Member>>, AdminError> {
    let members = st.members();
    let platform = members.platform_account().await.map_err(store_error)?;
    let list = members.list(Some(platform)).await.map_err(store_error)?;
    Ok(Json(list.into_iter().map(Member::from).collect()))
}

/// A login that may join the platform as it is: in no account.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MemberCandidate {
    username: String,
    display_name: Option<String>,
    /// Unix seconds.
    created_at: i64,
}

/// `GET /api/admin/members/candidates`: logins in no account, which may
/// be made platform members without a new password.
pub(super) async fn candidates(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<MemberCandidate>>, AdminError> {
    Ok(Json(
        st.members()
            .unattached_identities()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|i| MemberCandidate {
                username: i.username,
                display_name: i.display_name,
                created_at: i.created_at,
            })
            .collect(),
    ))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateMemberRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let role = role_of(&body.role)?;
    let members = st.members();
    // The first member must be an owner: otherwise nobody could manage
    // the others.
    if !members.platform_has_members().await.map_err(store_error)? && role != MemberRole::Owner {
        return Err(AdminError::BadRequest(
            "the first member must be an owner".into(),
        ));
    }
    let platform = members.platform_account().await.map_err(store_error)?;
    let id = if let Some(password) = &body.password {
        let hashed = hash(password)?;
        members
            .create(
                platform,
                &body.username,
                body.display_name.as_deref(),
                &hashed,
                role,
            )
            .await
            .map_err(store_error)?
    } else {
        let existing = members
            .identity_by_name(&body.username)
            .await
            .map_err(store_error)?
            .ok_or_else(|| {
                AdminError::BadRequest(format!(
                    "no login named `{}`; give a password to create one",
                    body.username.trim()
                ))
            })?;
        if !existing.enabled {
            return Err(AdminError::BadRequest(format!(
                "login `{}` is disabled",
                existing.username
            )));
        }
        // A customer's login is refused here: one login never reaches
        // both sides.
        members
            .add(existing.id, platform, role)
            .await
            .map_err(store_error)?
    };
    let view = Member::from(members.get(id).await.map_err(store_error)?);
    tracing::info!(member = %view.username, role = view.role, "member created");
    audit(
        &st,
        &who,
        "member.create",
        "member",
        Some(id),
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
    body: Result<Json<UpdateMemberRequest>, JsonRejection>,
) -> Result<Json<Member>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let before = Member::from(platform_member(&st, id).await?);
    let role = body.role.as_deref().map(role_of).transpose()?;
    let hashed = body.password.as_deref().map(hash).transpose()?;
    let members = st.members();
    let identity = platform_member(&st, id).await?.identity_id;
    // A platform identity is in the platform only: its login and its
    // membership go together.
    // A new password or disabling signs them out everywhere (but for the
    // caller's own login, when an owner edits themselves).
    let ended = members
        .update_identity(
            identity,
            body.display_name.as_ref().map(Option::as_deref),
            body.enabled,
            hashed.as_deref(),
            who.login.as_deref(),
        )
        .await
        .map_err(store_error)?;
    st.end_logins(&ended);
    members
        .update(id, role, body.enabled)
        .await
        .map_err(store_error)?;
    let view = Member::from(platform_member(&st, id).await?);
    let mut after = snapshot(&view);
    // A password change is not in the snapshot; say that it happened.
    if hashed.is_some()
        && let Some(o) = after.as_mut().and_then(|v| v.as_object_mut())
    {
        o.insert("password".into(), "changed".into());
    }
    audit(
        &st,
        &who,
        "member.update",
        "member",
        Some(id),
        snapshot(&before),
        after,
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let before = Member::from(platform_member(&st, id).await?);
    if who.member.as_ref().is_some_and(|(me, _)| *me == id) {
        return Err(AdminError::BadRequest(
            "you cannot delete yourself; ask another owner".into(),
        ));
    }
    let identity = platform_member(&st, id).await?.identity_id;
    st.members().delete(id).await.map_err(store_error)?;
    // A platform login has no other account to keep it.
    let ended = st
        .members()
        .update_identity(identity, None, Some(false), None, None)
        .await
        .map_err(store_error)?;
    st.end_logins(&ended);
    tracing::info!(member = %before.username, "member deleted");
    audit(
        &st,
        &who,
        "member.delete",
        "member",
        Some(id),
        snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
