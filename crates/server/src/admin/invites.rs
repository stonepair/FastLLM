//! Invitations to team accounts.
//!
//! A team's owners and admins (`/portal/invites`), or the platform
//! (`/users/{id}/invites`), make a link `/invite/<code>` and hand it to
//! someone. The code is shown once; only its SHA-256 is kept. It is good
//! for one use, for a week, and can be withdrawn.
//!
//! Accepting it (`POST /invites/{code}`) adds the signed-in person, or a
//! new login made on the spot, to the account with the invitation's role
//! and quota. A new login through an invitation is allowed even where
//! signing up is closed: the invitation is the permission.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_core::access::PortalAction;
use fastllm_store::{InviteRecord, MemberRole, NewInvite};
use serde::{Deserialize, Serialize};

use super::account_members::customer_role;
use super::error::store_error;
use super::users::PeriodQuota;
use super::{Admin, AdminError, Caller, Customer, Peer, Principal, audit};
use crate::state::AppState;

/// How long an invitation stays good.
const INVITE_TTL_SECS: i64 = 7 * 24 * 3600;

/// An invitation as listed. Never includes the code.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Invite {
    id: i64,
    /// `owner`, `admin`, `member` or `viewer`.
    role: &'static str,
    /// The quota the new member starts with, micro-USD; `null`: none.
    quota: Option<i64>,
    period: Option<&'static str>,
    period_quota: Option<i64>,
    /// Who sent it; `null` when the platform did.
    invited_by: Option<String>,
    /// Unix seconds.
    created_at: i64,
    expires_at: i64,
    /// `pending`, `used` or `expired`.
    status: &'static str,
    /// Who accepted it, once used.
    used_by: Option<String>,
    used_at: Option<i64>,
}

/// Body of `POST /api/admin/portal/invites` and
/// `POST /api/admin/users/{id}/invites`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateInviteRequest {
    /// `owner`, `admin`, `member` or `viewer`.
    role: String,
    /// Total cap for the new member, micro-USD.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<PeriodQuota>,
}

/// Response of creating an invitation.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CreatedInviteResponse {
    invite: Invite,
    /// The code, for the link `/invite/<code>`. Shown only here.
    code: String,
}

/// `GET /api/admin/invites/{code}`: what an invitation offers, before
/// accepting it.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct InvitePreview {
    account_name: String,
    /// `personal` or `team`.
    kind: &'static str,
    role: &'static str,
    /// Unix seconds.
    expires_at: i64,
}

/// Body of `POST /api/admin/invites/{code}`. Signed in: empty, to join as
/// oneself. Not signed in: a new login to join with.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct AcceptInviteRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    username: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    password: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
}

async fn view(st: &AppState, r: InviteRecord) -> Result<Invite, AdminError> {
    let members = st.members();
    let invited_by = match r.invited_by {
        Some(m) => members.get(m).await.ok().map(|m| m.username),
        None => None,
    };
    let used_by = match r.used_by {
        Some(i) => members.identity(i).await.ok().map(|i| i.username),
        None => None,
    };
    let now = fastllm_core::clock::unix_secs();
    Ok(Invite {
        id: r.id,
        role: r.role.as_str(),
        quota: r.quota,
        period: r.period_quota.map(|(p, _)| p.as_str()),
        period_quota: r.period_quota.map(|(_, q)| q),
        invited_by,
        created_at: r.created_at,
        expires_at: r.expires_at,
        status: if r.used_at.is_some() {
            "used"
        } else if r.expires_at <= now {
            "expired"
        } else {
            "pending"
        },
        used_by,
        used_at: r.used_at,
    })
}

async fn create(
    st: &AppState,
    who: &Admin,
    account: i64,
    invited_by: Option<i64>,
    body: CreateInviteRequest,
) -> Result<CreatedInviteResponse, AdminError> {
    let role = customer_role(&body.role)?;
    let made = st
        .invites()
        .create(&NewInvite {
            account,
            role,
            invited_by,
            quota: body.quota,
            period_quota: body.period_quota.map(PeriodQuota::to_store),
            ttl_secs: INVITE_TTL_SECS,
        })
        .await
        .map_err(store_error)?;
    let invite = view(st, made.record).await?;
    audit(
        st,
        who,
        "user.invite",
        "user",
        Some(account),
        None,
        super::snapshot(&invite),
    )
    .await;
    Ok(CreatedInviteResponse {
        invite,
        code: made.code,
    })
}

/// `GET /api/admin/portal/invites`.
pub(super) async fn portal_list(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Invite>>, AdminError> {
    me.require(PortalAction::ManageMembers)?;
    let mut out = Vec::new();
    for r in st.invites().list(me.account).await.map_err(store_error)? {
        out.push(view(&st, r).await?);
    }
    Ok(Json(out))
}

/// `POST /api/admin/portal/invites`. Admins invite anyone but owners.
pub(super) async fn portal_create(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateInviteRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    me.require(PortalAction::ManageMembers)?;
    if customer_role(&body.role)? == MemberRole::Owner {
        me.require(PortalAction::ManageOwners)?;
    }
    let made = create(&st, &me.by, me.account, Some(me.id), body).await?;
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// `DELETE /api/admin/portal/invites/{id}`.
pub(super) async fn portal_revoke(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    me.require(PortalAction::ManageMembers)?;
    st.invites()
        .revoke(me.account, id)
        .await
        .map_err(store_error)?;
    audit(
        &st,
        &me.by,
        "user.invite_revoke",
        "user",
        Some(me.account),
        Some(serde_json::json!({ "invite": id })),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/admin/users/{id}/invites`: the platform invites someone to
/// a team account.
pub(super) async fn platform_create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(account): Path<i64>,
    body: Result<Json<CreateInviteRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    st.accounts().user(account).await.map_err(store_error)?;
    let made = create(&st, &who, account, None, body).await?;
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// `GET /api/admin/invites/{code}`. Needs no sign-in: the code is the
/// secret, and the page shows what it is for before asking anything.
pub(super) async fn peek(
    State(st): State<Arc<AppState>>,
    Path(code): Path<String>,
) -> Result<Json<InvitePreview>, AdminError> {
    let (r, account_name, kind) = st.invites().peek(&code).await.map_err(|e| match e {
        fastllm_store::StoreError::NotFound(_) => {
            AdminError::NotFound("this invitation is unknown, used or expired".into())
        }
        other => AdminError::internal(other),
    })?;
    Ok(Json(InvitePreview {
        account_name,
        kind: kind.as_str(),
        role: r.role.as_str(),
        expires_at: r.expires_at,
    }))
}

/// `POST /api/admin/invites/{code}`: joins as the person signed in, or
/// with a new login (and signs it in).
pub(super) async fn accept(
    State(st): State<Arc<AppState>>,
    Peer { ip, limit }: Peer,
    Path(code): Path<String>,
    req: axum::extract::Request,
) -> Result<Response, AdminError> {
    let (mut parts, body) = req.into_parts();
    super::same_origin(&parts.headers)?;
    // Signed in or not: both are fine here.
    let who =
        match <Caller as axum::extract::FromRequestParts<_>>::from_request_parts(&mut parts, &st)
            .await
        {
            Ok(c) => Some(c),
            Err(AdminError::Unauthorized(_)) => None,
            Err(e) => return Err(e),
        };
    let headers = parts.headers.clone();
    let body: Result<Json<AcceptInviteRequest>, JsonRejection> =
        <Json<AcceptInviteRequest> as axum::extract::FromRequest<_>>::from_request(
            axum::extract::Request::from_parts(parts, body),
            &st,
        )
        .await;
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let not_found = |e| match e {
        fastllm_store::StoreError::NotFound(_) => {
            AdminError::NotFound("this invitation is unknown, used or expired".into())
        }
        other => store_error(other),
    };
    let invites = st.invites();
    if let Some(who) = who {
        // Signed in: join as oneself, from a console session only.
        let identity = match &who {
            Caller::Person(p) if p.session => p.identity,
            Caller::Customer(c) if matches!(c.by.actor, fastllm_store::Actor::Session(_)) => {
                c.identity
            }
            Caller::Platform(_) => {
                return Err(AdminError::Forbidden(
                    "a platform login cannot join a customer account".into(),
                ));
            }
            _ => {
                return Err(AdminError::Forbidden(
                    "accept invitations from the console".into(),
                ));
            }
        };
        let m = invites.accept(&code, identity).await.map_err(not_found)?;
        st.reload_billing().await.map_err(AdminError::internal)?;
        let rec = st.members().get(m).await.map_err(store_error)?;
        audit(
            &st,
            who.audit_as(),
            "user.join",
            "user",
            Some(rec.account_id),
            None,
            Some(serde_json::json!({ "username": rec.username, "role": rec.role.as_str() })),
        )
        .await;
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "account_id": rec.account_id })),
        )
            .into_response());
    }
    // Not signed in: a new login, made and signed in on the spot.
    let (Some(username), Some(password)) = (&body.username, &body.password) else {
        return Err(super::UNAUTHORIZED);
    };
    st.login_limiter.attempt(limit.as_deref()).await?;
    let hashed = super::members::hash(password)?;
    let (identity, m) = invites
        .accept_new(&code, username, body.display_name.as_deref(), &hashed)
        .await
        .map_err(not_found)?;
    st.reload_billing().await.map_err(AdminError::internal)?;
    let rec = st.members().get(m).await.map_err(store_error)?;
    let by = Admin {
        actor: fastllm_store::Actor::Anonymous,
        ip: ip.clone(),
        source: fastllm_store::Source::Web,
        client: super::user_agent(&headers),
        role: fastllm_core::access::PlatformRole::Viewer,
        member: Some((rec.id, rec.username.clone())),
        identity: Some(identity),
        login: None,
    };
    audit(
        &st,
        &by,
        "user.join",
        "user",
        Some(rec.account_id),
        None,
        Some(
            serde_json::json!({ "username": rec.username, "role": rec.role.as_str(), "new": true }),
        ),
    )
    .await;
    super::start_session(
        &st,
        ip,
        &headers,
        Principal {
            identity: (identity, rec.username),
        },
    )
    .await
}
