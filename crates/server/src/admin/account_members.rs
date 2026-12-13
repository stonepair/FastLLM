//! `/api/admin/users/{id}/members`: a customer account's members, as the
//! platform manages them (the portal manages them too, see
//! [`super::portal`]).

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{MemberRecord, MemberRole};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::members::hash;
use super::users::PeriodQuota;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// A customer account's member, with their quota over the API keys they
/// create. Never includes the password.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccountMember {
    id: i64,
    username: String,
    display_name: Option<String>,
    /// `owner`, `admin`, `member` or `viewer`.
    role: &'static str,
    enabled: bool,
    /// Unix seconds.
    created_at: i64,
    /// Unix seconds; `null` for never.
    last_login_at: Option<i64>,
    /// Cap on what the member's API keys spend in all, micro-USD; `null`:
    /// none (the account's quotas still apply).
    quota: Option<i64>,
    /// What the member's API keys spent in all, micro-USD (settled).
    spent: i64,
    /// `day`, `week` or `month`; `null`: no period quota.
    period: Option<&'static str>,
    /// Cap per period, micro-USD.
    period_quota: Option<i64>,
    /// Spent in the current period, micro-USD (settled).
    period_spent: i64,
    /// Unix seconds when the current period ends; `null` without one.
    period_ends_at: Option<i64>,
    /// API keys the member created.
    api_keys: u32,
}

impl AccountMember {
    pub(super) fn id(&self) -> i64 {
        self.id
    }

    fn of(m: MemberRecord, api_keys: u32, now: i64, tz: chrono::FixedOffset) -> Self {
        let period = m.quota.period;
        Self {
            period_spent: m.quota.spent_this_period(now, tz),
            id: m.id,
            username: m.username,
            display_name: m.display_name,
            role: m.role.as_str(),
            enabled: m.enabled,
            created_at: m.created_at,
            last_login_at: m.last_login_at,
            quota: m.quota.total,
            spent: m.quota.spent,
            period: period.map(|(p, _)| p.as_str()),
            period_quota: period.map(|(_, q)| q),
            period_ends_at: period.map(|(p, _)| p.end(now, tz)),
            api_keys,
        }
    }
}

/// Body of `POST /api/admin/users/{id}/members`: the platform adds
/// someone to a customer account directly, an existing login by
/// username, or a new one when `password` is given. And of
/// `POST /api/admin/portal/members`, where a team's owners and admins add
/// someone with a new login only; an existing one joins by invitation.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAccountMemberRequest {
    username: String,
    /// Creates a new login with this password; omit to add an existing
    /// one.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    password: Option<String>,
    /// `owner`, `admin`, `member` or `viewer`.
    pub(super) role: String,
    /// For a new login.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
    /// Total cap, micro-USD.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<PeriodQuota>,
}

impl CreateAccountMemberRequest {
    /// Whether it makes a new login (a password is given) rather than
    /// adding an existing one.
    pub(super) fn makes_login(&self) -> bool {
        self.password.is_some()
    }
}

/// Body of `PATCH /api/admin/users/{id}/members/{member}` and
/// `PATCH /api/admin/portal/members/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAccountMemberRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) role: Option<String>,
    /// The membership's state; the person's other accounts are not
    /// touched.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    /// Total cap in micro-USD, or `null` for none.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<Option<i64>>,
    /// Period quota, or `null` to remove it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<Option<PeriodQuota>>,
}

pub(super) fn customer_role(s: &str) -> Result<MemberRole, AdminError> {
    MemberRole::from_name(s)
        .filter(|r| r.fits(false))
        .ok_or_else(|| {
            AdminError::BadRequest(format!(
                "role must be owner, admin, member or viewer, not `{s}`"
            ))
        })
}

/// A member of customer account `account`.
pub(super) async fn customer_member(
    st: &AppState,
    account: i64,
    id: i64,
) -> Result<MemberRecord, AdminError> {
    let m = st.members().get(id).await.map_err(store_error)?;
    if m.account_id == account && !m.platform {
        Ok(m)
    } else {
        Err(AdminError::NotFound(format!("member {id} not found")))
    }
}

/// API keys each member created.
async fn api_keys_by_member(
    st: &AppState,
) -> Result<std::collections::HashMap<i64, u32>, AdminError> {
    let mut n = std::collections::HashMap::new();
    for t in st.api_keys().list().await.map_err(store_error)? {
        if let Some(m) = t.member_id {
            *n.entry(m).or_insert(0) += 1;
        }
    }
    Ok(n)
}

async fn account_member_view(st: &AppState, m: MemberRecord) -> Result<AccountMember, AdminError> {
    let n = api_keys_by_member(st)
        .await?
        .get(&m.id)
        .copied()
        .unwrap_or(0);
    Ok(AccountMember::of(
        m,
        n,
        fastllm_core::clock::unix_secs(),
        st.time_zone(),
    ))
}

/// Members of customer account `account`.
pub(super) async fn account_members(
    st: &AppState,
    account: i64,
) -> Result<Vec<AccountMember>, AdminError> {
    st.accounts().user(account).await.map_err(store_error)?;
    let list = st
        .members()
        .list(Some(account))
        .await
        .map_err(store_error)?;
    let counts = api_keys_by_member(st).await?;
    let (now, tz) = (fastllm_core::clock::unix_secs(), st.time_zone());
    Ok(list
        .into_iter()
        .map(|m| {
            let n = counts.get(&m.id).copied().unwrap_or(0);
            AccountMember::of(m, n, now, tz)
        })
        .collect())
}

/// The member as recorded in the audit log: settings, not counters.
fn audit_member(m: &AccountMember) -> Option<serde_json::Value> {
    let mut v = snapshot(m)?;
    if let Some(o) = v.as_object_mut() {
        for k in [
            "spent",
            "period_spent",
            "period_ends_at",
            "api_keys",
            "last_login_at",
        ] {
            o.remove(k);
        }
    }
    Some(v)
}

/// Adds someone to customer account `account` directly: the platform's
/// way in, alongside invitations.
pub(super) async fn create_account_member(
    st: &AppState,
    who: &Admin,
    account: i64,
    body: CreateAccountMemberRequest,
) -> Result<AccountMember, AdminError> {
    let role = customer_role(&body.role)?;
    st.accounts().user(account).await.map_err(store_error)?;
    let members = st.members();
    // An account's first member is its owner, who can then manage the
    // rest.
    let empty = members
        .list(Some(account))
        .await
        .map_err(store_error)?
        .is_empty();
    if empty && role != MemberRole::Owner {
        return Err(AdminError::BadRequest(
            "an account's first member must be an owner".into(),
        ));
    }
    if body.quota.is_some_and(|q| q < 0) || body.period_quota.is_some_and(|p| p.quota() < 0) {
        return Err(AdminError::BadRequest("a quota cannot be negative".into()));
    }
    let id = match &body.password {
        Some(password) => {
            let hashed = hash(password)?;
            members
                .create(
                    account,
                    &body.username,
                    body.display_name.as_deref(),
                    &hashed,
                    role,
                )
                .await
                .map_err(store_error)?
        }
        None => {
            let identity = members
                .identity_by_name(&body.username)
                .await
                .map_err(store_error)?
                .ok_or_else(|| {
                    AdminError::NotFound(format!(
                        "no login named `{}`; give a password to create one",
                        body.username.trim()
                    ))
                })?;
            members
                .add(identity.id, account, role)
                .await
                .map_err(store_error)?
        }
    };
    if (body.quota.is_some() || body.period_quota.is_some())
        && let Err(e) = members
            .set_quota(
                id,
                Some(body.quota),
                Some(body.period_quota.map(PeriodQuota::to_store)),
            )
            .await
    {
        let _ = members.delete(id).await;
        return Err(store_error(e));
    }
    super::reload_api_keys(st).await?;
    let view = account_member_view(st, members.get(id).await.map_err(store_error)?).await?;
    tracing::info!(account, member = %view.username, role = view.role, "account member added");
    audit(
        st,
        who,
        "member.create",
        "member",
        Some(id),
        None,
        audit_member(&view),
    )
    .await;
    Ok(view)
}

/// Changes a member of customer account `account`.
pub(super) async fn update_account_member(
    st: &AppState,
    who: &Admin,
    account: i64,
    id: i64,
    body: UpdateAccountMemberRequest,
) -> Result<AccountMember, AdminError> {
    let before = account_member_view(st, customer_member(st, account, id).await?).await?;
    let role = body.role.as_deref().map(customer_role).transpose()?;
    let members = st.members();
    members
        .update(id, role, body.enabled)
        .await
        .map_err(store_error)?;
    if body.quota.is_some() || body.period_quota.is_some() {
        members
            .set_quota(
                id,
                body.quota,
                body.period_quota.map(|p| p.map(PeriodQuota::to_store)),
            )
            .await
            .map_err(store_error)?;
    }
    super::reload_api_keys(st).await?;
    let view = account_member_view(st, members.get(id).await.map_err(store_error)?).await?;
    audit(
        st,
        who,
        "member.update",
        "member",
        Some(id),
        audit_member(&before),
        audit_member(&view),
    )
    .await;
    Ok(view)
}

/// Removes a member of customer account `account`; their API keys are
/// disabled.
pub(super) async fn delete_account_member(
    st: &AppState,
    who: &Admin,
    account: i64,
    id: i64,
) -> Result<(), AdminError> {
    let before = account_member_view(st, customer_member(st, account, id).await?).await?;
    if who.member.as_ref().is_some_and(|(me, _)| *me == id) {
        return Err(AdminError::BadRequest(
            "you cannot remove yourself; ask another owner".into(),
        ));
    }
    // Their API keys' charges are settled to them before they go.
    st.settle_billing().await.map_err(AdminError::internal)?;
    st.members().delete(id).await.map_err(store_error)?;
    super::reload_api_keys(st).await?;
    tracing::info!(account, member = %before.username, "account member removed");
    audit(
        st,
        who,
        "member.delete",
        "member",
        Some(id),
        audit_member(&before),
        None,
    )
    .await;
    Ok(())
}

/// `GET /api/admin/users/{id}/members`.
pub(super) async fn account_list(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(account): Path<i64>,
) -> Result<Json<Vec<AccountMember>>, AdminError> {
    Ok(Json(account_members(&st, account).await?))
}

/// `POST /api/admin/users/{id}/members`.
pub(super) async fn account_create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(account): Path<i64>,
    body: Result<Json<CreateAccountMemberRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let view = create_account_member(&st, &who, account, body).await?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// `PATCH /api/admin/users/{id}/members/{member}`.
pub(super) async fn account_update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, id)): Path<(i64, i64)>,
    body: Result<Json<UpdateAccountMemberRequest>, JsonRejection>,
) -> Result<Json<AccountMember>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    Ok(Json(
        update_account_member(&st, &who, account, id, body).await?,
    ))
}

/// `DELETE /api/admin/users/{id}/members/{member}`.
pub(super) async fn account_delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, id)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    delete_account_member(&st, &who, account, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
